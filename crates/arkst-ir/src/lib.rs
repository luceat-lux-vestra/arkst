//! IR (Intermediate Representation) — Arkst's one backend-neutral document model.
//!
//! The same `IrDocument` model is used before and after semantic evaluation.
//! Frontend lowering creates its initial structure, and semantic passes
//! progressively normalize and resolve it while preserving source spans. An IR
//! document may therefore contain completed semantic nodes alongside
//! structurally preserved unresolved invocations. Backend lowering normally
//! receives normalized IR; its defensive handling of manually constructed or
//! unresolved IR is a separate concern from semantic evaluation.

use arkst_source::{ByteSpan, SourceId, SourceSpan, SourceText};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::num::NonZeroU32;

/// A compiled document in intermediate representation.
///
/// Produced initially by frontend-to-IR lowering, progressively normalized by
/// semantic evaluation, and consumed by backend lowering. The IR is
/// serializable for `arkst inspect --emit ir` output. Its JSON form stores
/// source-backed raw-body text once in a document-level `sources` table;
/// individual raw bodies retain a source-local byte range and refer to that
/// table by `source_ref`.
#[derive(Debug, Clone, PartialEq)]
pub struct IrDocument {
    /// Ordered list of IR nodes.
    pub nodes: Vec<IrNode>,
    /// Metadata extracted from front matter or document-level directives.
    pub metadata: IrMetadata,
}

impl serde::Serialize for IrDocument {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut sources = SourceTable::default();
        collect_document_sources(&self.nodes, &mut sources).map_err(serde::ser::Error::custom)?;
        let nodes = self
            .nodes
            .iter()
            .map(|node| node_to_wire(node, &sources))
            .collect::<Result<Vec<_>, _>>()
            .map_err(serde::ser::Error::custom)?;
        IrDocumentWire {
            nodes,
            metadata: self.metadata.clone(),
            sources: (!sources.sources.is_empty()).then_some(sources.sources),
        }
        .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for IrDocument {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let IrDocumentWire {
            nodes,
            metadata,
            sources,
        } = IrDocumentWire::deserialize(deserializer)?;
        let nodes = nodes
            .into_iter()
            .map(|node| wire_node_to_ir(node, sources.as_deref()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(serde::de::Error::custom)?;
        Ok(Self { nodes, metadata })
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct IrDocumentWire {
    nodes: Vec<WireNode>,
    metadata: IrMetadata,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sources: Option<Vec<SourceText>>,
}

#[derive(Default)]
struct SourceTable {
    sources: Vec<SourceText>,
    /// The parser and evaluator normally clone one `SourceText` handle for
    /// every body in a document. Use the backing-buffer identity before
    /// falling back to content hashing so repeated raw bodies do not rescan
    /// the complete document during serialization.
    identities: HashMap<(usize, usize), usize>,
    indices: HashMap<u64, Vec<usize>>,
    #[cfg(test)]
    content_hashes: usize,
}

impl SourceTable {
    fn intern(&mut self, source: &SourceText) -> usize {
        let identity = (source.as_str().as_ptr() as usize, source.as_str().len());
        if let Some(index) = self.identities.get(&identity).copied() {
            return index;
        }

        let mut hasher = DefaultHasher::new();
        #[cfg(test)]
        {
            self.content_hashes += 1;
        }
        source.as_str().hash(&mut hasher);
        let hash = hasher.finish();
        if let Some(candidates) = self.indices.get(&hash) {
            if let Some(index) = candidates
                .iter()
                .copied()
                .find(|index| self.sources[*index].as_str() == source.as_str())
            {
                self.identities.insert(identity, index);
                return index;
            }
        }
        let index = self.sources.len();
        self.sources.push(source.clone());
        self.identities.insert(identity, index);
        self.indices.entry(hash).or_default().push(index);
        index
    }

    fn index_of(&self, source: &SourceText) -> Option<usize> {
        let identity = (source.as_str().as_ptr() as usize, source.as_str().len());
        if let Some(index) = self.identities.get(&identity).copied() {
            return Some(index);
        }

        let mut hasher = DefaultHasher::new();
        source.as_str().hash(&mut hasher);
        let hash = hasher.finish();
        self.indices
            .get(&hash)?
            .iter()
            .copied()
            .find(|index| self.sources[*index].as_str() == source.as_str())
    }
}

fn collect_document_sources(nodes: &[IrNode], sources: &mut SourceTable) -> Result<(), String> {
    for node in nodes {
        collect_node_sources(node, sources)?;
    }
    Ok(())
}

fn collect_node_sources(node: &IrNode, sources: &mut SourceTable) -> Result<(), String> {
    match node {
        IrNode::Heading { content, .. } | IrNode::Paragraph { content, .. } => {
            collect_inline_sources(content, sources)?;
        }
        IrNode::Blockquote { content, .. } => collect_document_sources(content, sources)?,
        IrNode::UnorderedList { items, .. } | IrNode::OrderedList { items, .. } => {
            for item in items {
                collect_document_sources(&item.nodes, sources)?;
            }
        }
        IrNode::Table { header, rows, .. } => {
            collect_inline_sources_in_row(header, sources)?;
            for row in rows {
                collect_inline_sources_in_row(row, sources)?;
            }
        }
        IrNode::Component { component } => collect_component_sources(component, sources)?,
        IrNode::PageMarginContent { children, .. } => {
            collect_document_sources(children, sources)?;
        }
        IrNode::FunctionCall {
            positional_args,
            named_args,
            body,
            raw_body,
            ..
        } => {
            for value in positional_args {
                collect_value_sources(value, sources)?;
            }
            for argument in named_args {
                collect_value_sources(&argument.value, sources)?;
            }
            if let Some(body) = body {
                collect_document_sources(body, sources)?;
            }
            collect_raw_body_source(raw_body, sources)?;
        }
        IrNode::ChainedFunctionCall {
            head,
            chain,
            body,
            raw_body,
            ..
        } => {
            collect_call_segment_sources(head, sources)?;
            for segment in chain {
                collect_call_segment_sources(segment, sources)?;
            }
            if let Some(body) = body {
                collect_document_sources(body, sources)?;
            }
            collect_raw_body_source(raw_body, sources)?;
        }
        IrNode::FunctionDeclaration { name, body, .. } => {
            collect_value_sources(name, sources)?;
            collect_document_sources(body, sources)?;
        }
        IrNode::CodeBlock { .. }
        | IrNode::RawHtml { .. }
        | IrNode::TargetSpecificContent { .. }
        | IrNode::ThematicBreak { .. }
        | IrNode::PageBreak { .. }
        | IrNode::Math { .. } => {}
    }
    Ok(())
}

fn collect_component_sources(
    component: &IrComponent,
    sources: &mut SourceTable,
) -> Result<(), String> {
    match component {
        IrComponent::Stacked(component) => {
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::Container(component) => {
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::Landscape(component) => {
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::Clip(component) => {
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::Box(component) => {
            if let Some(title) = &component.title {
                collect_inline_sources(title, sources)?;
            }
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::Collapse(component) => {
            collect_inline_sources(&component.title, sources)?;
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::Todo(component) => {
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::SpeakerNote(component) => {
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::Fragment(component) => {
            collect_document_sources(&component.children, sources)?;
        }
        IrComponent::ExplicitError(_) | IrComponent::InvocationFailure(_) => {}
    }
    Ok(())
}

fn collect_inline_sources(inlines: &[IrInline], sources: &mut SourceTable) -> Result<(), String> {
    for inline in inlines {
        match inline {
            IrInline::Emphasis { content, .. }
            | IrInline::Strong { content, .. }
            | IrInline::TextSize { content, .. }
            | IrInline::TextCase { content, .. }
            | IrInline::TextVariant { content, .. }
            | IrInline::TextScript { content, .. }
            | IrInline::TextColor { content, .. }
            | IrInline::Underline { content, .. }
            | IrInline::Overline { content, .. }
            | IrInline::Strikethrough { content, .. }
            | IrInline::Link { content, .. }
            | IrInline::Image { content, .. } => {
                collect_inline_sources(content, sources)?;
            }
            IrInline::InlineCollapse { full, short, .. } => {
                collect_inline_sources(full, sources)?;
                collect_inline_sources(short, sources)?;
            }
            IrInline::DirectiveCall {
                positional_args,
                named_args,
                body,
                ..
            } => {
                for value in positional_args {
                    collect_value_sources(value, sources)?;
                }
                for argument in named_args {
                    collect_value_sources(&argument.value, sources)?;
                }
                if let Some(body) = body {
                    collect_inline_sources(body, sources)?;
                }
            }
            IrInline::ChainedDirectiveCall {
                head, chain, body, ..
            } => {
                collect_call_segment_sources(head, sources)?;
                for segment in chain {
                    collect_call_segment_sources(segment, sources)?;
                }
                if let Some(body) = body {
                    collect_inline_sources(body, sources)?;
                }
            }
            IrInline::Text { .. }
            | IrInline::Whitespace { .. }
            | IrInline::PageCounter { .. }
            | IrInline::PageNumberFormat { .. }
            | IrInline::PageNumberReset { .. }
            | IrInline::LastHeading { .. }
            | IrInline::Code { .. }
            | IrInline::Keybinding { .. }
            | IrInline::SoftBreak { .. }
            | IrInline::HardBreak { .. }
            | IrInline::RawHtml { .. }
            | IrInline::ExplicitError { .. }
            | IrInline::InvocationFailure { .. }
            | IrInline::TargetSpecificContent { .. } => {}
        }
    }
    Ok(())
}

fn collect_inline_sources_in_row(
    row: &IrTableRow,
    sources: &mut SourceTable,
) -> Result<(), String> {
    for cell in &row.cells {
        collect_inline_sources(&cell.content, sources)?;
    }
    Ok(())
}

fn collect_call_segment_sources(
    segment: &IrCallSegment,
    sources: &mut SourceTable,
) -> Result<(), String> {
    for value in &segment.positional_args {
        collect_value_sources(value, sources)?;
    }
    for argument in &segment.named_args {
        collect_value_sources(&argument.value, sources)?;
    }
    Ok(())
}

fn collect_value_sources(value: &IrValue, sources: &mut SourceTable) -> Result<(), String> {
    match value {
        IrValue::Collection(values) => {
            for value in values {
                collect_value_sources(value, sources)?;
            }
        }
        IrValue::Pair(pair) => {
            collect_value_sources(&pair.first, sources)?;
            collect_value_sources(&pair.second, sources)?;
        }
        IrValue::Dictionary(dictionary) => {
            for pair in &dictionary.entries {
                collect_value_sources(&pair.first, sources)?;
                collect_value_sources(&pair.second, sources)?;
            }
        }
        IrValue::Content(nodes) => collect_document_sources(nodes, sources)?,
        IrValue::Component(component) => collect_component_sources(component, sources)?,
        IrValue::Callable(callable) => collect_callable_sources(callable, sources)?,
        IrValue::InlineBody(body) => {
            collect_document_sources(&body.content, sources)?;
            collect_document_sources(&body.body, sources)?;
        }
        IrValue::String(_)
        | IrValue::Number(_)
        | IrValue::Boolean(_)
        | IrValue::Identifier(_)
        | IrValue::Size(_)
        | IrValue::Color(_)
        | IrValue::Enum(_)
        | IrValue::Range(_)
        | IrValue::Unit
        | IrValue::None => {}
    }
    Ok(())
}

fn collect_callable_sources(
    callable: &IrCallable,
    sources: &mut SourceTable,
) -> Result<(), String> {
    collect_document_sources(&callable.body, sources)?;
    if let Some(capture) = &callable.capture {
        for variable in &capture.variables {
            collect_value_sources(&variable.value, sources)?;
        }
        for function in &capture.functions {
            collect_callable_sources(&function.callable, sources)?;
        }
    }
    Ok(())
}

fn collect_raw_body_source(
    raw_body: &Option<IrRawBody>,
    sources: &mut SourceTable,
) -> Result<(), String> {
    let Some(raw_body) = raw_body else {
        return Ok(());
    };
    if raw_body.source.slice(raw_body.span).is_none() {
        return Err("IR raw-body span is outside its source buffer".to_string());
    }
    sources.intern(&raw_body.source);
    Ok(())
}

fn raw_body_source_ref(raw_body: &IrRawBody, sources: &SourceTable) -> Result<usize, String> {
    sources.index_of(&raw_body.source).ok_or_else(|| {
        "IR raw-body source was not collected before document serialization".to_string()
    })
}

fn source_from_wire(
    source: Option<SourceText>,
    source_ref: Option<usize>,
    sources: Option<&[SourceText]>,
    span: ByteSpan,
) -> Result<IrRawBody, String> {
    let source = match (source, source_ref, sources) {
        (Some(source), None, _) => source,
        (None, Some(source_ref), Some(sources)) => sources
            .get(source_ref)
            .ok_or_else(|| format!("IR raw-body source_ref {source_ref} is out of range"))?
            .clone(),
        (None, Some(_), None) => {
            return Err(
                "IR raw-body source_ref requires a document-level sources table".to_string(),
            )
        }
        (Some(_), Some(_), _) => {
            return Err("IR raw body cannot contain both source and source_ref".to_string())
        }
        (None, None, _) => return Err("IR raw body requires source or source_ref".to_string()),
    };
    if source.slice(span).is_none() {
        return Err("IR raw-body span is outside its source buffer".to_string());
    }
    Ok(IrRawBody::new(source, span))
}

/// Document-level metadata extracted during evaluation.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrMetadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub date: Option<String>,
    pub raw: Vec<(String, String)>,
    /// Final evaluator-owned document state, represented as immutable
    /// backend-neutral data.
    #[serde(default)]
    pub document_state: IrDocumentState,
}

/// Immutable document state snapshot produced after evaluation.
///
/// This is deliberately plain serializable data. Evaluator runtime carriers,
/// such as shared mutable handles, never cross into the IR boundary.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrDocumentState {
    /// The document's current `.docname`, or an empty string when unset.
    pub name: String,
    /// The document's current `.docdescription`, or an empty string when unset.
    pub description: String,
    /// The document's current `.doctype`, defaulting to `plain`.
    #[serde(default)]
    pub document_type: IrDocumentType,
    /// Authors in document-state insertion order.
    #[serde(default)]
    pub authors: Vec<IrDocumentAuthor>,
    /// Keywords in document-state insertion order.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// The document theme selected by `.theme`, if the setter has been called.
    ///
    /// `Some` with two absent components is distinct from `None`: the former
    /// records an explicit empty theme setter, while the latter means that no
    /// `.theme` call has committed state.
    #[serde(default)]
    pub theme: Option<IrDocumentTheme>,
    /// The document locale selected by `.doclang`, if the setter has been
    /// called. This is plain snapshot data; locale resolution is evaluator
    /// owned and no runtime resolver crosses the IR boundary.
    #[serde(default)]
    pub locale: Option<IrDocumentLocale>,
    /// The backend-neutral caption-position state selected by
    /// `.captionposition`. The optional overrides distinguish inherited
    /// positions from explicit values.
    #[serde(default)]
    pub caption_position: IrCaptionPositionInfo,
    /// Ordered document-numbering mutations produced by `.numbering` and
    /// `.nonumbering`. The evaluator preserves source order and merge intent;
    /// document-type defaults and renderer consumers remain downstream-owned.
    #[serde(default, skip_serializing_if = "IrNumberingState::is_empty")]
    pub numbering: IrNumberingState,
    /// Ordered bounded document-font layers selected by `.font`.
    ///
    /// This first slice carries only typed size state. Font-family
    /// classification and resource registration remain downstream-owned.
    #[serde(default, skip_serializing_if = "IrFontState::is_empty")]
    pub font: IrFontState,
    /// Global paragraph-style overrides selected by `.paragraphstyle`.
    /// Missing fields preserve renderer defaults or earlier explicit values.
    #[serde(default, skip_serializing_if = "IrParagraphStyleInfo::is_empty")]
    pub paragraph_style: IrParagraphStyleInfo,
    /// Explicit global heading depth selected by `.autopagebreak` or
    /// `.noautopagebreak`. `None` preserves the document-type-specific
    /// implicit default for the output backend to resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_page_break_max_depth: Option<u32>,
    /// Explicit document-global horizontal alignment selected by the bounded
    /// alignment-only `.pageformat` slice. `None` preserves the document and
    /// backend default. This is intentionally distinct from stacked main-axis
    /// alignment because `justify` is valid here but not for `.row`/`.column`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_alignment: Option<IrDocumentAlignment>,
    /// Explicit complete page geometry selected by the bounded `.pageformat`
    /// width/height slice. `None` preserves document-type/backend defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_geometry: Option<IrPageGeometry>,
    /// Explicit positive document-wide column count selected by the bounded
    /// global `.pageformat columns:{...}` slice. `None` preserves the
    /// document/backend default; non-positive inputs are discarded upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_columns: Option<u32>,
    /// Standard page-size selection from the bounded selector-free
    /// `.pageformat size:{...} orientation:{...}` slice. The format and
    /// explicit orientation are typed; when orientation is omitted, the
    /// document type captured at commit time remains the downstream default
    /// basis instead of fabricating a concrete orientation in evaluator state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<IrPageSizeSelection>,
    /// Global page margins selected by the bounded selector-free
    /// `.pageformat margin:{...}` slice. The four sides are fully expanded
    /// from the documented 1/2/4-value Sizes syntax. `None` preserves the
    /// document/backend default or a previously committed effective value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_margin: Option<IrPageMargins>,
    /// Global page border widths selected by the bounded selector-free
    /// `.pageformat` decoration slice. A present value is complete: when any
    /// border side is supplied, omitted sides are materialized as semantic
    /// zero rather than inherited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_border_widths: Option<IrPageBorderWidths>,
    /// Global page border color. Color-only updates deliberately do not
    /// fabricate border widths; an existing width state remains independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_border_color: Option<IrColor>,
    /// Global page background color selected by the bounded selector-free
    /// `.pageformat` decoration slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_background: Option<IrColor>,
    /// Ordered selector-free `.pageformat` mutations retained in source order.
    ///
    /// Existing flattened fields above remain the current bounded consumer
    /// compatibility surface. This ordered state records the layer information
    /// needed by later selector/precedence work without introducing backend
    /// objects or widening renderer support.
    #[serde(default, skip_serializing_if = "IrPageFormatState::is_empty")]
    pub page_format: IrPageFormatState,
    /// Slides-specific document configuration. `None` means no `.slides` setter committed state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slides: Option<IrSlidesConfiguration>,
}

/// One parsed token in Quarkdown's document numbering-format grammar.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrNumberingToken {
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    Literal(String),
}

/// Backend-neutral parsed numbering format. An empty token vector is the
/// explicit non-counting `none` format, not an omitted field.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrNumberingFormat {
    #[serde(default)]
    pub tokens: Vec<IrNumberingToken>,
}

/// One atomic document numbering mutation in source order.
///
/// Built-in keys are retained both in their typed field and in `extra`,
/// matching the canonical v2.5.1 audit. Unknown/custom keys live only in
/// `extra` and remain available to future numbered-content consumers.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrNumberingLayer {
    pub merge: bool,
    /// Document type in effect when this mutation committed. This freezes the
    /// default-numbering basis for merge semantics even if .doctype changes later.
    #[serde(default)]
    pub document_type: IrDocumentType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headings: Option<IrNumberingFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figures: Option<IrNumberingFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tables: Option<IrNumberingFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equations: Option<IrNumberingFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<IrNumberingFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footnotes: Option<IrNumberingFormat>,
    #[serde(default)]
    pub extra: Vec<(String, IrNumberingFormat)>,
}

/// Ordered numbering mutation state. This deliberately does not fabricate
/// unresolved document-type defaults at the evaluator/IR boundary.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrNumberingState {
    #[serde(default)]
    pub layers: Vec<IrNumberingLayer>,
}

impl IrNumberingState {
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }
}

/// One bounded backend-neutral document-font mutation.
///
/// The v2.5.1 public setter also accepts main/heading/code font-family
/// references. Those references require explicit family classification and
/// resource/media registration, so this first state slice deliberately
/// retains only the independently typed Size field. Unsupported family
/// inputs fail closed in the evaluator rather than being stored as ambiguous
/// strings.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrFontLayer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<IrSize>,
}

/// Ordered document-font state.
///
/// Source order is semantically relevant because later font layers have
/// higher priority and the last specified size wins at the downstream
/// renderer boundary.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrFontState {
    #[serde(default)]
    pub layers: Vec<IrFontLayer>,
}

impl IrFontState {
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }
}

/// Backend-neutral document paragraph-style state.
///
/// Values are relative numeric multipliers. `None` means no explicit
/// document override has been committed for that field; renderer and locale
/// defaults remain downstream-owned.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrParagraphStyleInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spacing: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indent: Option<f64>,
}

impl IrParagraphStyleInfo {
    pub fn is_empty(&self) -> bool {
        self.line_height.is_none()
            && self.letter_spacing.is_none()
            && self.spacing.is_none()
            && self.indent.is_none()
    }
}

/// Closed page-side selector accepted by bounded `.pageformat side:{...}` state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrPageSide {
    Left,
    Right,
}

/// Closed page-margin position domain accepted by `.pagemargin`.
///
/// Mirror positions preserve their authored identity in backend-neutral IR;
/// a renderer with physical page-side information resolves them to the
/// corresponding fixed position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrPageMarginPosition {
    TopLeftCorner,
    TopLeft,
    TopCenter,
    TopRight,
    TopRightCorner,
    RightTop,
    RightMiddle,
    RightBottom,
    BottomRightCorner,
    BottomRight,
    BottomCenter,
    BottomLeft,
    BottomLeftCorner,
    LeftBottom,
    LeftMiddle,
    LeftTop,
    TopOutsideCorner,
    TopOutside,
    BottomOutsideCorner,
    BottomOutside,
    TopInsideCorner,
    TopInside,
    BottomInsideCorner,
    BottomInside,
}

/// One validated finite, 1-based inclusive page range used by a page-format selector.
///
/// Source provenance stays on the evaluator-owned `IrRange`; document configuration
/// retains only the semantic endpoints required by later selector resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrPageRange {
    pub start: i32,
    pub end: i32,
}

/// Backend-neutral selector identity for one ordered page-format layer.
///
/// `None` on either dimension means that dimension is unfiltered. The enclosing
/// layer stores `selector: None` for the global case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrPageFormatSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<IrPageSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<IrPageRange>,
}

/// One ordered `.pageformat` mutation.
///
/// Every field is backend-neutral and optional so omission remains distinct
/// from an explicit value. The evaluator records successful bounded calls in
/// source order while existing flattened document fields continue to serve
/// only global consumers. Bounded scoped calls carry selector identity here
/// without being flattened into global renderer state.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrPageFormatLayer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<IrPageFormatSelector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<IrDocumentAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<IrSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<IrSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<IrPageSizeSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<IrPageMargins>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_widths: Option<IrPageBorderWidths>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_color: Option<IrColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<IrColor>,
}

/// Ordered page-format state.
///
/// The vector is deliberately append-only at the IR boundary because source
/// order and selector identity are required to reconstruct later same-selector
/// merge/override semantics. Empty state is omitted from serialized IR for
/// backward compatibility.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrPageFormatState {
    #[serde(default)]
    pub layers: Vec<IrPageFormatLayer>,
}

/// Transient backend-neutral field merge for one explicit page.
///
/// This value intentionally carries no selector identity because it may combine
/// global, side, range, and combined selector layers. It also does not resolve
/// cross-field rules such as standard size versus explicit width/height.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IrMergedPageFormatFields {
    pub alignment: Option<IrDocumentAlignment>,
    pub width: Option<IrSize>,
    pub height: Option<IrSize>,
    pub columns: Option<u32>,
    pub size: Option<IrPageSizeSelection>,
    pub margin: Option<IrPageMargins>,
    pub border_widths: Option<IrPageBorderWidths>,
    pub border_color: Option<IrColor>,
    pub background: Option<IrColor>,
}

/// Transient backend-neutral dimension composition for one explicit page.
///
/// `size` is the current standard-size base. Explicit `width` / `height`
/// override only their respective axes. When a later layer supplies a new
/// standard size, both earlier explicit-axis overrides are cleared before
/// that same layer's explicit width/height are applied.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IrComposedPageDimensions {
    pub size: Option<IrPageSizeSelection>,
    pub width: Option<IrSize>,
    pub height: Option<IrSize>,
}

/// Transient backend-neutral page-format state resolved for one explicit page.
///
/// Dimensions retain their cross-field composition rule separately from the
/// ordinary last-non-null field merge. The result carries no selector identity,
/// physical page dimensions, inferred page side, or renderer-specific state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IrResolvedPageFormat {
    pub dimensions: IrComposedPageDimensions,
    pub alignment: Option<IrDocumentAlignment>,
    pub columns: Option<u32>,
    pub margin: Option<IrPageMargins>,
    pub border_widths: Option<IrPageBorderWidths>,
    pub border_color: Option<IrColor>,
    pub background: Option<IrColor>,
}

impl IrComposedPageDimensions {
    /// Resolve the composed dimension state to complete page geometry.
    ///
    /// A complete explicit width+height pair is already concrete and remains
    /// applicable independently of document type. Otherwise the standard-size
    /// base must resolve for the final output type, and any explicit axis
    /// overrides only that axis.
    pub fn resolve_concrete_page_geometry(
        &self,
        output_document_type: IrDocumentType,
    ) -> Option<IrPageGeometry> {
        if let (Some(width), Some(height)) = (&self.width, &self.height) {
            return Some(IrPageGeometry {
                width: width.clone(),
                height: height.clone(),
            });
        }

        let base = self
            .size?
            .resolve_standard_page_geometry(output_document_type)?;
        Some(IrPageGeometry {
            width: self.width.clone().unwrap_or(base.width),
            height: self.height.clone().unwrap_or(base.height),
        })
    }

    fn overlay_layer(&mut self, later: &IrPageFormatLayer) {
        if let Some(value) = &later.size {
            self.size = Some(*value);
            self.width = None;
            self.height = None;
        }
        if let Some(value) = &later.width {
            self.width = Some(value.clone());
        }
        if let Some(value) = &later.height {
            self.height = Some(value.clone());
        }
    }
}

impl IrMergedPageFormatFields {
    fn overlay_non_null_from(&mut self, later: &IrPageFormatLayer) {
        if let Some(value) = &later.alignment {
            self.alignment = Some(*value);
        }
        if let Some(value) = &later.width {
            self.width = Some(value.clone());
        }
        if let Some(value) = &later.height {
            self.height = Some(value.clone());
        }
        if let Some(value) = &later.columns {
            self.columns = Some(*value);
        }
        if let Some(value) = &later.size {
            self.size = Some(*value);
        }
        if let Some(value) = &later.margin {
            self.margin = Some(value.clone());
        }
        if let Some(value) = &later.border_widths {
            self.border_widths = Some(value.clone());
        }
        if let Some(value) = &later.border_color {
            self.border_color = Some(value.clone());
        }
        if let Some(value) = &later.background {
            self.background = Some(value.clone());
        }
    }
}

impl IrPageRange {
    fn contains(&self, page_number: i32) -> bool {
        page_number >= self.start && page_number <= self.end
    }
}

impl IrPageFormatSelector {
    fn matches_page(&self, page_number: i32, side: IrPageSide) -> bool {
        let side_matches = match self.side {
            None => true,
            Some(expected) => expected == side,
        };
        let page_matches = match self.pages {
            None => true,
            Some(range) => range.contains(page_number),
        };
        side_matches && page_matches
    }
}

impl IrPageFormatLayer {
    fn overlay_non_null_from(&mut self, later: &Self) {
        debug_assert_eq!(self.selector, later.selector);

        if let Some(value) = &later.alignment {
            self.alignment = Some(*value);
        }
        if let Some(value) = &later.width {
            self.width = Some(value.clone());
        }
        if let Some(value) = &later.height {
            self.height = Some(value.clone());
        }
        if let Some(value) = &later.columns {
            self.columns = Some(*value);
        }
        if let Some(value) = &later.size {
            self.size = Some(*value);
        }
        if let Some(value) = &later.margin {
            self.margin = Some(value.clone());
        }
        if let Some(value) = &later.border_widths {
            self.border_widths = Some(value.clone());
        }
        if let Some(value) = &later.border_color {
            self.border_color = Some(value.clone());
        }
        if let Some(value) = &later.background {
            self.background = Some(value.clone());
        }
    }
}

impl IrPageFormatState {
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Return source-ordered layers whose selectors admit one explicit page.
    ///
    /// The caller supplies the already-resolved page side. This helper does
    /// not infer left/right from page parity, merge applicable layers, choose
    /// cross-selector precedence, or widen renderer support. Non-positive
    /// page numbers fail closed.
    pub fn applicable_layers_for_page(
        &self,
        page_number: i32,
        side: IrPageSide,
    ) -> Vec<&IrPageFormatLayer> {
        if page_number <= 0 {
            return Vec::new();
        }

        self.layers
            .iter()
            .filter(|layer| match layer.selector {
                None => true,
                Some(selector) => selector.matches_page(page_number, side),
            })
            .collect()
    }

    /// Merge non-null fields from all layers applicable to one explicit page.
    ///
    /// Applicable layers are folded in original source order, so later
    /// non-null fields replace earlier values while omitted fields inherit.
    /// This establishes only cross-selector field precedence. It does not
    /// resolve cross-field composition such as size versus width/height and
    /// does not widen renderer support.
    pub fn merge_applicable_fields_for_page(
        &self,
        page_number: i32,
        side: IrPageSide,
    ) -> Option<IrMergedPageFormatFields> {
        let applicable = self.applicable_layers_for_page(page_number, side);
        if applicable.is_empty() {
            return None;
        }

        let mut merged = IrMergedPageFormatFields::default();
        for layer in applicable {
            merged.overlay_non_null_from(layer);
        }
        Some(merged)
    }

    /// Compose page-size and explicit-axis fields for one explicit page.
    ///
    /// Each applicable layer first applies its standard size, if any, as the
    /// two-axis base and then applies explicit width/height as per-axis
    /// overrides. A later standard-size layer therefore replaces both earlier
    /// axes before its own explicit overrides are considered. Physical page
    /// dimensions and renderer applicability remain downstream-owned.
    pub fn compose_applicable_page_dimensions(
        &self,
        page_number: i32,
        side: IrPageSide,
    ) -> Option<IrComposedPageDimensions> {
        let applicable = self.applicable_layers_for_page(page_number, side);
        if applicable.is_empty() {
            return None;
        }

        let mut dimensions = IrComposedPageDimensions::default();
        for layer in applicable {
            dimensions.overlay_layer(layer);
        }
        Some(dimensions)
    }

    /// Resolve the bounded page-format state applicable to one explicit page.
    ///
    /// Applicable layers are folded once in source order. Ordinary fields use
    /// last-non-null inheritance, while page dimensions retain the distinct
    /// standard-size reset plus per-axis override rule. The caller supplies the
    /// typed page side; this helper does not infer parity, resolve physical
    /// dimensions, or widen renderer support.
    pub fn resolve_applicable_page_format(
        &self,
        page_number: i32,
        side: IrPageSide,
    ) -> Option<IrResolvedPageFormat> {
        let applicable = self.applicable_layers_for_page(page_number, side);
        if applicable.is_empty() {
            return None;
        }

        let mut merged = IrMergedPageFormatFields::default();
        let mut dimensions = IrComposedPageDimensions::default();
        for layer in applicable {
            merged.overlay_non_null_from(layer);
            dimensions.overlay_layer(layer);
        }

        Some(IrResolvedPageFormat {
            dimensions,
            alignment: merged.alignment,
            columns: merged.columns,
            margin: merged.margin,
            border_widths: merged.border_widths,
            border_color: merged.border_color,
            background: merged.background,
        })
    }

    /// Compose only selector-free page-size and explicit-axis fields.
    ///
    /// Global dimension layers are folded in source order with the same
    /// cross-field rule as explicit-page composition: a standard-size layer
    /// replaces both previously composed axes, then explicit width/height in
    /// that same layer override their respective axes. Non-dimension and
    /// selector-scoped layers are ignored. Semantic no-op layers therefore
    /// preserve the previously composed global dimensions.
    pub fn compose_global_page_dimensions(&self) -> Option<IrComposedPageDimensions> {
        let mut dimensions = IrComposedPageDimensions::default();
        let mut saw_dimension_layer = false;

        for layer in self.layers.iter().filter(|layer| layer.selector.is_none()) {
            if layer.size.is_none() && layer.width.is_none() && layer.height.is_none() {
                continue;
            }
            saw_dimension_layer = true;
            dimensions.overlay_layer(layer);
        }

        saw_dimension_layer.then_some(dimensions)
    }

    /// Fold only layers with exactly the requested selector identity.
    ///
    /// Matching layers are applied in source order. Later non-null fields
    /// replace earlier values while omitted fields inherit. Distinct selector
    /// groups are deliberately left uncombined so this helper does not invent
    /// cross-selector precedence or renderer behavior.
    pub fn resolve_exact_selector(
        &self,
        selector: Option<IrPageFormatSelector>,
    ) -> Option<IrPageFormatLayer> {
        let mut resolved: Option<IrPageFormatLayer> = None;

        for layer in self
            .layers
            .iter()
            .filter(|layer| layer.selector == selector)
        {
            if let Some(current) = resolved.as_mut() {
                current.overlay_non_null_from(layer);
            } else {
                resolved = Some(layer.clone());
            }
        }

        resolved
    }
}

/// Closed standard paper/page formats accepted by `.pageformat size:{...}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrPageSizeFormat {
    A0,
    A1,
    A2,
    A3,
    A4,
    A5,
    A6,
    A7,
    A8,
    A9,
    A10,
    B0,
    B1,
    B2,
    B3,
    B4,
    B5,
    Letter,
    Legal,
    Ledger,
}

/// Closed orientation domain used only when a standard page size is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrPageOrientation {
    Portrait,
    Landscape,
}

/// Backend-neutral standard page-size selection.
///
/// `orientation: None` means the source omitted the orientation argument.
/// `document_type` freezes the preferred-orientation basis that was current
/// when this layer committed; downstream consumers may resolve that default
/// without consulting a later `.doctype` mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrPageSizeSelection {
    pub format: IrPageSizeFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<IrPageOrientation>,
    #[serde(default)]
    pub document_type: IrDocumentType,
}

impl IrPageSizeFormat {
    fn portrait_dimensions_mm(self) -> (f64, f64) {
        match self {
            Self::A0 => (841.0, 1189.0),
            Self::A1 => (594.0, 841.0),
            Self::A2 => (420.0, 594.0),
            Self::A3 => (297.0, 420.0),
            Self::A4 => (210.0, 297.0),
            Self::A5 => (148.0, 210.0),
            Self::A6 => (105.0, 148.0),
            Self::A7 => (74.0, 105.0),
            Self::A8 => (52.0, 74.0),
            Self::A9 => (37.0, 52.0),
            Self::A10 => (26.0, 37.0),
            Self::B0 => (1000.0, 1414.0),
            Self::B1 => (707.0, 1000.0),
            Self::B2 => (500.0, 707.0),
            Self::B3 => (353.0, 500.0),
            Self::B4 => (250.0, 353.0),
            Self::B5 => (176.0, 250.0),
            Self::Letter => (215.9, 279.4),
            Self::Legal => (215.9, 355.6),
            Self::Ledger => (279.4, 431.8),
        }
    }
}

impl IrPageSizeSelection {
    /// Resolve a standard-size selection to explicit physical page geometry.
    ///
    /// The pinned setter materializes a selected standard format to concrete
    /// page width/height when the layer is authored. Final document type does
    /// not gate those dimensions. An omitted orientation uses the preferred
    /// orientation of the document type captured when the layer committed.
    pub fn resolve_standard_page_geometry(
        self,
        _output_document_type: IrDocumentType,
    ) -> Option<IrPageGeometry> {
        let orientation = match self.orientation {
            Some(orientation) => orientation,
            None => match self.document_type {
                IrDocumentType::Slides => IrPageOrientation::Landscape,
                IrDocumentType::Plain | IrDocumentType::Paged | IrDocumentType::Docs => {
                    IrPageOrientation::Portrait
                }
            },
        };
        let portrait = self.format.portrait_dimensions_mm();
        let (width, height) = match orientation {
            IrPageOrientation::Portrait => portrait,
            IrPageOrientation::Landscape => (portrait.1, portrait.0),
        };

        Some(IrPageGeometry {
            width: IrSize {
                value: width,
                unit: IrSizeUnit::Mm,
            },
            height: IrSize {
                value: height,
                unit: IrSizeUnit::Mm,
            },
        })
    }
}

/// Backend-neutral complete page geometry.
///
/// This stores only explicit semantic sizes. Document-type defaults and
/// renderer-specific page dimensions remain backend-owned.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrPageGeometry {
    pub width: IrSize,
    pub height: IrSize,
}

/// Backend-neutral complete page margins for one selector-free
/// `.pageformat margin:{...}` state update.
///
/// The evaluator expands the documented Sizes shorthand into an explicit
/// top/right/bottom/left value before this state crosses the IR boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrPageMargins {
    pub top: IrSize,
    pub right: IrSize,
    pub bottom: IrSize,
    pub left: IrSize,
}

/// Backend-neutral complete page border widths for one selector-free
/// `.pageformat` state update.
///
/// This representation intentionally stores all four sides once any border
/// side is present. It preserves the v2.5.1 contract where omitted sides are
/// explicit zero rather than inherited from an earlier layer.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrPageBorderWidths {
    pub top: IrSize,
    pub right: IrSize,
    pub bottom: IrSize,
    pub left: IrSize,
}

/// Backend-neutral slides document configuration.
///
/// A `None` field preserves the renderer/theme default. Renderer-specific
/// geometry, interactive controls, speaker-view behavior, and transition
/// rendering remain backend-owned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrSlidesConfiguration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_notes: Option<bool>,
    /// A transition exists only when the source supplies a non-null style.
    /// A standalone speed argument is validated but has no semantic state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<IrSlideTransition>,
}

/// Backend-neutral transition configuration for an interactive slide deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrSlideTransition {
    pub style: IrSlideTransitionStyle,
    #[serde(default, skip_serializing_if = "IrSlideTransitionSpeed::is_default")]
    pub speed: IrSlideTransitionSpeed,
}

/// The public closed slide-transition style domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrSlideTransitionStyle {
    None,
    Fade,
    Slide,
    Zoom,
}

/// The public closed slide-transition speed domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum IrSlideTransitionSpeed {
    #[default]
    Default,
    Fast,
    Slow,
}

impl IrSlideTransitionSpeed {
    fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }
}

/// Backend-neutral horizontal text alignment shared by document-global and
/// component-local style consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrDocumentAlignment {
    Start,
    Center,
    End,
    Justify,
}

/// Backend-neutral locale data retained by the bounded `.doclang` slice.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrDocumentLocale {
    /// Canonical BCP 47-style tag selected by the evaluator.
    pub tag: String,
    /// Display name returned by the `.doclang` getter. The serialized field name is
    /// retained for IR wire compatibility; Quarkdown v2.6.0 returns this value in English.
    pub localized_name: String,
}

/// Backend-neutral document theme components.
///
/// This state intentionally carries no theme registry, renderer object, or
/// filesystem identity. Theme existence and rendering remain downstream
/// responsibilities.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrDocumentTheme {
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub layout: Option<String>,
}

/// A backend-neutral document author with bounded, ordered string metadata.
///
/// The ordered pairs preserve the observable dictionary iteration order from
/// Quarkdown without introducing a backend-specific author representation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrDocumentAuthor {
    pub name: String,
    /// Additional string information such as `email` or `website`.
    #[serde(default)]
    pub info: Vec<(String, String)>,
}

/// The closed caption-position enum exposed by Quarkdown's
/// `.captionposition` builtin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum IrCaptionPosition {
    Top,
    #[default]
    Bottom,
}

/// Backend-neutral caption-position state retained by the bounded M3 slice.
///
/// `None` on an element-specific field means that the element inherits the
/// current `default`; it is not equivalent to storing `Bottom` explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct IrCaptionPositionInfo {
    #[serde(default)]
    pub default: IrCaptionPosition,
    #[serde(default)]
    pub figures: Option<IrCaptionPosition>,
    #[serde(default)]
    pub tables: Option<IrCaptionPosition>,
    #[serde(default)]
    pub code_blocks: Option<IrCaptionPosition>,
}

/// The closed document-type enum exposed by Quarkdown's `.doctype` builtin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum IrDocumentType {
    #[default]
    Plain,
    Paged,
    Slides,
    Docs,
}

impl IrDocumentType {
    pub fn quarkdown_name(self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::Paged => "paged",
            Self::Slides => "slides",
            Self::Docs => "docs",
        }
    }
}

/// A backend-neutral numeric size with a closed public unit set.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrSize {
    pub value: f64,
    pub unit: IrSizeUnit,
}

/// Units accepted by Quarkdown v2.5.1 size conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrSizeUnit {
    Px,
    Pt,
    Cm,
    Mm,
    In,
    Em,
    Percent,
}

/// A backend-neutral RGBA color.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    /// Alpha is the upstream 0.0..=1.0 fraction, not a backend byte/string.
    pub alpha: f64,
}

/// A closed, backend-neutral semantic component family.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum IrComponent {
    Stacked(IrStackedComponent),
    Container(IrContainerComponent),
    Landscape(IrLandscapeComponent),
    Clip(IrClipComponent),
    Box(IrBoxComponent),
    Collapse(IrCollapseComponent),
    Todo(IrTodoComponent),
    SpeakerNote(IrSpeakerNoteComponent),
    Fragment(IrFragmentComponent),
    ExplicitError(IrExplicitErrorComponent),
    InvocationFailure(IrInvocationFailureComponent),
}

impl IrComponent {
    /// Returns the source span of the component-producing call.
    pub fn span(&self) -> SourceSpan {
        match self {
            Self::Stacked(component) => component.span,
            Self::Container(component) => component.span,
            Self::Landscape(component) => component.span,
            Self::Clip(component) => component.span,
            Self::Box(component) => component.span,
            Self::Collapse(component) => component.span,
            Self::Todo(component) => component.span,
            Self::SpeakerNote(component) => component.span,
            Self::Fragment(component) => component.span,
            Self::ExplicitError(component) => component.span,
            Self::InvocationFailure(component) => component.span,
        }
    }
}

/// A backend-neutral explicit document error produced by Quarkdown `.error`.
///
/// This stores the converted message plus the independently evidenced exact
/// source-call spelling when it can be recovered from immutable source
/// provenance. Rendering style and native stderr/exit behavior remain
/// host/backend concerns.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrExplicitErrorComponent {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_echo: Option<String>,
    pub span: SourceSpan,
}

/// A backend-neutral recoverable document-output representation of a failed
/// invocation.
///
/// Unlike `IrExplicitErrorComponent`, this is not an authored `.error`
/// request. It records a completed evaluator failure after rollback so a
/// supported document-output owner can preserve the exact authored invocation
/// source without carrying callable, checkpoint, or renderer state into final
/// IR.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrInvocationFailureComponent {
    pub message: String,
    pub source_echo: String,
    pub span: SourceSpan,
}

/// The backend-neutral semantic state produced by `.landscape`.
///
/// The 90-degree counter-clockwise transformation is a consumer semantic;
/// angle, page, and backend-specific rendering details stay out of the IR.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrLandscapeComponent {
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// Bounded backend-neutral semantic state produced by Quarkdown `.clip`.
///
/// The closed shape identity is retained without embedding CSS clip paths or
/// Typst syntax in the IR. Exact renderer geometry remains backend-owned.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrClipComponent {
    pub shape: IrClipShape,
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// The public closed shape domain of the bounded Quarkdown `.clip` contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrClipShape {
    Circle,
}

/// Bounded backend-neutral semantic state produced by the Quarkdown `.box`
/// callout subset.
///
/// An authored rich inline title is distinct from an omitted title. The closed
/// Box type and optional typed padding/background/foreground overrides stay
/// backend-neutral; automatic localization and exact theme/CSS parity remain
/// renderer/product residuals instead of being flattened into styling strings.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrBoxComponent {
    #[serde(default, skip_serializing_if = "IrBoxType::is_callout")]
    pub box_type: IrBoxType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<Vec<IrInline>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding: Option<Box<IrSize>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Box<IrColor>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<Box<IrColor>>,
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// The public closed type domain of a Quarkdown `.box` callout.
///
/// Exact theme colors and HTML/CSS presentation remain renderer concerns. The
/// enum preserves the authored semantic identity without introducing a
/// generic style escape hatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum IrBoxType {
    #[default]
    Callout,
    Tip,
    Note,
    Warning,
    Error,
}

impl IrBoxType {
    fn is_callout(&self) -> bool {
        matches!(self, Self::Callout)
    }
}

/// Bounded backend-neutral semantic state produced by Quarkdown `.collapse`.
///
/// The interactive renderer behavior remains a backend capability. IR retains
/// the rich inline title, initial open/closed state, structured body, and call
/// provenance so a static backend can faithfully render the initial state
/// without flattening the component.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrCollapseComponent {
    pub title: Vec<IrInline>,
    pub is_open: bool,
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// Bounded backend-neutral semantic state produced by Quarkdown `.todo`.
///
/// `.todo` is a warning-box content primitive, not a generic styling
/// container. The evaluated display title is retained explicitly so renderer
/// output cannot silently lose the warning-box heading.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrTodoComponent {
    pub title: String,
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// Backend-neutral speaker-note content attached to the surrounding slide.
///
/// Visibility is selected by final slides document configuration at the
/// backend boundary. The component retains structured content even when the
/// selected renderer omits it from ordinary presentation output.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrSpeakerNoteComponent {
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// Backend-neutral content whose visibility changes across slide fragment states.
///
/// The closed behavior identity is retained without embedding Reveal.js or
/// Typst syntax. Static renderers may expand the surrounding slide into an
/// ordered sequence of snapshots while interactive renderers can consume the
/// same semantic transitions directly.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrFragmentComponent {
    #[serde(default, skip_serializing_if = "IrFragmentBehavior::is_show")]
    pub behavior: IrFragmentBehavior,
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// The public closed behavior domain of Quarkdown `.fragment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum IrFragmentBehavior {
    #[default]
    Show,
    Hide,
    SemiHide,
    ShowHide,
}

impl IrFragmentBehavior {
    fn is_show(&self) -> bool {
        matches!(self, Self::Show)
    }
}

/// The backend-neutral container state consumed by `.container`, `.center`,
/// and `.align`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrContainerComponent {
    /// An explicit width constraint, if one was supplied.
    #[serde(default)]
    pub width: Option<Box<IrSize>>,
    /// An explicit height constraint, if one was supplied.
    #[serde(default)]
    pub height: Option<Box<IrSize>>,
    pub full_width: bool,
    /// Whether the container requests the parent multi-column span.
    ///
    /// This is component-local layout state. It does not select or mutate the
    /// document-wide column count.
    #[serde(default)]
    pub full_column_span: bool,
    /// `None` represents an unaligned ordinary container.
    #[serde(default)]
    pub alignment: Option<IrContainerAlignment>,
    /// Explicit component-local text alignment. When omitted, text inherits
    /// the component content alignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_alignment: Option<IrDocumentAlignment>,
    /// An explicit component-local background color, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Box<IrColor>>,
    /// An explicit component-local foreground/text color, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground: Option<Box<IrColor>>,
    /// An explicit component-local border color, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<Box<IrColor>>,
    /// Explicit component-local border widths expanded to all four sides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_widths: Option<Box<IrContainerBorderWidths>>,
    /// Explicit component-local outer spacing expanded to all four sides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margin: Option<Box<IrContainerMargin>>,
    /// Explicit component-local content padding expanded to all four sides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding: Option<Box<IrContainerPadding>>,
    /// Explicit component-local corner radii expanded to all four corners.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<Box<IrContainerRadius>>,
    /// An explicit component-local relative font size, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<IrTextSize>,
    /// An explicit component-local non-default font weight, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<IrTextWeight>,
    /// An explicit component-local non-default font style, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_style: Option<IrTextStyle>,
    /// An explicit component-local non-default font variant, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_variant: Option<IrTextVariant>,
    /// An explicit component-local non-default text decoration, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_decoration: Option<IrTextDecoration>,
    /// An explicit component-local non-default text case, if one was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_case: Option<IrTextCase>,
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// Backend-neutral per-side padding for a Container component.
///
/// The evaluator expands Quarkdown's documented one/two/four-value `Sizes`
/// shorthand before the value crosses the IR boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrContainerPadding {
    pub top: IrSize,
    pub right: IrSize,
    pub bottom: IrSize,
    pub left: IrSize,
}

/// Backend-neutral per-side outer spacing for a Container component.
///
/// The evaluator expands Quarkdown's documented one/two/four-value `Sizes`
/// shorthand before the value crosses the IR boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrContainerMargin {
    pub top: IrSize,
    pub right: IrSize,
    pub bottom: IrSize,
    pub left: IrSize,
}

/// Backend-neutral per-side border widths for a Container component.
///
/// The evaluator expands Quarkdown's documented one/two/four-value `Sizes`
/// shorthand before the value crosses the IR boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrContainerBorderWidths {
    pub top: IrSize,
    pub right: IrSize,
    pub bottom: IrSize,
    pub left: IrSize,
}

/// Backend-neutral per-corner radius for a Container component.
///
/// The evaluator expands Quarkdown's documented one/two/four-value `Sizes`
/// shorthand before the value crosses the IR boundary.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrContainerRadius {
    pub top_left: IrSize,
    pub top_right: IrSize,
    pub bottom_right: IrSize,
    pub bottom_left: IrSize,
}

/// Logical container alignment used by the bounded `.center` and `.align`
/// consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrContainerAlignment {
    Start,
    Center,
    End,
}

/// The semantic state shared by row, column, and grid components.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrStackedComponent {
    pub layout: IrStackedLayout,
    /// Explicit main-axis alignment. `None` means a row/column omitted the
    /// argument and must inherit final document-global alignment at output time.
    /// Grid evaluation always publishes an explicit/defaulted value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_axis_alignment: Option<IrMainAxisAlignment>,
    pub cross_axis_alignment: IrCrossAxisAlignment,
    pub row_gap: Option<IrSize>,
    pub column_gap: Option<IrSize>,
    pub children: Vec<IrNode>,
    pub span: SourceSpan,
}

/// The closed layout family of a stacked component.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrStackedLayout {
    Row,
    Column,
    Grid { columns: NonZeroU32 },
}

/// Main-axis alignment semantics for a stacked component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrMainAxisAlignment {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Cross-axis alignment semantics for a stacked component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrCrossAxisAlignment {
    Start,
    Center,
    End,
    Stretch,
}

/// A closed, domain-preserving enum value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrEnumValue {
    DocumentType(IrDocumentType),
    PageSizeFormat(IrPageSizeFormat),
    PageOrientation(IrPageOrientation),
    PageSide(IrPageSide),
    PageMarginPosition(IrPageMarginPosition),
    CaptionPosition(IrCaptionPosition),
    StackedMainAxisAlignment(IrMainAxisAlignment),
    StackedCrossAxisAlignment(IrCrossAxisAlignment),
    ContainerAlignment(IrContainerAlignment),
    BoxType(IrBoxType),
    ClipShape(IrClipShape),
    SlideTransitionStyle(IrSlideTransitionStyle),
    SlideTransitionSpeed(IrSlideTransitionSpeed),
    FragmentBehavior(IrFragmentBehavior),
}

/// A closed target discriminator for native content that remains opaque until
/// backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NativeTarget {
    Html,
    /// Raw Markdown content, retained for a future Markdown output target.
    Markdown,
}

/// Evaluated target-specific content with source provenance.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TargetSpecificContent {
    pub target: NativeTarget,
    pub content: String,
    pub span: SourceSpan,
}

/// Target-neutral source-backed body retained alongside a structured call
/// body. The immutable source buffer is shared by nested bodies and `span` is
/// the exact upstream body-token range. Evaluator target consumers derive
/// their own value lazily from this source slice; no target-specific or
/// evaluator-only state is stored here.
#[derive(Debug, Clone, PartialEq)]
pub struct IrRawBody {
    pub source: SourceText,
    /// A byte range local to `source`. Caller/document provenance belongs to
    /// the containing IR node and is deliberately not encoded in this range.
    pub span: ByteSpan,
}

impl IrRawBody {
    pub fn new(source: SourceText, span: ByteSpan) -> Self {
        Self { source, span }
    }
}

#[derive(serde::Serialize)]
struct IrRawBodySourceFields<'a> {
    source: &'a SourceText,
    span: ByteSpan,
}

#[derive(serde::Deserialize)]
struct IrRawBodyFields {
    #[serde(default)]
    source: Option<SourceText>,
    #[serde(default)]
    source_ref: Option<usize>,
    span: RawBodySpan,
}

impl serde::Serialize for IrRawBody {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        if self.source.slice(self.span).is_none() {
            return Err(serde::ser::Error::custom(
                "IR raw-body span is outside its source buffer",
            ));
        }
        IrRawBodySourceFields {
            source: &self.source,
            span: self.span,
        }
        .serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for IrRawBody {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let fields = IrRawBodyFields::deserialize(deserializer)?;
        decode_raw_body_fields(fields).map_err(serde::de::Error::custom)
    }
}

fn decode_raw_body_fields(fields: IrRawBodyFields) -> Result<IrRawBody, String> {
    source_from_wire(
        fields.source,
        fields.source_ref,
        None,
        fields.span.into_byte_span(),
    )
}

/// The current raw-body wire range is source-local. The optional source ID is
/// accepted only for decoding the pre-ByteSpan inline-source format; it is
/// deliberately discarded because a raw body no longer carries caller
/// provenance.
#[derive(Debug, Clone, serde::Deserialize)]
struct RawBodySpan {
    start: usize,
    end: usize,
    #[serde(default)]
    source_id: Option<SourceId>,
}

impl RawBodySpan {
    fn into_byte_span(self) -> ByteSpan {
        let _ = self.source_id;
        ByteSpan::new(self.start, self.end)
    }
}

impl From<ByteSpan> for RawBodySpan {
    fn from(span: ByteSpan) -> Self {
        Self {
            start: span.start,
            end: span.end,
            source_id: None,
        }
    }
}

impl serde::Serialize for RawBodySpan {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        ByteSpan::new(self.start, self.end).serialize(serializer)
    }
}

/// Private document wire representation. `source_ref` exists only here: a
/// standalone `IrNode` always uses the inline `IrRawBody` representation and
/// therefore cannot manufacture a source-backed value without its source.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireRawBody {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<SourceText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_ref: Option<usize>,
    span: RawBodySpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum WireNode {
    Heading {
        #[serde(default, skip_serializing_if = "IrHeadingKind::is_standard")]
        kind: IrHeadingKind,
        level: usize,
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    Paragraph {
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    Blockquote {
        content: Vec<WireNode>,
        span: SourceSpan,
    },
    UnorderedList {
        items: Vec<WireListItem>,
        span: SourceSpan,
    },
    OrderedList {
        items: Vec<WireListItem>,
        start: usize,
        span: SourceSpan,
    },
    Table {
        header: WireTableRow,
        rows: Vec<WireTableRow>,
        span: SourceSpan,
    },
    CodeBlock {
        language: Option<String>,
        info: Option<String>,
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line_numbers: Option<bool>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        callouts: Vec<IrCodeCallout>,
        span: SourceSpan,
    },
    RawHtml {
        source: String,
        span: SourceSpan,
    },
    TargetSpecificContent {
        content: TargetSpecificContent,
    },
    Component {
        component: WireComponent,
    },
    PageMarginContent {
        position: IrPageMarginPosition,
        children: Vec<WireNode>,
        span: SourceSpan,
    },
    FunctionCall {
        name: String,
        positional_args: Vec<WireValue>,
        named_args: Vec<WireNamedArg>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ordered_args: Option<Vec<IrCallArgument>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lambda_parameters: Option<Vec<IrParameter>>,
        body: Option<Vec<WireNode>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_body: Option<WireRawBody>,
        span: SourceSpan,
    },
    ChainedFunctionCall {
        head: WireCallSegment,
        chain: Vec<WireCallSegment>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lambda_parameters: Option<Vec<IrParameter>>,
        body: Option<Vec<WireNode>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_body: Option<WireRawBody>,
        span: SourceSpan,
    },
    FunctionDeclaration {
        name: WireValue,
        parameters: Vec<IrParameter>,
        body: Vec<WireNode>,
        span: SourceSpan,
    },
    ThematicBreak {
        span: SourceSpan,
    },
    PageBreak {
        span: SourceSpan,
    },
    Math {
        source: String,
        display: bool,
        span: SourceSpan,
    },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum WireInline {
    Text {
        content: String,
        span: SourceSpan,
    },
    Whitespace {
        width: Option<IrSize>,
        height: Option<IrSize>,
        span: SourceSpan,
    },
    PageCounter {
        target: IrPageCounterTarget,
        span: SourceSpan,
    },
    PageNumberFormat {
        format: String,
        span: SourceSpan,
    },
    PageNumberReset {
        start: i32,
        span: SourceSpan,
    },
    LastHeading {
        depth: i32,
        span: SourceSpan,
    },
    Emphasis {
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    Strong {
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    TextSize {
        size: IrTextSize,
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    TextCase {
        case: IrTextCase,
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    TextVariant {
        variant: IrTextVariant,
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    TextScript {
        script: IrTextScript,
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    TextColor {
        color: IrColor,
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    Underline {
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    Overline {
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    Strikethrough {
        content: Vec<WireInline>,
        span: SourceSpan,
    },
    InlineCollapse {
        full: Vec<WireInline>,
        short: Vec<WireInline>,
        is_open: bool,
        span: SourceSpan,
    },
    DirectiveCall {
        name: String,
        positional_args: Vec<WireValue>,
        named_args: Vec<WireNamedArg>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ordered_args: Option<Vec<IrCallArgument>>,
        body: Option<Vec<WireInline>>,
        span: SourceSpan,
    },
    ChainedDirectiveCall {
        head: WireCallSegment,
        chain: Vec<WireCallSegment>,
        body: Option<Vec<WireInline>>,
        span: SourceSpan,
    },
    Link {
        content: Vec<WireInline>,
        destination: String,
        title: Option<String>,
        span: SourceSpan,
    },
    Image {
        content: Vec<WireInline>,
        destination: String,
        title: Option<String>,
        span: SourceSpan,
    },
    ExplicitError {
        component: IrExplicitErrorComponent,
    },
    InvocationFailure {
        component: IrInvocationFailureComponent,
    },
    Code {
        content: String,
        span: SourceSpan,
    },
    Keybinding {
        parts: Vec<IrKeybindingPart>,
        span: SourceSpan,
    },
    SoftBreak {
        span: SourceSpan,
    },
    HardBreak {
        span: SourceSpan,
    },
    RawHtml {
        content: String,
        span: SourceSpan,
    },
    TargetSpecificContent {
        content: TargetSpecificContent,
    },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum WireValue {
    String(String),
    Number(f64),
    Boolean(bool),
    Identifier(String),
    Size(IrSize),
    Color(IrColor),
    Enum(IrEnumValue),
    Range(IrRange),
    Collection(Vec<WireValue>),
    Pair(WirePair),
    Dictionary(WireDictionary),
    Content(Vec<WireNode>),
    Component(Box<WireComponent>),
    Unit,
    None,
    Callable(WireCallable),
    InlineBody(WireInlineBody),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WirePair {
    first: Box<WireValue>,
    second: Box<WireValue>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireDictionary {
    entries: Vec<WirePair>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireNamedArg {
    name: String,
    name_span: SourceSpan,
    value: WireValue,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireCallSegment {
    name: String,
    name_span: SourceSpan,
    positional_args: Vec<WireValue>,
    named_args: Vec<WireNamedArg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ordered_args: Option<Vec<IrCallArgument>>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireListItem {
    nodes: Vec<WireNode>,
    task: Option<IrTaskStatus>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireTableRow {
    cells: Vec<WireTableCell>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireTableCell {
    content: Vec<WireInline>,
    alignment: IrTableAlignment,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum WireComponent {
    Stacked(WireStackedComponent),
    Container(WireContainerComponent),
    Landscape(WireLandscapeComponent),
    Clip(WireClipComponent),
    Box(WireBoxComponent),
    Collapse(WireCollapseComponent),
    Todo(WireTodoComponent),
    SpeakerNote(WireSpeakerNoteComponent),
    Fragment(WireFragmentComponent),
    ExplicitError(IrExplicitErrorComponent),
    InvocationFailure(IrInvocationFailureComponent),
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireStackedComponent {
    layout: IrStackedLayout,
    // Keep the legacy concrete field on the wire so older readers can still
    // decode newly serialized documents. The additive flag carries the new
    // omission provenance and is ignored by legacy serde readers.
    main_axis_alignment: IrMainAxisAlignment,
    #[serde(default, skip_serializing_if = "is_false")]
    main_axis_alignment_inherited: bool,
    cross_axis_alignment: IrCrossAxisAlignment,
    row_gap: Option<IrSize>,
    column_gap: Option<IrSize>,
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireContainerComponent {
    #[serde(default)]
    width: Option<IrSize>,
    #[serde(default)]
    height: Option<IrSize>,
    full_width: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    full_column_span: bool,
    #[serde(default)]
    alignment: Option<IrContainerAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text_alignment: Option<IrDocumentAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<IrColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    foreground: Option<IrColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    border: Option<IrColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    border_widths: Option<Box<IrContainerBorderWidths>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    margin: Option<Box<IrContainerMargin>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    padding: Option<IrContainerPadding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    radius: Option<IrContainerRadius>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font_size: Option<IrTextSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font_weight: Option<IrTextWeight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font_style: Option<IrTextStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    font_variant: Option<IrTextVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text_decoration: Option<IrTextDecoration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text_case: Option<IrTextCase>,
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireLandscapeComponent {
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireClipComponent {
    shape: IrClipShape,
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireBoxComponent {
    #[serde(default, skip_serializing_if = "IrBoxType::is_callout")]
    box_type: IrBoxType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<Vec<WireInline>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    padding: Option<IrSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<IrColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    foreground: Option<IrColor>,
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireCollapseComponent {
    title: Vec<WireInline>,
    is_open: bool,
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireTodoComponent {
    title: String,
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireSpeakerNoteComponent {
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireFragmentComponent {
    #[serde(default, skip_serializing_if = "IrFragmentBehavior::is_show")]
    behavior: IrFragmentBehavior,
    children: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireCallable {
    parameters: Option<Vec<IrParameter>>,
    body: Vec<WireNode>,
    span: SourceSpan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture: Option<Box<WireCallableCapture>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireInlineBody {
    content: Vec<WireNode>,
    parameters: Option<Vec<IrParameter>>,
    body: Vec<WireNode>,
    span: SourceSpan,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireCallableCapture {
    variables: Vec<WireCapturedVariable>,
    functions: Vec<WireCapturedFunction>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireCapturedVariable {
    name: String,
    value: WireValue,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireCapturedFunction {
    name: String,
    callable: WireCallable,
}

fn wire_nodes(nodes: &[IrNode], sources: &SourceTable) -> Result<Vec<WireNode>, String> {
    nodes
        .iter()
        .map(|node| node_to_wire(node, sources))
        .collect()
}

fn wire_inlines(inlines: &[IrInline], sources: &SourceTable) -> Result<Vec<WireInline>, String> {
    inlines
        .iter()
        .map(|inline| inline_to_wire(inline, sources))
        .collect()
}

fn wire_values(values: &[IrValue], sources: &SourceTable) -> Result<Vec<WireValue>, String> {
    values
        .iter()
        .map(|value| value_to_wire(value, sources))
        .collect()
}

fn raw_body_to_wire(raw_body: &IrRawBody, sources: &SourceTable) -> Result<WireRawBody, String> {
    if raw_body.source.slice(raw_body.span).is_none() {
        return Err("IR raw-body span is outside its source buffer".to_string());
    }
    Ok(WireRawBody {
        source: None,
        source_ref: Some(raw_body_source_ref(raw_body, sources)?),
        span: raw_body.span.into(),
    })
}

fn node_to_wire(node: &IrNode, sources: &SourceTable) -> Result<WireNode, String> {
    Ok(match node {
        IrNode::Heading {
            kind,
            level,
            content,
            span,
        } => WireNode::Heading {
            kind: *kind,
            level: *level,
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrNode::Paragraph { content, span } => WireNode::Paragraph {
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrNode::Blockquote { content, span } => WireNode::Blockquote {
            content: wire_nodes(content, sources)?,
            span: *span,
        },
        IrNode::UnorderedList { items, span } => WireNode::UnorderedList {
            items: items
                .iter()
                .map(|item| list_item_to_wire(item, sources))
                .collect::<Result<_, _>>()?,
            span: *span,
        },
        IrNode::OrderedList { items, start, span } => WireNode::OrderedList {
            items: items
                .iter()
                .map(|item| list_item_to_wire(item, sources))
                .collect::<Result<_, _>>()?,
            start: *start,
            span: *span,
        },
        IrNode::Table { header, rows, span } => WireNode::Table {
            header: table_row_to_wire(header, sources)?,
            rows: rows
                .iter()
                .map(|row| table_row_to_wire(row, sources))
                .collect::<Result<_, _>>()?,
            span: *span,
        },
        IrNode::CodeBlock {
            language,
            info,
            source,
            line_numbers,
            callouts,
            span,
        } => WireNode::CodeBlock {
            language: language.clone(),
            info: info.clone(),
            source: source.clone(),
            line_numbers: *line_numbers,
            callouts: callouts.clone(),
            span: *span,
        },
        IrNode::RawHtml { source, span } => WireNode::RawHtml {
            source: source.clone(),
            span: *span,
        },
        IrNode::TargetSpecificContent { content } => WireNode::TargetSpecificContent {
            content: content.clone(),
        },
        IrNode::Component { component } => WireNode::Component {
            component: component_to_wire(component, sources)?,
        },
        IrNode::PageMarginContent {
            position,
            children,
            span,
        } => WireNode::PageMarginContent {
            position: *position,
            children: wire_nodes(children, sources)?,
            span: *span,
        },
        IrNode::FunctionCall {
            name,
            positional_args,
            named_args,
            ordered_args,
            lambda_parameters,
            body,
            raw_body,
            span,
        } => WireNode::FunctionCall {
            name: name.clone(),
            positional_args: wire_values(positional_args, sources)?,
            named_args: named_args
                .iter()
                .map(|argument| named_arg_to_wire(argument, sources))
                .collect::<Result<_, _>>()?,
            ordered_args: ordered_args.clone(),
            lambda_parameters: lambda_parameters.clone(),
            body: body
                .as_deref()
                .map(|body| wire_nodes(body, sources))
                .transpose()?,
            raw_body: raw_body
                .as_ref()
                .map(|raw_body| raw_body_to_wire(raw_body, sources))
                .transpose()?,
            span: *span,
        },
        IrNode::ChainedFunctionCall {
            head,
            chain,
            lambda_parameters,
            body,
            raw_body,
            span,
        } => WireNode::ChainedFunctionCall {
            head: call_segment_to_wire(head, sources)?,
            chain: chain
                .iter()
                .map(|segment| call_segment_to_wire(segment, sources))
                .collect::<Result<_, _>>()?,
            lambda_parameters: lambda_parameters.clone(),
            body: body
                .as_deref()
                .map(|body| wire_nodes(body, sources))
                .transpose()?,
            raw_body: raw_body
                .as_ref()
                .map(|raw_body| raw_body_to_wire(raw_body, sources))
                .transpose()?,
            span: *span,
        },
        IrNode::FunctionDeclaration {
            name,
            parameters,
            body,
            span,
        } => WireNode::FunctionDeclaration {
            name: value_to_wire(name, sources)?,
            parameters: parameters.clone(),
            body: wire_nodes(body, sources)?,
            span: *span,
        },
        IrNode::ThematicBreak { span } => WireNode::ThematicBreak { span: *span },
        IrNode::PageBreak { span } => WireNode::PageBreak { span: *span },
        IrNode::Math {
            source,
            display,
            span,
        } => WireNode::Math {
            source: source.clone(),
            display: *display,
            span: *span,
        },
    })
}

fn inline_to_wire(inline: &IrInline, sources: &SourceTable) -> Result<WireInline, String> {
    Ok(match inline {
        IrInline::Text { content, span } => WireInline::Text {
            content: content.clone(),
            span: *span,
        },
        IrInline::Whitespace {
            width,
            height,
            span,
        } => WireInline::Whitespace {
            width: width.clone(),
            height: height.clone(),
            span: *span,
        },
        IrInline::PageCounter { target, span } => WireInline::PageCounter {
            target: *target,
            span: *span,
        },
        IrInline::PageNumberFormat { format, span } => WireInline::PageNumberFormat {
            format: format.clone(),
            span: *span,
        },
        IrInline::PageNumberReset { start, span } => WireInline::PageNumberReset {
            start: *start,
            span: *span,
        },
        IrInline::LastHeading { depth, span } => WireInline::LastHeading {
            depth: *depth,
            span: *span,
        },
        IrInline::Emphasis { content, span } => WireInline::Emphasis {
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::Strong { content, span } => WireInline::Strong {
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::TextSize {
            size,
            content,
            span,
        } => WireInline::TextSize {
            size: *size,
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::TextCase {
            case,
            content,
            span,
        } => WireInline::TextCase {
            case: *case,
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::TextVariant {
            variant,
            content,
            span,
        } => WireInline::TextVariant {
            variant: *variant,
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::TextScript {
            script,
            content,
            span,
        } => WireInline::TextScript {
            script: *script,
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::TextColor {
            color,
            content,
            span,
        } => WireInline::TextColor {
            color: color.clone(),
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::Underline { content, span } => WireInline::Underline {
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::Overline { content, span } => WireInline::Overline {
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::Strikethrough { content, span } => WireInline::Strikethrough {
            content: wire_inlines(content, sources)?,
            span: *span,
        },
        IrInline::InlineCollapse {
            full,
            short,
            is_open,
            span,
        } => WireInline::InlineCollapse {
            full: wire_inlines(full, sources)?,
            short: wire_inlines(short, sources)?,
            is_open: *is_open,
            span: *span,
        },
        IrInline::DirectiveCall {
            name,
            positional_args,
            named_args,
            ordered_args,
            body,
            span,
        } => WireInline::DirectiveCall {
            name: name.clone(),
            positional_args: wire_values(positional_args, sources)?,
            named_args: named_args
                .iter()
                .map(|argument| named_arg_to_wire(argument, sources))
                .collect::<Result<_, _>>()?,
            ordered_args: ordered_args.clone(),
            body: body
                .as_deref()
                .map(|body| wire_inlines(body, sources))
                .transpose()?,
            span: *span,
        },
        IrInline::ChainedDirectiveCall {
            head,
            chain,
            body,
            span,
        } => WireInline::ChainedDirectiveCall {
            head: call_segment_to_wire(head, sources)?,
            chain: chain
                .iter()
                .map(|segment| call_segment_to_wire(segment, sources))
                .collect::<Result<_, _>>()?,
            body: body
                .as_deref()
                .map(|body| wire_inlines(body, sources))
                .transpose()?,
            span: *span,
        },
        IrInline::Link {
            content,
            destination,
            title,
            span,
        } => WireInline::Link {
            content: wire_inlines(content, sources)?,
            destination: destination.clone(),
            title: title.clone(),
            span: *span,
        },
        IrInline::Image {
            content,
            destination,
            title,
            span,
        } => WireInline::Image {
            content: wire_inlines(content, sources)?,
            destination: destination.clone(),
            title: title.clone(),
            span: *span,
        },
        IrInline::ExplicitError { component } => WireInline::ExplicitError {
            component: component.clone(),
        },
        IrInline::InvocationFailure { component } => WireInline::InvocationFailure {
            component: component.clone(),
        },
        IrInline::Code { content, span } => WireInline::Code {
            content: content.clone(),
            span: *span,
        },
        IrInline::Keybinding { parts, span } => WireInline::Keybinding {
            parts: parts.clone(),
            span: *span,
        },
        IrInline::SoftBreak { span } => WireInline::SoftBreak { span: *span },
        IrInline::HardBreak { span } => WireInline::HardBreak { span: *span },
        IrInline::RawHtml { content, span } => WireInline::RawHtml {
            content: content.clone(),
            span: *span,
        },
        IrInline::TargetSpecificContent { content } => WireInline::TargetSpecificContent {
            content: content.clone(),
        },
    })
}

fn value_to_wire(value: &IrValue, sources: &SourceTable) -> Result<WireValue, String> {
    Ok(match value {
        IrValue::String(value) => WireValue::String(value.clone()),
        IrValue::Number(value) => WireValue::Number(*value),
        IrValue::Boolean(value) => WireValue::Boolean(*value),
        IrValue::Identifier(value) => WireValue::Identifier(value.clone()),
        IrValue::Size(value) => WireValue::Size(value.clone()),
        IrValue::Color(value) => WireValue::Color(value.clone()),
        IrValue::Enum(value) => WireValue::Enum(*value),
        IrValue::Range(value) => WireValue::Range(value.clone()),
        IrValue::Collection(values) => WireValue::Collection(wire_values(values, sources)?),
        IrValue::Pair(pair) => WireValue::Pair(WirePair {
            first: Box::new(value_to_wire(&pair.first, sources)?),
            second: Box::new(value_to_wire(&pair.second, sources)?),
            span: pair.span,
        }),
        IrValue::Dictionary(dictionary) => WireValue::Dictionary(WireDictionary {
            entries: dictionary
                .entries
                .iter()
                .map(|pair| {
                    Ok(WirePair {
                        first: Box::new(value_to_wire(&pair.first, sources)?),
                        second: Box::new(value_to_wire(&pair.second, sources)?),
                        span: pair.span,
                    })
                })
                .collect::<Result<_, String>>()?,
            span: dictionary.span,
        }),
        IrValue::Content(nodes) => WireValue::Content(wire_nodes(nodes, sources)?),
        IrValue::Component(component) => {
            WireValue::Component(Box::new(component_to_wire(component, sources)?))
        }
        IrValue::Unit => WireValue::Unit,
        IrValue::None => WireValue::None,
        IrValue::Callable(callable) => WireValue::Callable(callable_to_wire(callable, sources)?),
        IrValue::InlineBody(body) => WireValue::InlineBody(WireInlineBody {
            content: wire_nodes(&body.content, sources)?,
            parameters: body.parameters.clone(),
            body: wire_nodes(&body.body, sources)?,
            span: body.span,
        }),
    })
}

fn named_arg_to_wire(argument: &IrNamedArg, sources: &SourceTable) -> Result<WireNamedArg, String> {
    Ok(WireNamedArg {
        name: argument.name.clone(),
        name_span: argument.name_span,
        value: value_to_wire(&argument.value, sources)?,
        span: argument.span,
    })
}

fn call_segment_to_wire(
    segment: &IrCallSegment,
    sources: &SourceTable,
) -> Result<WireCallSegment, String> {
    Ok(WireCallSegment {
        name: segment.name.clone(),
        name_span: segment.name_span,
        positional_args: wire_values(&segment.positional_args, sources)?,
        named_args: segment
            .named_args
            .iter()
            .map(|argument| named_arg_to_wire(argument, sources))
            .collect::<Result<_, _>>()?,
        ordered_args: segment.ordered_args.clone(),
        span: segment.span,
    })
}

fn list_item_to_wire(item: &IrListItem, sources: &SourceTable) -> Result<WireListItem, String> {
    Ok(WireListItem {
        nodes: wire_nodes(&item.nodes, sources)?,
        task: item.task,
        span: item.span,
    })
}

fn table_row_to_wire(row: &IrTableRow, sources: &SourceTable) -> Result<WireTableRow, String> {
    Ok(WireTableRow {
        cells: row
            .cells
            .iter()
            .map(|cell| {
                Ok(WireTableCell {
                    content: wire_inlines(&cell.content, sources)?,
                    alignment: cell.alignment,
                    span: cell.span,
                })
            })
            .collect::<Result<_, String>>()?,
        span: row.span,
    })
}

fn component_to_wire(
    component: &IrComponent,
    sources: &SourceTable,
) -> Result<WireComponent, String> {
    Ok(match component {
        IrComponent::Stacked(component) => {
            let inherited_main_axis = component.main_axis_alignment.is_none();
            let legacy_main_axis =
                component
                    .main_axis_alignment
                    .unwrap_or(match component.layout {
                        IrStackedLayout::Grid { .. } => IrMainAxisAlignment::Center,
                        IrStackedLayout::Row | IrStackedLayout::Column => {
                            IrMainAxisAlignment::Start
                        }
                    });
            WireComponent::Stacked(WireStackedComponent {
                layout: component.layout.clone(),
                main_axis_alignment: legacy_main_axis,
                main_axis_alignment_inherited: inherited_main_axis,
                cross_axis_alignment: component.cross_axis_alignment,
                row_gap: component.row_gap.clone(),
                column_gap: component.column_gap.clone(),
                children: wire_nodes(&component.children, sources)?,
                span: component.span,
            })
        }
        IrComponent::Container(component) => WireComponent::Container(WireContainerComponent {
            width: component.width.as_deref().cloned(),
            height: component.height.as_deref().cloned(),
            full_width: component.full_width,
            full_column_span: component.full_column_span,
            alignment: component.alignment,
            text_alignment: component.text_alignment,
            background: component.background.as_deref().cloned(),
            foreground: component.foreground.as_deref().cloned(),
            border: component.border.as_deref().cloned(),
            border_widths: component.border_widths.clone(),
            margin: component.margin.clone(),
            padding: component.padding.as_deref().cloned(),
            radius: component.radius.as_deref().cloned(),
            font_size: component.font_size,
            font_weight: component.font_weight,
            font_style: component.font_style,
            font_variant: component.font_variant,
            text_decoration: component.text_decoration,
            text_case: component.text_case,
            children: wire_nodes(&component.children, sources)?,
            span: component.span,
        }),
        IrComponent::Landscape(component) => WireComponent::Landscape(WireLandscapeComponent {
            children: wire_nodes(&component.children, sources)?,
            span: component.span,
        }),
        IrComponent::Clip(component) => WireComponent::Clip(WireClipComponent {
            shape: component.shape,
            children: wire_nodes(&component.children, sources)?,
            span: component.span,
        }),
        IrComponent::Box(component) => WireComponent::Box(WireBoxComponent {
            box_type: component.box_type,
            title: component
                .title
                .as_deref()
                .map(|title| wire_inlines(title, sources))
                .transpose()?,
            padding: component.padding.as_deref().cloned(),
            background: component.background.as_deref().cloned(),
            foreground: component.foreground.as_deref().cloned(),
            children: wire_nodes(&component.children, sources)?,
            span: component.span,
        }),
        IrComponent::Collapse(component) => WireComponent::Collapse(WireCollapseComponent {
            title: wire_inlines(&component.title, sources)?,
            is_open: component.is_open,
            children: wire_nodes(&component.children, sources)?,
            span: component.span,
        }),
        IrComponent::Todo(component) => WireComponent::Todo(WireTodoComponent {
            title: component.title.clone(),
            children: wire_nodes(&component.children, sources)?,
            span: component.span,
        }),
        IrComponent::SpeakerNote(component) => {
            WireComponent::SpeakerNote(WireSpeakerNoteComponent {
                children: wire_nodes(&component.children, sources)?,
                span: component.span,
            })
        }
        IrComponent::Fragment(component) => WireComponent::Fragment(WireFragmentComponent {
            behavior: component.behavior,
            children: wire_nodes(&component.children, sources)?,
            span: component.span,
        }),
        IrComponent::ExplicitError(component) => WireComponent::ExplicitError(component.clone()),
        IrComponent::InvocationFailure(component) => {
            WireComponent::InvocationFailure(component.clone())
        }
    })
}

fn callable_to_wire(callable: &IrCallable, sources: &SourceTable) -> Result<WireCallable, String> {
    Ok(WireCallable {
        parameters: callable.parameters.clone(),
        body: wire_nodes(&callable.body, sources)?,
        span: callable.span,
        capture: callable
            .capture
            .as_deref()
            .map(|capture| callable_capture_to_wire(capture, sources))
            .transpose()?
            .map(Box::new),
    })
}

fn callable_capture_to_wire(
    capture: &IrCallableCapture,
    sources: &SourceTable,
) -> Result<WireCallableCapture, String> {
    Ok(WireCallableCapture {
        variables: capture
            .variables
            .iter()
            .map(|variable| {
                Ok(WireCapturedVariable {
                    name: variable.name.clone(),
                    value: value_to_wire(&variable.value, sources)?,
                })
            })
            .collect::<Result<_, String>>()?,
        functions: capture
            .functions
            .iter()
            .map(|function| {
                Ok(WireCapturedFunction {
                    name: function.name.clone(),
                    callable: callable_to_wire(&function.callable, sources)?,
                })
            })
            .collect::<Result<_, String>>()?,
    })
}

fn raw_body_from_wire(
    raw_body: WireRawBody,
    sources: Option<&[SourceText]>,
) -> Result<IrRawBody, String> {
    source_from_wire(
        raw_body.source,
        raw_body.source_ref,
        sources,
        raw_body.span.into_byte_span(),
    )
}

fn nodes_from_wire(
    nodes: Vec<WireNode>,
    sources: Option<&[SourceText]>,
) -> Result<Vec<IrNode>, String> {
    nodes
        .into_iter()
        .map(|node| wire_node_to_ir(node, sources))
        .collect()
}

fn inlines_from_wire(
    inlines: Vec<WireInline>,
    sources: Option<&[SourceText]>,
) -> Result<Vec<IrInline>, String> {
    inlines
        .into_iter()
        .map(|inline| wire_inline_to_ir(inline, sources))
        .collect()
}

fn values_from_wire(
    values: Vec<WireValue>,
    sources: Option<&[SourceText]>,
) -> Result<Vec<IrValue>, String> {
    values
        .into_iter()
        .map(|value| wire_value_to_ir(value, sources))
        .collect()
}

fn wire_node_to_ir(node: WireNode, sources: Option<&[SourceText]>) -> Result<IrNode, String> {
    Ok(match node {
        WireNode::Heading {
            kind,
            level,
            content,
            span,
        } => IrNode::Heading {
            kind,
            level,
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireNode::Paragraph { content, span } => IrNode::Paragraph {
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireNode::Blockquote { content, span } => IrNode::Blockquote {
            content: nodes_from_wire(content, sources)?,
            span,
        },
        WireNode::UnorderedList { items, span } => IrNode::UnorderedList {
            items: items
                .into_iter()
                .map(|item| list_item_from_wire(item, sources))
                .collect::<Result<_, _>>()?,
            span,
        },
        WireNode::OrderedList { items, start, span } => IrNode::OrderedList {
            items: items
                .into_iter()
                .map(|item| list_item_from_wire(item, sources))
                .collect::<Result<_, _>>()?,
            start,
            span,
        },
        WireNode::Table { header, rows, span } => IrNode::Table {
            header: table_row_from_wire(header, sources)?,
            rows: rows
                .into_iter()
                .map(|row| table_row_from_wire(row, sources))
                .collect::<Result<_, _>>()?,
            span,
        },
        WireNode::CodeBlock {
            language,
            info,
            source,
            line_numbers,
            callouts,
            span,
        } => IrNode::CodeBlock {
            language,
            info,
            source,
            line_numbers,
            callouts,
            span,
        },
        WireNode::RawHtml { source, span } => IrNode::RawHtml { source, span },
        WireNode::TargetSpecificContent { content } => IrNode::TargetSpecificContent { content },
        WireNode::Component { component } => IrNode::Component {
            component: component_from_wire(component, sources)?,
        },
        WireNode::PageMarginContent {
            position,
            children,
            span,
        } => IrNode::PageMarginContent {
            position,
            children: nodes_from_wire(children, sources)?,
            span,
        },
        WireNode::FunctionCall {
            name,
            positional_args,
            named_args,
            ordered_args,
            lambda_parameters,
            body,
            raw_body,
            span,
        } => IrNode::FunctionCall {
            name,
            positional_args: values_from_wire(positional_args, sources)?,
            named_args: named_args
                .into_iter()
                .map(|argument| named_arg_from_wire(argument, sources))
                .collect::<Result<_, _>>()?,
            ordered_args,
            lambda_parameters,
            body: body
                .map(|body| nodes_from_wire(body, sources))
                .transpose()?,
            raw_body: raw_body
                .map(|raw_body| raw_body_from_wire(raw_body, sources))
                .transpose()?,
            span,
        },
        WireNode::ChainedFunctionCall {
            head,
            chain,
            lambda_parameters,
            body,
            raw_body,
            span,
        } => IrNode::ChainedFunctionCall {
            head: call_segment_from_wire(head, sources)?,
            chain: chain
                .into_iter()
                .map(|segment| call_segment_from_wire(segment, sources))
                .collect::<Result<_, _>>()?,
            lambda_parameters,
            body: body
                .map(|body| nodes_from_wire(body, sources))
                .transpose()?,
            raw_body: raw_body
                .map(|raw_body| raw_body_from_wire(raw_body, sources))
                .transpose()?,
            span,
        },
        WireNode::FunctionDeclaration {
            name,
            parameters,
            body,
            span,
        } => IrNode::FunctionDeclaration {
            name: wire_value_to_ir(name, sources)?,
            parameters,
            body: nodes_from_wire(body, sources)?,
            span,
        },
        WireNode::ThematicBreak { span } => IrNode::ThematicBreak { span },
        WireNode::PageBreak { span } => IrNode::PageBreak { span },
        WireNode::Math {
            source,
            display,
            span,
        } => IrNode::Math {
            source,
            display,
            span,
        },
    })
}

fn wire_inline_to_ir(
    inline: WireInline,
    sources: Option<&[SourceText]>,
) -> Result<IrInline, String> {
    Ok(match inline {
        WireInline::Text { content, span } => IrInline::Text { content, span },
        WireInline::Whitespace {
            width,
            height,
            span,
        } => IrInline::Whitespace {
            width,
            height,
            span,
        },
        WireInline::PageCounter { target, span } => IrInline::PageCounter { target, span },
        WireInline::PageNumberFormat { format, span } => {
            IrInline::PageNumberFormat { format, span }
        }
        WireInline::PageNumberReset { start, span } => IrInline::PageNumberReset { start, span },
        WireInline::LastHeading { depth, span } => IrInline::LastHeading { depth, span },
        WireInline::Emphasis { content, span } => IrInline::Emphasis {
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::Strong { content, span } => IrInline::Strong {
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::TextSize {
            size,
            content,
            span,
        } => IrInline::TextSize {
            size,
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::TextCase {
            case,
            content,
            span,
        } => IrInline::TextCase {
            case,
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::TextVariant {
            variant,
            content,
            span,
        } => IrInline::TextVariant {
            variant,
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::TextScript {
            script,
            content,
            span,
        } => IrInline::TextScript {
            script,
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::TextColor {
            color,
            content,
            span,
        } => IrInline::TextColor {
            color,
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::Underline { content, span } => IrInline::Underline {
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::Overline { content, span } => IrInline::Overline {
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::Strikethrough { content, span } => IrInline::Strikethrough {
            content: inlines_from_wire(content, sources)?,
            span,
        },
        WireInline::InlineCollapse {
            full,
            short,
            is_open,
            span,
        } => IrInline::InlineCollapse {
            full: inlines_from_wire(full, sources)?,
            short: inlines_from_wire(short, sources)?,
            is_open,
            span,
        },
        WireInline::DirectiveCall {
            name,
            positional_args,
            named_args,
            ordered_args,
            body,
            span,
        } => IrInline::DirectiveCall {
            name,
            positional_args: values_from_wire(positional_args, sources)?,
            named_args: named_args
                .into_iter()
                .map(|argument| named_arg_from_wire(argument, sources))
                .collect::<Result<_, _>>()?,
            ordered_args,
            body: body
                .map(|body| inlines_from_wire(body, sources))
                .transpose()?,
            span,
        },
        WireInline::ChainedDirectiveCall {
            head,
            chain,
            body,
            span,
        } => IrInline::ChainedDirectiveCall {
            head: call_segment_from_wire(head, sources)?,
            chain: chain
                .into_iter()
                .map(|segment| call_segment_from_wire(segment, sources))
                .collect::<Result<_, _>>()?,
            body: body
                .map(|body| inlines_from_wire(body, sources))
                .transpose()?,
            span,
        },
        WireInline::Link {
            content,
            destination,
            title,
            span,
        } => IrInline::Link {
            content: inlines_from_wire(content, sources)?,
            destination,
            title,
            span,
        },
        WireInline::Image {
            content,
            destination,
            title,
            span,
        } => IrInline::Image {
            content: inlines_from_wire(content, sources)?,
            destination,
            title,
            span,
        },
        WireInline::ExplicitError { component } => IrInline::ExplicitError { component },
        WireInline::InvocationFailure { component } => IrInline::InvocationFailure { component },
        WireInline::Code { content, span } => IrInline::Code { content, span },
        WireInline::Keybinding { parts, span } => IrInline::Keybinding { parts, span },
        WireInline::SoftBreak { span } => IrInline::SoftBreak { span },
        WireInline::HardBreak { span } => IrInline::HardBreak { span },
        WireInline::RawHtml { content, span } => IrInline::RawHtml { content, span },
        WireInline::TargetSpecificContent { content } => {
            IrInline::TargetSpecificContent { content }
        }
    })
}

fn wire_value_to_ir(value: WireValue, sources: Option<&[SourceText]>) -> Result<IrValue, String> {
    Ok(match value {
        WireValue::String(value) => IrValue::String(value),
        WireValue::Number(value) => IrValue::Number(value),
        WireValue::Boolean(value) => IrValue::Boolean(value),
        WireValue::Identifier(value) => IrValue::Identifier(value),
        WireValue::Size(value) => IrValue::Size(value),
        WireValue::Color(value) => IrValue::Color(value),
        WireValue::Enum(value) => IrValue::Enum(value),
        WireValue::Range(value) => IrValue::Range(value),
        WireValue::Collection(values) => IrValue::Collection(values_from_wire(values, sources)?),
        WireValue::Pair(pair) => IrValue::Pair(IrPair {
            first: Box::new(wire_value_to_ir(*pair.first, sources)?),
            second: Box::new(wire_value_to_ir(*pair.second, sources)?),
            span: pair.span,
        }),
        WireValue::Dictionary(dictionary) => IrValue::Dictionary(IrDictionary {
            entries: dictionary
                .entries
                .into_iter()
                .map(|pair| {
                    Ok(IrPair {
                        first: Box::new(wire_value_to_ir(*pair.first, sources)?),
                        second: Box::new(wire_value_to_ir(*pair.second, sources)?),
                        span: pair.span,
                    })
                })
                .collect::<Result<_, String>>()?,
            span: dictionary.span,
        }),
        WireValue::Content(nodes) => IrValue::Content(nodes_from_wire(nodes, sources)?),
        WireValue::Component(component) => {
            IrValue::Component(component_from_wire(*component, sources)?)
        }
        WireValue::Unit => IrValue::Unit,
        WireValue::None => IrValue::None,
        WireValue::Callable(callable) => IrValue::Callable(callable_from_wire(callable, sources)?),
        WireValue::InlineBody(body) => IrValue::InlineBody(IrInlineBody {
            content: nodes_from_wire(body.content, sources)?,
            parameters: body.parameters,
            body: nodes_from_wire(body.body, sources)?,
            span: body.span,
        }),
    })
}

fn named_arg_from_wire(
    argument: WireNamedArg,
    sources: Option<&[SourceText]>,
) -> Result<IrNamedArg, String> {
    Ok(IrNamedArg {
        name: argument.name,
        name_span: argument.name_span,
        value: wire_value_to_ir(argument.value, sources)?,
        span: argument.span,
    })
}

fn call_segment_from_wire(
    segment: WireCallSegment,
    sources: Option<&[SourceText]>,
) -> Result<IrCallSegment, String> {
    Ok(IrCallSegment {
        name: segment.name,
        name_span: segment.name_span,
        positional_args: values_from_wire(segment.positional_args, sources)?,
        named_args: segment
            .named_args
            .into_iter()
            .map(|argument| named_arg_from_wire(argument, sources))
            .collect::<Result<_, _>>()?,
        ordered_args: segment.ordered_args,
        span: segment.span,
    })
}

fn list_item_from_wire(
    item: WireListItem,
    sources: Option<&[SourceText]>,
) -> Result<IrListItem, String> {
    Ok(IrListItem {
        nodes: nodes_from_wire(item.nodes, sources)?,
        task: item.task,
        span: item.span,
    })
}

fn table_row_from_wire(
    row: WireTableRow,
    sources: Option<&[SourceText]>,
) -> Result<IrTableRow, String> {
    Ok(IrTableRow {
        cells: row
            .cells
            .into_iter()
            .map(|cell| {
                Ok(IrTableCell {
                    content: inlines_from_wire(cell.content, sources)?,
                    alignment: cell.alignment,
                    span: cell.span,
                })
            })
            .collect::<Result<_, String>>()?,
        span: row.span,
    })
}

fn component_from_wire(
    component: WireComponent,
    sources: Option<&[SourceText]>,
) -> Result<IrComponent, String> {
    Ok(match component {
        WireComponent::Stacked(component) => IrComponent::Stacked(IrStackedComponent {
            layout: component.layout,
            main_axis_alignment: (!component.main_axis_alignment_inherited)
                .then_some(component.main_axis_alignment),
            cross_axis_alignment: component.cross_axis_alignment,
            row_gap: component.row_gap,
            column_gap: component.column_gap,
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::Container(component) => IrComponent::Container(IrContainerComponent {
            width: component.width.map(Box::new),
            height: component.height.map(Box::new),
            full_width: component.full_width,
            full_column_span: component.full_column_span,
            alignment: component.alignment,
            text_alignment: component.text_alignment,
            background: component.background.map(Box::new),
            foreground: component.foreground.map(Box::new),
            border: component.border.map(Box::new),
            border_widths: component.border_widths,
            margin: component.margin,
            padding: component.padding.map(Box::new),
            radius: component.radius.map(Box::new),
            font_size: component.font_size,
            font_weight: component.font_weight,
            font_style: component.font_style,
            font_variant: component.font_variant,
            text_decoration: component.text_decoration,
            text_case: component.text_case,
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::Landscape(component) => IrComponent::Landscape(IrLandscapeComponent {
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::Clip(component) => IrComponent::Clip(IrClipComponent {
            shape: component.shape,
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::Box(component) => IrComponent::Box(IrBoxComponent {
            box_type: component.box_type,
            title: component
                .title
                .map(|title| inlines_from_wire(title, sources))
                .transpose()?,
            padding: component.padding.map(Box::new),
            background: component.background.map(Box::new),
            foreground: component.foreground.map(Box::new),
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::Collapse(component) => IrComponent::Collapse(IrCollapseComponent {
            title: inlines_from_wire(component.title, sources)?,
            is_open: component.is_open,
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::Todo(component) => IrComponent::Todo(IrTodoComponent {
            title: component.title,
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::SpeakerNote(component) => IrComponent::SpeakerNote(IrSpeakerNoteComponent {
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::Fragment(component) => IrComponent::Fragment(IrFragmentComponent {
            behavior: component.behavior,
            children: nodes_from_wire(component.children, sources)?,
            span: component.span,
        }),
        WireComponent::ExplicitError(component) => IrComponent::ExplicitError(component),
        WireComponent::InvocationFailure(component) => IrComponent::InvocationFailure(component),
    })
}

fn callable_from_wire(
    callable: WireCallable,
    sources: Option<&[SourceText]>,
) -> Result<IrCallable, String> {
    Ok(IrCallable {
        parameters: callable.parameters,
        body: nodes_from_wire(callable.body, sources)?,
        span: callable.span,
        capture: callable
            .capture
            .map(|capture| callable_capture_from_wire(*capture, sources))
            .transpose()?
            .map(Box::new),
    })
}

fn callable_capture_from_wire(
    capture: WireCallableCapture,
    sources: Option<&[SourceText]>,
) -> Result<IrCallableCapture, String> {
    Ok(IrCallableCapture {
        variables: capture
            .variables
            .into_iter()
            .map(|variable| {
                Ok(IrCapturedVariable {
                    name: variable.name,
                    value: wire_value_to_ir(variable.value, sources)?,
                })
            })
            .collect::<Result<_, String>>()?,
        functions: capture
            .functions
            .into_iter()
            .map(|function| {
                Ok(IrCapturedFunction {
                    name: function.name,
                    callable: callable_from_wire(function.callable, sources)?,
                })
            })
            .collect::<Result<_, String>>()?,
        resource_context: None,
    })
}

/// Backend-neutral keyboard combination parts. The backend owns visual glyphs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrKeybindingPart {
    PrimaryModifier,
    CtrlModifier,
    AltModifier,
    ShiftModifier,
    Key(String),
}

/// One Quarkdown code callout after evaluator validation and ordering.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct IrCodeCallout {
    /// One-based source line. The evaluator enforces positivity; values beyond
    /// the current source length remain valid because Quarkdown accepts them.
    pub line: u32,
    /// Backend-neutral visible description text.
    pub description: String,
}

/// Backend-neutral heading behavior retained after frontend normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum IrHeadingKind {
    /// A regular heading that participates in configured numbering and indexing.
    #[default]
    Standard,
    /// A heading excluded from numbering and document indexes while retaining
    /// its level and page-boundary behavior.
    Decorative,
}

impl IrHeadingKind {
    fn is_standard(&self) -> bool {
        matches!(self, Self::Standard)
    }
}

/// A backend-neutral block-level IR node.
///
/// Depending on the pipeline stage, a node may contain evaluated semantic
/// content or a structurally preserved unresolved invocation. IR does not
/// carry frontend directive syntax or parser-specific AST structure, but
/// `FunctionCall` and `ChainedFunctionCall` remain explicit compatibility forms
/// for unresolved structural calls.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum IrNode {
    /// A heading with structured inline content, progressively normalized by
    /// semantic evaluation.
    Heading {
        /// Closed heading behavior; omitted legacy wire values are standard.
        #[serde(default, skip_serializing_if = "IrHeadingKind::is_standard")]
        kind: IrHeadingKind,
        level: usize,
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// A paragraph containing zero or more structured inline fragments.
    Paragraph {
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// A block quotation containing recursively structured block content.
    Blockquote {
        content: Vec<IrNode>,
        span: SourceSpan,
    },
    /// Unordered list with one or more items.
    UnorderedList {
        items: Vec<IrListItem>,
        span: SourceSpan,
    },
    /// Ordered list with one or more items.
    OrderedList {
        items: Vec<IrListItem>,
        /// The starting ordinal of the list (typically 1).
        start: usize,
        span: SourceSpan,
    },
    /// A Markdown table with an explicit header and body rows.
    Table {
        header: IrTableRow,
        rows: Vec<IrTableRow>,
        span: SourceSpan,
    },
    /// A fenced code block with its optional full info string and first-token
    /// language tag.
    CodeBlock {
        language: Option<String>,
        info: Option<String>,
        source: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line_numbers: Option<bool>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        callouts: Vec<IrCodeCallout>,
        span: SourceSpan,
    },
    /// Parser-owned raw HTML retained only while a function body can claim it
    /// as an opaque String argument. Ordinary document raw HTML is rejected
    /// before it reaches normalized IR.
    RawHtml { source: String, span: SourceSpan },
    /// Target-specific content retained until backend selection.
    TargetSpecificContent { content: TargetSpecificContent },
    /// A completed, typed backend-neutral semantic component.
    Component { component: IrComponent },
    /// Invisible repeated page-margin initializer produced by `.pagemargin`
    /// and `.footer`. The node remains in source order because the pinned
    /// renderer activates an initializer from the physical page containing it
    /// and keeps it active on later pages until the same position is replaced.
    PageMarginContent {
        position: IrPageMarginPosition,
        children: Vec<IrNode>,
        span: SourceSpan,
    },
    /// A structurally preserved function/component call.
    ///
    /// Semantic evaluation normally consumes this form. It may remain in IR as
    /// an unresolved compatibility form, including when IR is inspected or
    /// manually constructed for defensive backend handling.
    FunctionCall {
        name: String,
        positional_args: Vec<IrValue>,
        named_args: Vec<IrNamedArg>,
        /// The source-ordered argument candidates retained until semantic
        /// binding. `None` is accepted for legacy/manually constructed IR;
        /// frontend-produced calls always populate this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ordered_args: Option<Vec<IrCallArgument>>,
        /// Source-backed explicit lambda parameters for contextual block
        /// calls such as `.let`. `None` represents a headerless implicit
        /// lambda when the callee selects that invocation semantics.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lambda_parameters: Option<Vec<IrParameter>>,
        body: Option<Vec<IrNode>>,
        /// The source-backed raw body supplied to target-driven conversion.
        /// The structured body remains authoritative for explicit Markdown
        /// body parameters and lazy semantic evaluation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_body: Option<IrRawBody>,
        span: SourceSpan,
    },
    /// A structurally preserved `::` call chain.
    ///
    /// The evaluator consumes this representation directly and produces an
    /// ordinary normalized IR node when every segment is executable. Keeping
    /// the structural form preserves source provenance and avoids synthetic
    /// source rewriting; the variant remains available for unresolved
    /// structural compatibility forms and defensive backend handling.
    ChainedFunctionCall {
        head: IrCallSegment,
        chain: Vec<IrCallSegment>,
        /// Source-backed explicit lambda parameters for the final chained
        /// call's contextual block body.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lambda_parameters: Option<Vec<IrParameter>>,
        body: Option<Vec<IrNode>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_body: Option<IrRawBody>,
        span: SourceSpan,
    },
    /// A source-order user-defined function declaration. The evaluator
    /// registers it in the current scope and produces no document output.
    FunctionDeclaration {
        name: IrValue,
        parameters: Vec<IrParameter>,
        body: Vec<IrNode>,
        span: SourceSpan,
    },
    /// A thematic break (horizontal rule).
    ThematicBreak { span: SourceSpan },
    /// Explicit semantic page boundary. Backends choose their page-break primitive.
    PageBreak { span: SourceSpan },
    /// Math expression (inline or display).
    Math {
        source: String,
        display: bool,
        span: SourceSpan,
    },
}

/// Backend-neutral page-counter target used by Quarkdown `.currentpage`
/// and `.totalpages`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrPageCounterTarget {
    Current,
    Total,
}

/// Non-default members of the closed relative font-size domain used by
/// Quarkdown `.text` and bounded Container styling.
///
/// Each variant is backend-neutral and maps to the public size ratios from
/// the tracked Quarkdown contract. `normal` is the identity and therefore
/// does not add a wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTextSize {
    Tiny,
    Small,
    Medium,
    Large,
    Larger,
    Huge,
}

/// Non-default member of the closed font-weight domain shared with Quarkdown
/// `.text` and represented by bounded Container styling.
///
/// `normal` is the identity and therefore does not add a wrapper or scoped
/// backend rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTextWeight {
    Bold,
}

/// Non-default member of the closed font-style domain shared with Quarkdown
/// `.text` and represented by bounded Container styling.
///
/// `normal` is the identity and therefore does not add a wrapper or scoped
/// backend rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTextStyle {
    Italic,
}

/// Non-default members of the closed text-decoration domain shared by
/// Quarkdown `.text` and component-local text-decoration consumers.
///
/// `none` is the identity and therefore does not add a wrapper. Combined
/// variants retain their authored semantic identity instead of leaking a
/// backend-specific list of decoration primitives into the IR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTextDecoration {
    Underline,
    Overline,
    UnderOverline,
    Strikethrough,
    All,
}

/// Non-default members of the closed text-case domain shared by Quarkdown
/// `.text` and component-local text-case consumers.
///
/// `none` is the identity and therefore does not add a wrapper. The typed
/// variants retain rich inline children so backends can apply the visual text
/// transform without flattening authored structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTextCase {
    Uppercase,
    Lowercase,
    Capitalize,
}

/// Non-default member of the closed font-variant domain used by Quarkdown
/// `.text` and component-local font-variant consumers.
///
/// `normal` is the identity and therefore does not add a wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTextVariant {
    SmallCaps,
}

/// The closed vertical-position domain used by Quarkdown `.text script`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTextScript {
    Subscript,
    Superscript,
}

/// An inline fragment within a block-level IR node.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum IrInline {
    /// Plain text content.
    Text { content: String, span: SourceSpan },
    /// Typed inline keyboard combination.
    Keybinding {
        parts: Vec<IrKeybindingPart>,
        span: SourceSpan,
    },
    /// Quarkdown `.whitespace` with an optional fixed inline extent.
    ///
    /// `None` for both dimensions is the non-breaking whitespace form. When
    /// either dimension is present, both dimensions are normalized by the
    /// evaluator and a missing axis is represented by a zero `IrSize`.
    Whitespace {
        width: Option<IrSize>,
        height: Option<IrSize>,
        span: SourceSpan,
    },
    /// Quarkdown page-counter placeholder. The backend decides whether the
    /// final document type has a pagination runtime capable of resolving it.
    PageCounter {
        target: IrPageCounterTarget,
        span: SourceSpan,
    },
    /// Invisible page-level formatter marker produced by `.formatpagenumber`.
    ///
    /// Backends with page introspection resolve all formatter markers on the
    /// containing physical page before rendering any page counter on that page.
    PageNumberFormat { format: String, span: SourceSpan },
    /// Invisible page-level reset marker produced by `.resetpagenumber`.
    ///
    /// The authored signed value is retained. Renderer policy decides whether
    /// it is an applicable reset; pinned v2.5.1 ignores non-positive values.
    PageNumberReset { start: i32, span: SourceSpan },
    /// Page-aware persistent heading lookup produced by `.lastheading`.
    ///
    /// The authored signed depth is retained without a call-time 1-6 range
    /// restriction. Backends own heading-history traversal and empty fallback.
    LastHeading { depth: i32, span: SourceSpan },
    /// Emphasized (italic) inline fragment.
    Emphasis {
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// Strong (bold) inline fragment.
    Strong {
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// Inline content scaled relative to the surrounding font size.
    TextSize {
        size: IrTextSize,
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// Inline content rendered with a non-default text-case transform.
    TextCase {
        case: IrTextCase,
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// Inline content rendered with a non-default font variant.
    TextVariant {
        variant: IrTextVariant,
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// Inline content positioned as subscript or superscript.
    TextScript {
        script: IrTextScript,
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// Inline content rendered with an explicit backend-neutral RGBA color.
    TextColor {
        color: IrColor,
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// An underlined inline fragment.
    Underline {
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// An overlined inline fragment.
    Overline {
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// A Markdown strikethrough inline fragment.
    Strikethrough {
        content: Vec<IrInline>,
        span: SourceSpan,
    },
    /// Quarkdown `.textcollapse` rich inline alternatives and initial state.
    ///
    /// Interactive expansion remains a renderer capability. Static backends
    /// can select the authored initial branch without discarding the other
    /// branch from the backend-neutral document model.
    InlineCollapse {
        full: Vec<IrInline>,
        short: Vec<IrInline>,
        is_open: bool,
        span: SourceSpan,
    },
    /// An inline function call (`.name {arg}` inside a text flow).
    DirectiveCall {
        name: String,
        positional_args: Vec<IrValue>,
        named_args: Vec<IrNamedArg>,
        /// Source-ordered candidates retained for the engine invocation
        /// binder. See [`IrNode::FunctionCall::ordered_args`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ordered_args: Option<Vec<IrCallArgument>>,
        body: Option<Vec<IrInline>>,
        span: SourceSpan,
    },
    /// An inline structurally preserved `::` call chain.
    ChainedDirectiveCall {
        head: IrCallSegment,
        chain: Vec<IrCallSegment>,
        body: Option<Vec<IrInline>>,
        span: SourceSpan,
    },
    /// A Markdown inline link (`[label](destination)`).
    ///
    /// The label is kept as inline markup; the destination is preserved
    /// as-is (no normalization or resolution).
    Link {
        content: Vec<IrInline>,
        destination: String,
        title: Option<String>,
        span: SourceSpan,
    },
    /// A Markdown image.
    ///
    /// `destination` remains a logical resource reference. It is never
    /// rewritten to a host path in the backend-neutral IR; a native backend
    /// resolves local references against its explicit source context.
    Image {
        content: Vec<IrInline>,
        destination: String,
        title: Option<String>,
        span: SourceSpan,
    },
    /// An independently evidenced inline explicit-error output owned by a
    /// bounded Markdown inline/container context.
    ExplicitError { component: IrExplicitErrorComponent },
    /// A failed invocation rendered by an inline output owner after rollback.
    InvocationFailure {
        component: IrInvocationFailureComponent,
    },
    /// An inline code span (`monospace`).
    ///
    /// The content is opaque literal text and is never evaluated or recursed
    /// into. The span covers the whole construct including the backtick
    /// delimiters.
    Code { content: String, span: SourceSpan },
    /// A source-backed soft line break.
    SoftBreak { span: SourceSpan },
    /// A source-backed hard line break.
    HardBreak { span: SourceSpan },
    /// Parser-owned raw HTML retained only inside an opaque function body.
    RawHtml { content: String, span: SourceSpan },
    /// Target-specific content retained until backend selection.
    TargetSpecificContent { content: TargetSpecificContent },
}

/// A list item in the backend-neutral IR.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrListItem {
    pub nodes: Vec<IrNode>,
    pub task: Option<IrTaskStatus>,
    pub span: SourceSpan,
}

/// One source-backed segment of a parser-preserved Quarkdown call chain.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrCallSegment {
    pub name: String,
    pub name_span: SourceSpan,
    pub positional_args: Vec<IrValue>,
    pub named_args: Vec<IrNamedArg>,
    /// Source-ordered candidates retained until semantic binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordered_args: Option<Vec<IrCallArgument>>,
    pub span: SourceSpan,
}

/// One source-backed invocation candidate in its original order.
///
/// This is a lightweight structural reference into the sibling positional or
/// named projection on the containing call. It deliberately does not own a
/// second `IrValue` tree: transient provenance such as `ValueOrigin` remains
/// evaluator-owned, and argument values remain owned by the projections.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum IrCallArgument {
    Positional {
        /// Index into the containing call's `positional_args` vector.
        index: usize,
        span: SourceSpan,
    },
    Named {
        /// Index into the containing call's `named_args` vector.
        index: usize,
        name_span: SourceSpan,
        span: SourceSpan,
    },
}

/// One source-backed named call argument.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrNamedArg {
    pub name: String,
    pub name_span: SourceSpan,
    pub value: IrValue,
    pub span: SourceSpan,
}

/// One source-backed explicit parameter in a user-defined function.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrParameter {
    pub name: String,
    pub name_span: SourceSpan,
    pub span: SourceSpan,
    pub optional: bool,
}

/// A source-backed integer range value.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrRange {
    /// Signed Kotlin-`Int`-compatible endpoint. `None` preserves an open end.
    pub start: Option<i32>,
    pub end: Option<i32>,
    pub span: SourceSpan,
}

/// A source-backed pair of recursive semantic values.
///
/// Pairs are first-class evaluator values. The span covers the source
/// expression that produced the pair; nested values retain their own
/// provenance wherever their representation carries one.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrPair {
    pub first: Box<IrValue>,
    pub second: Box<IrValue>,
    pub span: SourceSpan,
}

/// A source-backed ordered dictionary.
///
/// The evaluator owns duplicate-key handling and preserves the order of the
/// first insertion of every surviving key. Entries are pairs so dictionary
/// iteration can reuse the ordinary iterable and scoped-call machinery.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrDictionary {
    pub entries: Vec<IrPair>,
    pub span: SourceSpan,
}

/// A typed first-class callable value.
///
/// The frontend stores the callable body structurally. The evaluator fills
/// `capture` when the value is materialized, keeping lexical capture as an
/// immutable semantic snapshot rather than a pointer into mutable evaluator
/// state.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrCallable {
    pub parameters: Option<Vec<IrParameter>>,
    pub body: Vec<IrNode>,
    pub span: SourceSpan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<Box<IrCallableCapture>>,
}

/// A source-backed inline argument whose callable interpretation is selected
/// by the resolved callee. Native iteration consumes `parameters` and `body`;
/// ordinary positional parameters receive `content` instead.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrInlineBody {
    pub content: Vec<IrNode>,
    pub parameters: Option<Vec<IrParameter>>,
    pub body: Vec<IrNode>,
    pub span: SourceSpan,
}

/// Evaluator-runtime lexical resource identity retained by a callable.
///
/// This is deliberately not a resource provider or serialized capability token.
/// It exists only for an in-memory callable materialized while resource access is
/// active; IR serialization drops it so decoded or legacy captures fail closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrCallableResourceContext {
    pub current_source: SourceId,
    pub subdocument_root: Option<SourceId>,
    pub loadable_libraries: bool,
}

/// Immutable lexical bindings captured by a first-class callable.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrCallableCapture {
    pub variables: Vec<IrCapturedVariable>,
    pub functions: Vec<IrCapturedFunction>,
    /// Evaluator-only lexical resource state. This must never cross the IR wire boundary.
    #[serde(skip)]
    pub resource_context: Option<IrCallableResourceContext>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrCapturedVariable {
    pub name: String,
    pub value: IrValue,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrCapturedFunction {
    pub name: String,
    pub callable: IrCallable,
}

/// Semantic state for a GFM task-list item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTaskStatus {
    Active,
    Completed,
}

/// A table row with source provenance for the complete row.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrTableRow {
    pub cells: Vec<IrTableCell>,
    pub span: SourceSpan,
}

/// A table cell with structured inline content and source provenance.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IrTableCell {
    pub content: Vec<IrInline>,
    pub alignment: IrTableAlignment,
    pub span: SourceSpan,
}

/// Backend-neutral table alignment semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IrTableAlignment {
    Left,
    Center,
    Right,
    None,
}

/// A semantic value used in function call arguments and output materialization.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum IrValue {
    String(String),
    Number(f64),
    Boolean(bool),
    Identifier(String),
    Size(IrSize),
    Color(IrColor),
    Enum(IrEnumValue),
    /// A typed Quarkdown integer range. Open endpoints remain explicit until
    /// an iterable consumer chooses whether it can handle them.
    Range(IrRange),
    /// An ordered recursive collection of semantic values.
    Collection(Vec<IrValue>),
    /// A recursive pair value. Pairs are also valid iterable items.
    Pair(IrPair),
    /// An ordered recursive dictionary whose entries are key/value pairs.
    Dictionary(IrDictionary),
    Content(Vec<IrNode>),
    /// A completed backend-neutral semantic component. Components remain
    /// typed values until an output boundary can materialize them losslessly.
    Component(IrComponent),
    /// Quarkdown's observable Kotlin/JVM Unit result.
    ///
    /// Unit is a semantic value in value context. It is distinct from both
    /// explicit `None` and an evaluator `NoValue` outcome. Direct function
    /// call output may suppress Unit while captured/forwarded Unit remains
    /// observable through the evaluator.
    Unit,
    /// The Quarkdown language's explicit absence value.
    ///
    /// This is a semantic value, distinct from an evaluator `NoValue`
    /// outcome. It remains typed until an output boundary materializes it.
    None,
    /// A first-class typed callable. It is consumed by the evaluator and must
    /// never be lowered as a backend expression.
    Callable(IrCallable),
    /// A contextual inline argument. It is resolved to ordinary content or a
    /// callable by the evaluator after the callee binding is selected.
    InlineBody(IrInlineBody),
}

#[cfg(test)]
mod tests {
    use super::{
        IrCallSegment, IrCallable, IrCallableCapture, IrCallableResourceContext, IrCaptionPosition,
        IrCaptionPositionInfo, IrComponent, IrContainerAlignment, IrContainerComponent,
        IrContainerMargin, IrCrossAxisAlignment, IrDictionary, IrDocument, IrDocumentAlignment,
        IrDocumentAuthor, IrDocumentLocale, IrDocumentState, IrDocumentTheme, IrDocumentType,
        IrExplicitErrorComponent, IrFontLayer, IrFontState, IrInline, IrInvocationFailureComponent,
        IrLandscapeComponent, IrMainAxisAlignment, IrMetadata, IrNamedArg, IrNode,
        IrNumberingFormat, IrNumberingLayer, IrNumberingState, IrNumberingToken, IrPair,
        IrParagraphStyleInfo, IrParameter, IrRange, IrRawBody, IrSize, IrSizeUnit,
        IrStackedComponent, IrStackedLayout, IrTextDecoration, IrValue, NativeTarget, SourceTable,
        TargetSpecificContent,
    };
    use arkst_source::{ByteSpan, SourceId, SourceSpan, SourceText};
    use std::num::NonZeroU32;

    #[test]
    fn unit_uses_the_stable_externally_tagged_serde_variant() {
        let encoded = serde_json::to_value(IrValue::Unit).expect("IrValue serializes");
        assert_eq!(encoded, serde_json::json!("Unit"));
        assert_eq!(
            serde_json::from_value::<IrValue>(encoded).expect("IrValue deserializes"),
            IrValue::Unit
        );
    }

    #[test]
    fn document_wire_roundtrip_preserves_unit_as_distinct_from_none() {
        let span = SourceSpan::new(SourceId(71), 4, 12);
        let document = IrDocument {
            nodes: vec![IrNode::FunctionCall {
                name: "probe".to_string(),
                positional_args: vec![IrValue::Unit, IrValue::None],
                named_args: vec![IrNamedArg {
                    name: "value".to_string(),
                    name_span: span,
                    value: IrValue::Unit,
                    span,
                }],
                ordered_args: None,
                lambda_parameters: None,
                body: None,
                raw_body: None,
                span,
            }],
            metadata: IrMetadata::default(),
        };

        let encoded = serde_json::to_string(&document).expect("IrDocument serializes");
        assert!(encoded.contains("\"Unit\""));
        assert!(encoded.contains("\"None\""));

        let decoded =
            serde_json::from_str::<IrDocument>(&encoded).expect("IrDocument deserializes");
        assert_eq!(decoded, document);
    }

    #[test]
    fn chained_call_lambda_parameters_roundtrip_with_source_provenance() {
        let source_id = SourceId(72);
        let call_span = SourceSpan::new(source_id, 0, 40);
        let document = IrDocument {
            nodes: vec![IrNode::ChainedFunctionCall {
                head: IrCallSegment {
                    name: "values".to_string(),
                    name_span: SourceSpan::new(source_id, 0, 7),
                    positional_args: Vec::new(),
                    named_args: Vec::new(),
                    ordered_args: None,
                    span: SourceSpan::new(source_id, 0, 7),
                },
                chain: vec![IrCallSegment {
                    name: "join".to_string(),
                    name_span: SourceSpan::new(source_id, 9, 13),
                    positional_args: Vec::new(),
                    named_args: Vec::new(),
                    ordered_args: None,
                    span: SourceSpan::new(source_id, 9, 13),
                }],
                lambda_parameters: Some(vec![IrParameter {
                    name: "value".to_string(),
                    name_span: SourceSpan::new(source_id, 18, 23),
                    span: SourceSpan::new(source_id, 18, 24),
                    optional: false,
                }]),
                body: Some(vec![IrNode::Paragraph {
                    content: Vec::new(),
                    span: SourceSpan::new(source_id, 29, 40),
                }]),
                raw_body: None,
                span: call_span,
            }],
            metadata: IrMetadata::default(),
        };

        let encoded = serde_json::to_string(&document).expect("IrDocument serializes");
        let decoded: IrDocument = serde_json::from_str(&encoded).expect("IrDocument deserializes");
        assert_eq!(decoded, document);
    }

    #[test]
    fn none_uses_the_stable_externally_tagged_serde_variant() {
        let encoded = serde_json::to_value(IrValue::None).expect("IrValue serializes");
        assert_eq!(encoded, serde_json::json!("None"));
        assert_eq!(
            serde_json::from_value::<IrValue>(encoded).expect("IrValue deserializes"),
            IrValue::None
        );
    }

    #[test]
    fn callable_resource_context_is_runtime_only_and_fails_closed_after_wire_roundtrip() {
        let resource_context = IrCallableResourceContext {
            current_source: SourceId(91),
            subdocument_root: Some(SourceId(92)),
            loadable_libraries: true,
        };
        let callable = IrCallable {
            parameters: None,
            body: Vec::new(),
            span: SourceSpan::new(SourceId(93), 0, 0),
            capture: Some(Box::new(IrCallableCapture {
                variables: Vec::new(),
                functions: Vec::new(),
                resource_context: Some(resource_context),
            })),
        };
        let document = IrDocument {
            nodes: vec![IrNode::FunctionCall {
                name: "sink".to_string(),
                positional_args: vec![IrValue::Callable(callable)],
                named_args: Vec::new(),
                ordered_args: None,
                lambda_parameters: None,
                body: None,
                raw_body: None,
                span: SourceSpan::new(SourceId(93), 0, 0),
            }],
            metadata: IrMetadata::default(),
        };

        let encoded = serde_json::to_value(&document).expect("document serializes");
        assert!(
            !encoded.to_string().contains("resource_context"),
            "runtime resource identity must not become a wire capability marker"
        );

        let decoded = serde_json::from_value::<IrDocument>(encoded).expect("document deserializes");
        let IrNode::FunctionCall {
            positional_args, ..
        } = &decoded.nodes[0]
        else {
            panic!("expected function call")
        };
        let IrValue::Callable(callable) = &positional_args[0] else {
            panic!("expected callable argument")
        };
        assert_eq!(
            callable
                .capture
                .as_deref()
                .and_then(|capture| capture.resource_context),
            None,
            "decoded callables must fail closed rather than recover resource authority from wire data"
        );
    }

    #[test]
    fn document_serde_uses_one_source_table_for_many_raw_bodies() {
        let source = format!(".calls\n{}", "x".repeat(16 * 1024));
        let source_text = SourceText::new(source.clone());
        let nodes = (0..64)
            .map(|index| IrNode::FunctionCall {
                name: format!("call{index}"),
                positional_args: Vec::new(),
                named_args: Vec::new(),
                ordered_args: None,
                lambda_parameters: None,
                body: None,
                raw_body: Some(IrRawBody::new(
                    source_text.clone(),
                    ByteSpan::new(7 + index, 7 + index + 1),
                )),
                span: SourceSpan::new(SourceId(7), 0, source.len()),
            })
            .collect();
        let document = IrDocument {
            nodes,
            metadata: IrMetadata::default(),
        };

        let encoded = serde_json::to_value(&document).expect("document serializes");
        let sources = encoded
            .get("sources")
            .and_then(serde_json::Value::as_array)
            .expect("raw-body document has a source table");
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0], source);
        let first_body = &encoded["nodes"][0]["FunctionCall"]["raw_body"];
        assert!(first_body.get("source").is_none());
        assert_eq!(first_body["source_ref"], 0);
        assert_eq!(
            first_body["span"],
            serde_json::json!({"start": 7, "end": 8})
        );
        assert!(
            serde_json::to_vec(&encoded)
                .expect("encoded document is JSON")
                .len()
                < source.len() * 3
        );

        let decoded = serde_json::from_value::<IrDocument>(encoded).expect("document deserializes");
        assert_eq!(decoded, document);
        let mut shared_source = None;
        for node in &decoded.nodes {
            let IrNode::FunctionCall {
                raw_body: Some(raw_body),
                ..
            } = node
            else {
                panic!("expected decoded raw body")
            };
            assert_eq!(raw_body.source.slice(raw_body.span), Some("x"));
            let identity = (
                raw_body.source.as_str().as_ptr(),
                raw_body.source.as_str().len(),
            );
            if let Some(previous) = shared_source {
                assert_eq!(
                    identity, previous,
                    "decoded bodies must share one source buffer"
                );
            } else {
                shared_source = Some(identity);
            }
        }
    }

    #[test]
    fn source_table_deduplicates_shared_buffers_before_content_hashing() {
        let source = SourceText::new("shared document source".to_string());
        let mut table = SourceTable::default();
        for _ in 0..128 {
            assert_eq!(table.intern(&source), 0);
        }
        assert_eq!(table.sources.len(), 1);
        assert_eq!(table.content_hashes, 1);
    }

    #[test]
    fn standalone_raw_body_rejects_document_source_references() {
        let encoded = serde_json::json!({
            "source_ref": 0,
            "span": {"start": 0, "end": 1}
        });
        let error = serde_json::from_value::<IrRawBody>(encoded)
            .expect_err("a document source_ref needs its source table");
        assert!(error.to_string().contains("document-level sources table"));
    }

    #[test]
    fn standalone_ir_node_rejects_document_source_references() {
        let encoded = serde_json::json!({
            "FunctionCall": {
                "name": "call",
                "positional_args": [],
                "named_args": [],
                "body": null,
                "raw_body": {
                    "source_ref": 0,
                    "span": {"start": 0, "end": 1}
                },
                "span": {"source_id": 7, "start": 0, "end": 1}
            }
        });
        let error = serde_json::from_value::<IrNode>(encoded)
            .expect_err("a public standalone node cannot resolve a document source_ref");
        assert!(error.to_string().contains("document-level sources table"));
    }

    #[test]
    fn standalone_raw_body_preserves_a_real_marker_looking_source() {
        let source = "\0arkst-source-ref:17";
        let body = IrRawBody::new(SourceText::new(source), ByteSpan::new(0, source.len()));
        let encoded = serde_json::to_value(&body).expect("standalone body serializes");
        assert_eq!(encoded["source"], source);
        assert_eq!(serde_json::from_value::<IrRawBody>(encoded).unwrap(), body);
    }

    #[test]
    fn document_source_reference_without_a_table_is_rejected() {
        let source_text = SourceText::new("body");
        let document = IrDocument {
            nodes: vec![IrNode::FunctionCall {
                name: "call".to_string(),
                positional_args: Vec::new(),
                named_args: Vec::new(),
                ordered_args: None,
                lambda_parameters: None,
                body: None,
                raw_body: Some(IrRawBody::new(source_text, ByteSpan::new(0, 4))),
                span: SourceSpan::new(SourceId(1), 0, 4),
            }],
            metadata: IrMetadata::default(),
        };
        let mut encoded = serde_json::to_value(&document).expect("document serializes");
        encoded
            .as_object_mut()
            .expect("document is an object")
            .remove("sources");
        let error = serde_json::from_value::<IrDocument>(encoded)
            .expect_err("source_ref without sources must be rejected");
        assert!(error.to_string().contains("document-level sources table"));
    }

    #[test]
    fn source_table_roundtrip_does_not_confuse_a_real_marker_looking_source() {
        let source = "\0arkst-source-ref:17";
        let document = IrDocument {
            nodes: vec![IrNode::FunctionCall {
                name: "call".to_string(),
                positional_args: Vec::new(),
                named_args: Vec::new(),
                ordered_args: None,
                lambda_parameters: None,
                body: None,
                raw_body: Some(IrRawBody::new(
                    SourceText::new(source),
                    ByteSpan::new(0, source.len()),
                )),
                span: SourceSpan::new(SourceId(1), 0, source.len()),
            }],
            metadata: IrMetadata::default(),
        };
        let encoded = serde_json::to_value(&document).expect("document serializes");
        assert_eq!(encoded["sources"][0], source);
        let decoded = serde_json::from_value::<IrDocument>(encoded).expect("document deserializes");
        assert_eq!(decoded, document);
    }

    #[test]
    fn legacy_raw_body_source_format_still_roundtrips() {
        let metadata = serde_json::to_value(IrMetadata::default()).expect("metadata serializes");
        let encoded = serde_json::json!({
            "nodes": [{
                "FunctionCall": {
                    "name": "call",
                    "positional_args": [],
                    "named_args": [],
                    "body": null,
                    "raw_body": {
                        "source": "legacy body",
                        "span": {"source_id": 1, "start": 0, "end": 11}
                    },
                    "span": {"source_id": 1, "start": 0, "end": 11}
                }
            }],
            "metadata": metadata
        });
        let decoded = serde_json::from_value::<IrDocument>(encoded).expect("legacy IR decodes");
        let encoded_again = serde_json::to_value(&decoded).expect("legacy IR reserializes");
        let decoded_again =
            serde_json::from_value::<IrDocument>(encoded_again).expect("IR roundtrips");
        assert_eq!(decoded_again, decoded);
    }

    #[test]
    fn source_table_rejects_an_out_of_range_reference() {
        let metadata = serde_json::to_value(IrMetadata::default()).expect("metadata serializes");
        let encoded = serde_json::json!({
            "nodes": [{
                "FunctionCall": {
                    "name": "call",
                    "positional_args": [],
                    "named_args": [],
                    "body": null,
                    "raw_body": {
                        "source_ref": 1,
                        "span": {"source_id": 1, "start": 0, "end": 1}
                    },
                    "span": {"source_id": 1, "start": 0, "end": 1}
                }
            }],
            "metadata": metadata,
            "sources": ["x"]
        });
        let error = serde_json::from_value::<IrDocument>(encoded)
            .expect_err("out-of-range source_ref must be rejected");
        assert!(error.to_string().contains("out of range"));
    }

    #[test]
    fn range_and_nested_collection_roundtrip_serde() {
        let value = IrValue::Collection(vec![
            IrValue::Range(IrRange {
                start: Some(2),
                end: Some(4),
                span: SourceSpan::new(SourceId(1), 3, 7),
            }),
            IrValue::Collection(vec![IrValue::Boolean(true), IrValue::None]),
        ]);
        let encoded = serde_json::to_value(&value).expect("IrValue serializes");
        assert_eq!(
            serde_json::from_value::<IrValue>(encoded).expect("IrValue deserializes"),
            value
        );
    }

    #[test]
    fn pair_and_dictionary_roundtrip_serde_preserves_recursive_values() {
        let span = SourceSpan::new(SourceId(1), 3, 8);
        let value = IrValue::Dictionary(IrDictionary {
            entries: vec![IrPair {
                first: Box::new(IrValue::String("a".to_string())),
                second: Box::new(IrValue::Pair(IrPair {
                    first: Box::new(IrValue::Number(1.0)),
                    second: Box::new(IrValue::Collection(vec![IrValue::Boolean(true)])),
                    span,
                })),
                span,
            }],
            span,
        });
        let encoded = serde_json::to_value(&value).expect("structured values serialize");
        assert_eq!(
            serde_json::from_value::<IrValue>(encoded).expect("structured values deserialize"),
            value
        );
    }

    fn stacked_value(layout: IrStackedLayout) -> IrValue {
        let child_span = SourceSpan::new(SourceId(7), 12, 19);
        let (main_axis_alignment, row_gap, column_gap) = match &layout {
            IrStackedLayout::Row => (
                Some(IrMainAxisAlignment::Start),
                None,
                Some(IrSize {
                    value: 10.0,
                    unit: IrSizeUnit::Px,
                }),
            ),
            IrStackedLayout::Column => (
                Some(IrMainAxisAlignment::Start),
                Some(IrSize {
                    value: 10.0,
                    unit: IrSizeUnit::Px,
                }),
                None,
            ),
            IrStackedLayout::Grid { .. } => (
                Some(IrMainAxisAlignment::Center),
                Some(IrSize {
                    value: 8.0,
                    unit: IrSizeUnit::Px,
                }),
                Some(IrSize {
                    value: 12.0,
                    unit: IrSizeUnit::Px,
                }),
            ),
        };
        IrValue::Component(IrComponent::Stacked(IrStackedComponent {
            layout,
            main_axis_alignment,
            cross_axis_alignment: IrCrossAxisAlignment::Center,
            row_gap,
            column_gap,
            children: vec![IrNode::Paragraph {
                content: vec![IrInline::Text {
                    content: "child".to_string(),
                    span: child_span,
                }],
                span: child_span,
            }],
            span: SourceSpan::new(SourceId(7), 0, 24),
        }))
    }

    fn container_value() -> IrValue {
        let child_span = SourceSpan::new(SourceId(8), 14, 19);
        IrValue::Component(IrComponent::Container(IrContainerComponent {
            width: None,
            height: None,
            full_width: true,
            full_column_span: false,
            alignment: Some(IrContainerAlignment::Center),
            text_alignment: None,
            background: None,
            foreground: None,
            border: None,
            border_widths: None,
            margin: None,
            padding: None,
            radius: None,
            font_size: None,
            font_weight: None,
            font_style: None,
            font_variant: None,
            text_decoration: None,
            text_case: None,
            children: vec![IrNode::Paragraph {
                content: vec![IrInline::Text {
                    content: "child".to_string(),
                    span: child_span,
                }],
                span: child_span,
            }],
            span: SourceSpan::new(SourceId(8), 0, 28),
        }))
    }

    fn landscape_value() -> IrValue {
        let child_span = SourceSpan::new(SourceId(10), 12, 17);
        IrValue::Component(IrComponent::Landscape(IrLandscapeComponent {
            children: vec![IrNode::Paragraph {
                content: vec![IrInline::Text {
                    content: "child".to_string(),
                    span: child_span,
                }],
                span: child_span,
            }],
            span: SourceSpan::new(SourceId(10), 0, 20),
        }))
    }

    #[test]
    fn stacked_components_roundtrip_deterministically_for_row_column_and_grid() {
        let values = [
            stacked_value(IrStackedLayout::Row),
            stacked_value(IrStackedLayout::Column),
            stacked_value(IrStackedLayout::Grid {
                columns: NonZeroU32::new(3).expect("test grid columns are non-zero"),
            }),
        ];

        for value in values {
            let first = serde_json::to_string(&value).expect("component serializes");
            let second = serde_json::to_string(&value).expect("component serializes");
            assert_eq!(first, second);
            assert!(!first.contains("typst"));
            assert!(!first.contains("stack("));
            assert!(!first.contains("grid("));
            assert!(!first.contains("#stack"));
            assert!(!first.contains("#grid"));
            assert!(!first.contains("gutter"));
            assert!(!first.contains("align("));
            assert!(!first.contains("dir:"));
            assert!(!first.contains("ltr"));
            assert!(!first.contains("ttb"));
            assert_eq!(
                serde_json::from_str::<IrValue>(&first).expect("component deserializes"),
                value
            );
        }
    }

    #[test]
    fn stacked_main_axis_serde_preserves_legacy_explicit_and_inherited_omission() {
        let span = SourceSpan::new(SourceId(11), 0, 8);
        let inherited = IrStackedComponent {
            layout: IrStackedLayout::Row,
            main_axis_alignment: None,
            cross_axis_alignment: IrCrossAxisAlignment::Center,
            row_gap: None,
            column_gap: None,
            children: Vec::new(),
            span,
        };
        let inherited_json = serde_json::to_value(&inherited).expect("inherited stack serializes");
        assert!(inherited_json.get("main_axis_alignment").is_none());
        assert_eq!(
            serde_json::from_value::<IrStackedComponent>(inherited_json)
                .expect("inherited stack round trips")
                .main_axis_alignment,
            None
        );

        let explicit = IrStackedComponent {
            main_axis_alignment: Some(IrMainAxisAlignment::Start),
            ..inherited
        };
        let legacy_shape = serde_json::to_value(&explicit).expect("explicit stack serializes");
        assert_eq!(
            legacy_shape.get("main_axis_alignment"),
            Some(&serde_json::json!("Start"))
        );
        assert_eq!(
            serde_json::from_value::<IrStackedComponent>(legacy_shape)
                .expect("old explicit wire shape remains readable")
                .main_axis_alignment,
            Some(IrMainAxisAlignment::Start)
        );
    }

    #[test]
    fn document_wire_keeps_legacy_stack_alignment_field_with_additive_inheritance_flag() {
        #[derive(serde::Deserialize)]
        struct LegacyStackShape {
            main_axis_alignment: IrMainAxisAlignment,
        }

        let span = SourceSpan::new(SourceId(12), 0, 8);
        let document = IrDocument {
            nodes: vec![IrNode::Component {
                component: IrComponent::Stacked(IrStackedComponent {
                    layout: IrStackedLayout::Row,
                    main_axis_alignment: None,
                    cross_axis_alignment: IrCrossAxisAlignment::Center,
                    row_gap: None,
                    column_gap: None,
                    children: Vec::new(),
                    span,
                }),
            }],
            metadata: IrMetadata::default(),
        };

        let encoded = serde_json::to_value(&document).expect("document wire serializes");
        let stacked = &encoded["nodes"][0]["Component"]["component"]["Stacked"];
        assert_eq!(
            stacked.get("main_axis_alignment"),
            Some(&serde_json::json!("Start"))
        );
        assert_eq!(
            stacked.get("main_axis_alignment_inherited"),
            Some(&serde_json::json!(true))
        );
        let legacy: LegacyStackShape = serde_json::from_value(stacked.clone())
            .expect("legacy-shaped reader ignores additive inheritance flag");
        assert_eq!(legacy.main_axis_alignment, IrMainAxisAlignment::Start);
        assert_eq!(
            serde_json::from_value::<IrDocument>(encoded).expect("new document wire round trips"),
            document
        );

        let explicit = IrDocument {
            nodes: vec![IrNode::Component {
                component: IrComponent::Stacked(IrStackedComponent {
                    layout: IrStackedLayout::Row,
                    main_axis_alignment: Some(IrMainAxisAlignment::Start),
                    cross_axis_alignment: IrCrossAxisAlignment::Center,
                    row_gap: None,
                    column_gap: None,
                    children: Vec::new(),
                    span,
                }),
            }],
            metadata: IrMetadata::default(),
        };
        let explicit_json = serde_json::to_value(&explicit).expect("explicit document serializes");
        let explicit_stack = &explicit_json["nodes"][0]["Component"]["component"]["Stacked"];
        assert!(explicit_stack
            .get("main_axis_alignment_inherited")
            .is_none());
        assert_eq!(
            serde_json::from_value::<IrDocument>(explicit_json)
                .expect("legacy explicit document remains readable"),
            explicit
        );
    }

    #[test]
    fn grid_layout_rejects_zero_columns_during_deserialization() {
        let result = serde_json::from_value::<IrStackedLayout>(serde_json::json!({
            "Grid": { "columns": 0 }
        }));
        assert!(result.is_err(), "zero grid columns must be rejected");
    }

    #[test]
    fn component_roundtrip_preserves_component_and_child_provenance() {
        let value = stacked_value(IrStackedLayout::Row);
        let encoded = serde_json::to_value(&value).expect("component serializes");
        let decoded = serde_json::from_value::<IrValue>(encoded).expect("component deserializes");
        assert_eq!(decoded, value);

        let IrValue::Component(IrComponent::Stacked(component)) = decoded else {
            panic!("expected a stacked component");
        };
        assert_eq!(component.span, SourceSpan::new(SourceId(7), 0, 24));
        assert_eq!(
            component.children[0],
            IrNode::Paragraph {
                content: vec![IrInline::Text {
                    content: "child".to_string(),
                    span: SourceSpan::new(SourceId(7), 12, 19),
                }],
                span: SourceSpan::new(SourceId(7), 12, 19),
            }
        );
    }

    #[test]
    fn explicit_error_component_serde_roundtrip_preserves_message_source_echo_and_span() {
        let value = IrValue::Component(IrComponent::ExplicitError(IrExplicitErrorComponent {
            message: "boom".to_string(),
            source_echo: Some(".error    {boom}".to_string()),
            span: SourceSpan::new(SourceId(197), 4, 17),
        }));

        let encoded = serde_json::to_string(&value).expect("explicit error serializes");
        assert!(!encoded.contains("typst"));
        let decoded =
            serde_json::from_str::<IrValue>(&encoded).expect("explicit error deserializes");

        assert_eq!(decoded, value);
    }

    #[test]
    fn invocation_failure_component_serde_roundtrip_preserves_message_source_echo_and_span() {
        let value = IrValue::Component(IrComponent::InvocationFailure(
            IrInvocationFailureComponent {
                message: "Function 'sum' requires numeric arguments".to_string(),
                source_echo: ".sum {1}\n    invalid".to_string(),
                span: SourceSpan::new(SourceId(752), 4, 24),
            },
        ));

        let encoded = serde_json::to_string(&value).expect("invocation failure serializes");
        assert!(!encoded.contains("typst"));
        let decoded =
            serde_json::from_str::<IrValue>(&encoded).expect("invocation failure deserializes");

        assert_eq!(decoded, value);
    }

    #[test]
    fn container_component_serde_roundtrip() {
        let value = container_value();
        let first = serde_json::to_string(&value).expect("container serializes");
        let second = serde_json::to_string(&value).expect("container serializes");
        assert_eq!(first, second);
        assert!(!first.contains("typst"));
        assert!(!first.contains("#block"));
        assert!(!first.contains("#align"));
        assert!(!first.contains("width: 100%"));
        assert!(!first.contains("center("));
        assert_eq!(
            serde_json::from_str::<IrValue>(&first).expect("container deserializes"),
            value
        );
    }

    #[test]
    fn container_text_decoration_wire_is_typed_and_legacy_defaults_to_identity() {
        let mut value = container_value();
        let IrValue::Component(IrComponent::Container(component)) = &mut value else {
            unreachable!("container_value must produce a Container")
        };
        component.text_decoration = Some(IrTextDecoration::All);

        let mut encoded = serde_json::to_value(&value).expect("container serializes");
        let container = encoded
            .get_mut("Component")
            .and_then(|component| component.get_mut("Container"))
            .and_then(serde_json::Value::as_object_mut)
            .expect("externally tagged container object");
        assert_eq!(
            container.get("text_decoration"),
            Some(&serde_json::Value::String("All".to_string()))
        );

        container.remove("text_decoration");
        let decoded = serde_json::from_value::<IrValue>(encoded)
            .expect("legacy Container without text_decoration deserializes");
        let IrValue::Component(IrComponent::Container(component)) = decoded else {
            panic!("expected Container")
        };
        assert_eq!(component.text_decoration, None);
    }

    #[test]
    fn container_text_alignment_wire_is_typed_and_legacy_defaults_to_inheritance() {
        let mut value = container_value();
        let IrValue::Component(IrComponent::Container(component)) = &mut value else {
            unreachable!("container_value must produce a Container")
        };
        component.text_alignment = Some(IrDocumentAlignment::Justify);

        let mut encoded = serde_json::to_value(&value).expect("container serializes");
        let container = encoded
            .get_mut("Component")
            .and_then(|component| component.get_mut("Container"))
            .and_then(serde_json::Value::as_object_mut)
            .expect("externally tagged container object");
        assert_eq!(
            container.get("text_alignment"),
            Some(&serde_json::Value::String("Justify".to_string()))
        );

        container.remove("text_alignment");
        let decoded = serde_json::from_value::<IrValue>(encoded)
            .expect("legacy Container without text_alignment deserializes");
        let IrValue::Component(IrComponent::Container(component)) = decoded else {
            panic!("expected Container")
        };
        assert_eq!(component.text_alignment, None);
    }

    #[test]
    fn container_margin_wire_is_typed_and_legacy_defaults_to_absent() {
        let mut value = container_value();
        let IrValue::Component(IrComponent::Container(component)) = &mut value else {
            unreachable!("container_value must produce a Container")
        };
        component.margin = Some(Box::new(IrContainerMargin {
            top: IrSize {
                value: 1.0,
                unit: IrSizeUnit::Cm,
            },
            right: IrSize {
                value: 2.0,
                unit: IrSizeUnit::Mm,
            },
            bottom: IrSize {
                value: 3.0,
                unit: IrSizeUnit::Pt,
            },
            left: IrSize {
                value: 8.0,
                unit: IrSizeUnit::Px,
            },
        }));

        let mut encoded = serde_json::to_value(&value).expect("container serializes");
        let container = encoded
            .get_mut("Component")
            .and_then(|component| component.get_mut("Container"))
            .and_then(serde_json::Value::as_object_mut)
            .expect("externally tagged container object");
        assert!(container.get("margin").is_some());

        container.remove("margin");
        let decoded = serde_json::from_value::<IrValue>(encoded)
            .expect("legacy Container without margin deserializes");
        let IrValue::Component(IrComponent::Container(component)) = decoded else {
            panic!("expected Container")
        };
        assert_eq!(component.margin, None);
    }

    #[test]
    fn plain_and_sized_container_serde_roundtrip_deterministically() {
        let span = SourceSpan::new(SourceId(9), 0, 12);
        let values = [
            IrValue::Component(IrComponent::Container(IrContainerComponent {
                width: None,
                height: None,
                full_width: false,
                full_column_span: false,
                alignment: None,
                text_alignment: None,
                background: None,
                foreground: None,
                border: None,
                border_widths: None,
                margin: None,
                padding: None,
                radius: None,
                font_size: None,
                font_weight: None,
                font_style: None,
                font_variant: None,
                text_decoration: None,
                text_case: None,
                children: Vec::new(),
                span,
            })),
            IrValue::Component(IrComponent::Container(IrContainerComponent {
                width: Some(Box::new(IrSize {
                    value: 4.0,
                    unit: IrSizeUnit::Cm,
                })),
                height: Some(Box::new(IrSize {
                    value: 2.0,
                    unit: IrSizeUnit::Cm,
                })),
                full_width: true,
                full_column_span: true,
                alignment: None,
                text_alignment: None,
                background: None,
                foreground: None,
                border: None,
                border_widths: None,
                margin: None,
                padding: None,
                radius: None,
                font_size: None,
                font_weight: None,
                font_style: None,
                font_variant: None,
                text_decoration: None,
                text_case: None,
                children: Vec::new(),
                span,
            })),
        ];

        for value in values {
            let first = serde_json::to_string(&value).expect("container serializes");
            let second = serde_json::to_string(&value).expect("container serializes");
            assert_eq!(first, second);
            assert_eq!(serde_json::from_str::<IrValue>(&first).unwrap(), value);
        }
    }

    #[test]
    fn container_full_column_span_wire_is_additive_and_legacy_defaults_false() {
        let span = SourceSpan::new(SourceId(9), 0, 12);
        let value = IrValue::Component(IrComponent::Container(IrContainerComponent {
            width: None,
            height: None,
            full_width: false,
            full_column_span: true,
            alignment: None,
            text_alignment: None,
            background: None,
            foreground: None,
            border: None,
            border_widths: None,
            margin: None,
            padding: None,
            radius: None,
            font_size: None,
            font_weight: None,
            font_style: None,
            font_variant: None,
            text_decoration: None,
            text_case: None,
            children: Vec::new(),
            span,
        }));
        let mut encoded = serde_json::to_value(&value).expect("container serializes");
        let container = encoded
            .get_mut("Component")
            .and_then(|component| component.get_mut("Container"))
            .and_then(serde_json::Value::as_object_mut)
            .expect("externally tagged container object");
        assert_eq!(
            container.get("full_column_span"),
            Some(&serde_json::Value::Bool(true))
        );
        container.remove("full_column_span");

        let decoded = serde_json::from_value::<IrValue>(encoded)
            .expect("legacy container without full_column_span deserializes");
        let IrValue::Component(IrComponent::Container(component)) = decoded else {
            panic!("expected container component");
        };
        assert!(!component.full_column_span);
    }

    #[test]
    fn pre_sizing_container_serde_defaults_new_fields_and_preserves_alignment() {
        let value = container_value();
        let mut old = serde_json::to_value(&value).expect("container serializes");
        let container = old
            .get_mut("Component")
            .and_then(|component| component.get_mut("Container"))
            .and_then(serde_json::Value::as_object_mut)
            .expect("externally tagged container object");
        container.remove("width");
        container.remove("height");
        container.remove("background");
        container.remove("foreground");
        container.remove("border");

        let decoded = serde_json::from_value::<IrValue>(old).expect("old container deserializes");
        assert_eq!(decoded, value);
        let IrValue::Component(IrComponent::Container(component)) = decoded else {
            panic!("expected container component");
        };
        assert_eq!(component.width, None);
        assert_eq!(component.height, None);
        assert!(!component.full_column_span);
        assert_eq!(component.alignment, Some(IrContainerAlignment::Center));
        assert!(component.background.is_none());
        assert!(component.foreground.is_none());
        assert!(component.border.is_none());
    }

    #[test]
    fn container_component_preserves_child_and_call_spans() {
        let IrValue::Component(IrComponent::Container(component)) = container_value() else {
            panic!("expected a container component");
        };
        assert_eq!(component.span, SourceSpan::new(SourceId(8), 0, 28));
        assert_eq!(
            component.children[0],
            IrNode::Paragraph {
                content: vec![IrInline::Text {
                    content: "child".to_string(),
                    span: SourceSpan::new(SourceId(8), 14, 19),
                }],
                span: SourceSpan::new(SourceId(8), 14, 19),
            }
        );
    }

    #[test]
    fn landscape_component_serde_roundtrips_deterministically() {
        let value = landscape_value();
        let first = serde_json::to_string(&value).expect("landscape serializes");
        let second = serde_json::to_string(&value).expect("landscape serializes");
        assert_eq!(first, second);
        assert!(!first.contains("typst"));
        assert!(!first.contains("rotate"));
        assert_eq!(serde_json::from_str::<IrValue>(&first).unwrap(), value);
    }

    #[test]
    fn landscape_component_preserves_child_and_call_spans() {
        let IrValue::Component(IrComponent::Landscape(component)) = landscape_value() else {
            panic!("expected landscape component");
        };
        assert_eq!(component.span, SourceSpan::new(SourceId(10), 0, 20));
        assert_eq!(
            component.children[0],
            IrNode::Paragraph {
                content: vec![IrInline::Text {
                    content: "child".to_string(),
                    span: SourceSpan::new(SourceId(10), 12, 17),
                }],
                span: SourceSpan::new(SourceId(10), 12, 17),
            }
        );
        assert_eq!(
            IrComponent::Landscape(component).span(),
            SourceSpan::new(SourceId(10), 0, 20)
        );
    }

    #[test]
    fn target_specific_content_roundtrips_in_block_and_inline_carriers() {
        let content = TargetSpecificContent {
            target: NativeTarget::Html,
            content: "<em>world</em>".to_string(),
            span: SourceSpan::new(SourceId(1), 4, 18),
        };
        let block = IrNode::TargetSpecificContent {
            content: content.clone(),
        };
        let inline = IrInline::TargetSpecificContent { content };

        let block_json = serde_json::to_value(&block).expect("block target content serializes");
        let inline_json = serde_json::to_value(&inline).expect("inline target content serializes");
        assert_eq!(serde_json::from_value::<IrNode>(block_json).unwrap(), block);
        assert_eq!(
            serde_json::from_value::<IrInline>(inline_json).unwrap(),
            inline
        );
    }

    #[test]
    fn document_numbering_state_roundtrips_nonempty_layers() {
        let heading = IrNumberingFormat {
            tokens: vec![
                IrNumberingToken::Decimal,
                IrNumberingToken::Literal(".".to_string()),
            ],
        };
        let state = IrDocumentState {
            document_type: IrDocumentType::Paged,
            numbering: IrNumberingState {
                layers: vec![IrNumberingLayer {
                    merge: true,
                    document_type: IrDocumentType::Paged,
                    headings: Some(heading.clone()),
                    extra: vec![("headings".to_string(), heading)],
                    ..IrNumberingLayer::default()
                }],
            },
            ..IrDocumentState::default()
        };

        let encoded = serde_json::to_value(&state).expect("numbering state serializes");
        assert!(encoded.get("numbering").is_some());
        assert_eq!(
            serde_json::from_value::<IrDocumentState>(encoded)
                .expect("numbering state deserializes"),
            state
        );
    }

    #[test]
    fn font_state_roundtrips_and_omits_empty_default() {
        let empty = serde_json::to_value(IrDocumentState::default())
            .expect("default document state serializes");
        assert!(empty.get("font").is_none());

        let state = IrDocumentState {
            font: IrFontState {
                layers: vec![
                    IrFontLayer {
                        size: Some(IrSize {
                            value: 10.0,
                            unit: IrSizeUnit::Pt,
                        }),
                    },
                    IrFontLayer { size: None },
                ],
            },
            ..IrDocumentState::default()
        };
        let encoded = serde_json::to_value(&state).expect("font state serializes");
        assert_eq!(
            serde_json::from_value::<IrDocumentState>(encoded).expect("font state deserializes"),
            state
        );

        let legacy = serde_json::json!({
            "name": "legacy",
            "description": ""
        });
        assert!(serde_json::from_value::<IrDocumentState>(legacy)
            .expect("font-state-less document remains readable")
            .font
            .is_empty());
    }

    #[test]
    fn paragraph_style_state_roundtrips_and_omits_empty_default() {
        let empty = serde_json::to_value(IrDocumentState::default())
            .expect("default document state serializes");
        assert!(empty.get("paragraph_style").is_none());

        let state = IrDocumentState {
            paragraph_style: IrParagraphStyleInfo {
                line_height: Some(1.4),
                letter_spacing: Some(0.02),
                spacing: None,
                indent: Some(2.0),
            },
            ..IrDocumentState::default()
        };
        let encoded = serde_json::to_value(&state).expect("paragraph style serializes");
        assert_eq!(
            serde_json::from_value::<IrDocumentState>(encoded)
                .expect("paragraph style deserializes"),
            state
        );

        let legacy = serde_json::json!({
            "name": "legacy",
            "description": ""
        });
        assert!(serde_json::from_value::<IrDocumentState>(legacy)
            .expect("paragraph-style-less state remains readable")
            .paragraph_style
            .is_empty());
    }

    #[test]
    fn document_state_roundtrips_deterministically_and_defaults_for_old_ir() {
        assert!(IrDocumentState::default().keywords.is_empty());
        assert!(IrDocumentState::default().theme.is_none());
        assert!(IrDocumentState::default().locale.is_none());
        assert_eq!(
            IrDocumentState::default().caption_position,
            IrCaptionPositionInfo::default()
        );
        assert!(IrDocumentState::default().paragraph_style.is_empty());
        let metadata = IrMetadata {
            document_state: IrDocumentState {
                name: "Document".to_string(),
                description: "Description".to_string(),
                document_type: IrDocumentType::Paged,
                authors: vec![
                    IrDocumentAuthor {
                        name: "Alice".to_string(),
                        info: vec![
                            ("email".to_string(), "alice@example.com".to_string()),
                            ("website".to_string(), "alice.example".to_string()),
                        ],
                    },
                    IrDocumentAuthor {
                        name: "Bob".to_string(),
                        info: Vec::new(),
                    },
                ],
                keywords: vec!["quarkdown".to_string(), "documents".to_string()],
                theme: Some(IrDocumentTheme {
                    color: Some("dark".to_string()),
                    layout: Some("compact".to_string()),
                }),
                locale: Some(IrDocumentLocale {
                    tag: "en-US".to_string(),
                    localized_name: "English (United States)".to_string(),
                }),
                caption_position: IrCaptionPositionInfo {
                    default: IrCaptionPosition::Top,
                    figures: Some(IrCaptionPosition::Bottom),
                    tables: None,
                    code_blocks: Some(IrCaptionPosition::Top),
                },
                numbering: IrNumberingState::default(),
                font: IrFontState::default(),
                paragraph_style: IrParagraphStyleInfo::default(),
                auto_page_break_max_depth: Some(2),
                page_alignment: None,
                page_geometry: None,
                page_columns: None,
                page_size: None,
                page_margin: None,
                page_border_widths: None,
                page_border_color: None,
                page_background: None,
                page_format: Default::default(),
                slides: None,
            },
            ..IrMetadata::default()
        };
        let first = serde_json::to_string(&metadata).expect("document metadata serializes");
        let second = serde_json::to_string(&metadata).expect("document metadata serializes");
        assert_eq!(first, second);
        assert_eq!(
            serde_json::from_str::<IrMetadata>(&first).expect("document metadata deserializes"),
            metadata
        );

        let old_metadata = serde_json::json!({
            "title": null,
            "author": null,
            "date": null,
            "raw": []
        });
        assert_eq!(
            serde_json::from_value::<IrMetadata>(old_metadata)
                .expect("old metadata remains readable")
                .document_state,
            IrDocumentState::default()
        );

        let old_state = serde_json::json!({
            "name": "Document",
            "description": "Description"
        });
        assert_eq!(
            serde_json::from_value::<IrDocumentState>(old_state)
                .expect("old document state remains readable")
                .document_type,
            IrDocumentType::Plain
        );
        assert_eq!(
            serde_json::from_value::<IrDocumentState>(serde_json::json!({
                "name": "Document",
                "description": "Description"
            }))
            .expect("old caption-position-less document state remains readable")
            .caption_position,
            IrCaptionPositionInfo::default()
        );
        assert!(
            serde_json::from_value::<IrDocumentState>(serde_json::json!({
                "name": "Document",
                "description": "Description",
                "document_type": "Plain",
                "authors": [],
                "keywords": []
            }))
            .expect("old theme-less document state remains readable")
            .theme
            .is_none()
        );
        assert_eq!(
            serde_json::from_value::<IrDocumentState>(serde_json::json!({
                "name": "Document",
                "description": "Description",
                "document_type": "Plain",
                "authors": [],
                "keywords": [],
                "theme": null
            }))
            .expect("old locale-less document state remains readable")
            .locale,
            None
        );

        assert_eq!(
            serde_json::from_value::<IrDocumentState>(serde_json::json!({
                "name": "Document",
                "description": "Description",
                "document_type": "Plain"
            }))
            .expect("old author-less document state remains readable")
            .authors,
            Vec::new()
        );
        assert_eq!(
            serde_json::from_value::<IrDocumentState>(serde_json::json!({
                "name": "Document",
                "description": "Description",
                "document_type": "Plain",
                "authors": []
            }))
            .expect("old keyword-less document state remains readable")
            .keywords,
            Vec::<String>::new()
        );

        let old_author = serde_json::json!({ "name": "Alice" });
        assert_eq!(
            serde_json::from_value::<IrDocumentAuthor>(old_author)
                .expect("old author objects remain readable")
                .info,
            Vec::<(String, String)>::new()
        );

        let state = IrDocumentState {
            name: String::new(),
            description: String::new(),
            document_type: IrDocumentType::Plain,
            authors: vec![IrDocumentAuthor {
                name: "Ordered".to_string(),
                info: vec![
                    ("first".to_string(), "one".to_string()),
                    ("second".to_string(), "two".to_string()),
                ],
            }],
            keywords: vec!["first".to_string(), "second".to_string()],
            theme: Some(IrDocumentTheme {
                color: None,
                layout: None,
            }),
            locale: Some(IrDocumentLocale {
                tag: "it".to_string(),
                localized_name: "italiano".to_string(),
            }),
            caption_position: IrCaptionPositionInfo {
                default: IrCaptionPosition::Top,
                figures: None,
                tables: Some(IrCaptionPosition::Bottom),
                code_blocks: None,
            },
            numbering: IrNumberingState::default(),
            font: IrFontState::default(),
            paragraph_style: IrParagraphStyleInfo::default(),
            auto_page_break_max_depth: None,
            page_alignment: None,
            page_geometry: None,
            page_columns: None,
            page_size: None,
            page_margin: None,
            page_border_widths: None,
            page_border_color: None,
            page_background: None,
            page_format: Default::default(),
            slides: None,
        };
        let serialized = serde_json::to_string(&state).expect("ordered author state serializes");
        assert_eq!(
            serde_json::from_str::<IrDocumentState>(&serialized)
                .expect("ordered author state deserializes"),
            state
        );
    }

    #[test]
    fn document_theme_component_shapes_roundtrip_without_collapsing_empty_state() {
        let shapes = [
            IrDocumentTheme {
                color: Some("dark".to_string()),
                layout: None,
            },
            IrDocumentTheme {
                color: None,
                layout: Some("compact".to_string()),
            },
            IrDocumentTheme {
                color: Some("dark".to_string()),
                layout: Some("compact".to_string()),
            },
            IrDocumentTheme {
                color: None,
                layout: None,
            },
        ];

        for theme in shapes {
            let state = IrDocumentState {
                theme: Some(theme),
                ..IrDocumentState::default()
            };
            let serialized = serde_json::to_string(&state).expect("theme state serializes");
            assert_eq!(
                serde_json::from_str::<IrDocumentState>(&serialized)
                    .expect("theme state deserializes"),
                state
            );
        }

        assert_ne!(
            Some(IrDocumentTheme {
                color: None,
                layout: None,
            }),
            IrDocumentState::default().theme
        );
    }
}
