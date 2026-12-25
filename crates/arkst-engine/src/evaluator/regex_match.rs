//! The bounded `.match` transform. This operates on evaluated IR, never on
//! serialized Markdown or on a renderer's representation of inline content.

use super::{
    argument_candidates, binding_diagnostic_with_code, builtins, call_body_source_span,
    dictionary_inline_value, inline_source_span, ir_node_source_span, is_explicit_error_diagnostic,
    no_value_required, runtime_value_contains_explicit_error, runtime_value_source_span,
    validate_iteration_lambda, value_conversion, ArgumentCandidate, BindingPlan, BoundSlot,
    ByteSpan, CallBody, CallOutcome, Candidate, Diagnostic, EvaluationContext, Evaluator,
    IrCallArgument, IrInline, IrNamedArg, IrNode, IrParameter, IrValue, IterationOptions,
    ResourceProvider, RuntimeCallable, RuntimeValue, Severity, SourceSpan, ValueOrigin,
};
use arkst_ir::IrKeybindingPart;
use fancy_regex::{Regex, RegexBuilder};

pub(super) const MATCH_RECOVERY_HINT: &str =
    "The related invocation span identifies the failed `.match` output site.";

enum Replacement {
    Literal(Vec<IrInline>),
    Callback(RuntimeCallable),
}

/// The cumulative retained replacement size is independent of how many
/// matches produced it. Count both structural elements (including nested
/// inline nodes) and UTF-8 payload bytes against the existing semantic limit.
/// Original, unmatched input is not charged: a no-match call is an identity.
#[derive(Default)]
struct ReplacementBudget {
    elements: usize,
    bytes: usize,
    unresolved: bool,
}

impl ReplacementBudget {
    fn charge(
        &mut self,
        inlines: &[IrInline],
        limit: usize,
        span: SourceSpan,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<(), CallOutcome> {
        if self.measure(inlines, limit) {
            Ok(())
        } else {
            if self.unresolved {
                diagnostics.push(match_diagnostic(
                    "replacement contains unevaluated inline content",
                    span,
                ));
            } else {
                diagnostics.push(match_diagnostic(
                    format_args!("replacement output exceeds the materialization limit ({limit} elements or UTF-8 bytes)"),
                    span,
                ));
            }
            Err(CallOutcome::Failed)
        }
    }

    fn add(&mut self, elements: usize, bytes: usize, limit: usize) -> bool {
        let Some(elements) = self.elements.checked_add(elements) else {
            return false;
        };
        let Some(bytes) = self.bytes.checked_add(bytes) else {
            return false;
        };
        if elements > limit || bytes > limit {
            return false;
        }
        self.elements = elements;
        self.bytes = bytes;
        true
    }

    fn measure(&mut self, inlines: &[IrInline], limit: usize) -> bool {
        for inline in inlines {
            if !self.add(1, 0, limit) {
                return false;
            }
            let valid = match inline {
                IrInline::Text { content, .. }
                | IrInline::Code { content, .. }
                | IrInline::RawHtml { content, .. } => self.add(0, content.len(), limit),
                IrInline::Emphasis { content, .. }
                | IrInline::Strong { content, .. }
                | IrInline::Strikethrough { content, .. }
                | IrInline::Underline { content, .. }
                | IrInline::Overline { content, .. }
                | IrInline::TextSize { content, .. }
                | IrInline::TextCase { content, .. }
                | IrInline::TextVariant { content, .. }
                | IrInline::TextScript { content, .. }
                | IrInline::TextColor { content, .. } => self.measure(content, limit),
                IrInline::Link {
                    destination,
                    title,
                    content,
                    ..
                }
                | IrInline::Image {
                    destination,
                    title,
                    content,
                    ..
                } => {
                    self.add(0, destination.len(), limit)
                        && self.add(0, title.as_ref().map_or(0, String::len), limit)
                        && self.measure(content, limit)
                }
                IrInline::InlineCollapse { full, short, .. } => {
                    self.measure(full, limit) && self.measure(short, limit)
                }
                IrInline::Keybinding { parts, .. } => parts.iter().all(|part| {
                    let bytes = match part {
                        IrKeybindingPart::Key(key) => key.len(),
                        _ => 0,
                    };
                    self.add(1, bytes, limit)
                }),
                IrInline::PageNumberFormat { format, .. } => self.add(0, format.len(), limit),
                IrInline::TargetSpecificContent { content } => {
                    self.add(0, content.content.len(), limit)
                }
                IrInline::ExplicitError { component } => {
                    self.add(0, component.message.len(), limit)
                        && self.add(
                            0,
                            component.source_echo.as_ref().map_or(0, String::len),
                            limit,
                        )
                }
                IrInline::InvocationFailure { component } => {
                    self.add(0, component.message.len(), limit)
                        && self.add(0, component.source_echo.len(), limit)
                }
                // A replacement must be evaluated inline content, not an
                // executable value tree whose size has not been accounted for.
                IrInline::DirectiveCall { .. } | IrInline::ChainedDirectiveCall { .. } => {
                    self.unresolved = true;
                    false
                }
                IrInline::Whitespace { .. }
                | IrInline::PageCounter { .. }
                | IrInline::PageNumberReset { .. }
                | IrInline::LastHeading { .. }
                | IrInline::SoftBreak { .. }
                | IrInline::HardBreak { .. } => true,
            };
            if !valid {
                return false;
            }
        }
        true
    }
}

pub(super) fn diagnose_match_subject_images(
    positional: &[IrValue],
    named: &[IrNamedArg],
    native: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    fn inspect(inlines: &[IrInline], native: bool, diagnostics: &mut Vec<Diagnostic>) {
        for inline in inlines {
            match inline {
                IrInline::Image {
                    destination, span, ..
                } => {
                    super::ast_to_ir::diagnose_match_subject_image(
                        destination,
                        *span,
                        native,
                        diagnostics,
                    );
                }
                IrInline::Emphasis { content, .. }
                | IrInline::Strong { content, .. }
                | IrInline::Strikethrough { content, .. }
                | IrInline::Link { content, .. } => inspect(content, native, diagnostics),
                _ => {}
            }
        }
    }
    // Exactly the same authored arguments whose image diagnostic the AST
    // bridge defers. Do not revalidate semantic values injected by a chain or
    // the content of a nested invocation.
    for value in positional.first().into_iter().chain(
        named
            .iter()
            .filter(|argument| argument.name == "content")
            .map(|argument| &argument.value),
    ) {
        if let IrValue::Content(nodes) = value {
            if let [IrNode::Paragraph { content, .. }] = nodes.as_slice() {
                inspect(content, native, diagnostics);
            }
        }
    }
}

fn match_diagnostic(message: impl std::fmt::Display, primary: SourceSpan) -> Diagnostic {
    Diagnostic {
        code: "E3001".to_string(),
        severity: Severity::Error,
        message: format!("Cannot call function match: {message}"),
        primary: Some(primary),
        secondary: Vec::new(),
        hints: Vec::new(),
    }
}

/// The ordinary hand-built IR evaluator is intentionally source-independent.
/// It can use headerless and explicitly typed callbacks without source bytes.
/// Only the frontend-authored, transitional unmarked-header adaptation
/// requires valid immutable provenance; never infer a header from generated
/// or normalized text when these bytes are unavailable.
fn match_authored_source<'a>(
    context: &EvaluationContext<'a>,
    span: SourceSpan,
    diagnostics: &mut Vec<Diagnostic>,
) -> Result<Option<&'a str>, CallOutcome> {
    let source = context
        .resources
        .and_then(|resources| resources.source_text(span.source_id))
        .filter(|source| source.get(span.start..span.end).is_some());
    if source.is_none() && context.runtime_authored_callables {
        diagnostics.push(match_diagnostic(
            "authored replacement header has no valid source provenance",
            span,
        ));
        return Err(CallOutcome::Failed);
    }
    Ok(source)
}

impl Evaluator {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn evaluate_regex_match(
        &self,
        ordered: Option<&[IrCallArgument]>,
        positional: &[IrValue],
        named: &[IrNamedArg],
        body: Option<CallBody<'_>>,
        lambda_parameters: Option<&[IrParameter]>,
        span: &SourceSpan,
        diagnostics: &mut Vec<Diagnostic>,
        context: &mut EvaluationContext<'_>,
        plan: &BindingPlan,
        first_origin: Option<ValueOrigin>,
        implicit_argument: Option<&RuntimeValue>,
    ) -> CallOutcome {
        match self.evaluate_regex_match_value(
            ordered,
            positional,
            named,
            body,
            lambda_parameters,
            span,
            diagnostics,
            context,
            plan,
            first_origin,
            implicit_argument,
        ) {
            Ok(value) => CallOutcome::Value(value),
            Err(outcome) => outcome,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_regex_match_value(
        &self,
        ordered: Option<&[IrCallArgument]>,
        positional: &[IrValue],
        named: &[IrNamedArg],
        body: Option<CallBody<'_>>,
        lambda_parameters: Option<&[IrParameter]>,
        span: &SourceSpan,
        diagnostics: &mut Vec<Diagnostic>,
        context: &mut EvaluationContext<'_>,
        plan: &BindingPlan,
        first_origin: Option<ValueOrigin>,
        implicit_argument: Option<&RuntimeValue>,
    ) -> Result<RuntimeValue, CallOutcome> {
        let candidates = argument_candidates(
            ordered,
            positional,
            named,
            *span,
            context,
            first_origin,
            implicit_argument,
        )?;
        let replacement_index = plan.candidate_index(2);
        let mut evaluated = Vec::with_capacity(candidates.len());
        for (index, candidate) in candidates.into_iter().enumerate() {
            let mut evaluate = |value, candidate_span| {
                if replacement_index == Some(index) {
                    self.evaluate_match_replacement_candidate(
                        value,
                        candidate_span,
                        diagnostics,
                        context,
                    )
                } else {
                    self.evaluate_argument_candidate(&value, &candidate_span, diagnostics, context)
                }
            };
            evaluated.push(match candidate {
                Candidate::Positional { value, span } => Candidate::Positional {
                    value: evaluate(value, span)?,
                    span,
                },
                Candidate::Named {
                    name,
                    name_span,
                    value,
                    span,
                } => Candidate::Named {
                    name,
                    name_span,
                    value: evaluate(value, span)?,
                    span,
                },
            });
        }
        let body_candidate = if let Some(body) = body {
            let body_span = call_body_source_span(body, *span);
            let callable = match body {
                CallBody::Block(nodes) => self.make_match_block_callable(
                    nodes,
                    lambda_parameters,
                    body_span,
                    diagnostics,
                    context,
                )?,
                CallBody::Inline(inlines) => {
                    let IrValue::Content(nodes) =
                        dictionary_inline_value(inlines.to_vec(), body_span)
                    else {
                        unreachable!("inline body is represented as Content")
                    };
                    self.make_callable(lambda_parameters, &nodes, body_span, context)
                }
            };
            Some(Candidate::Positional {
                value: RuntimeValue::static_callable(callable),
                span: body_span,
            })
        } else {
            None
        };
        let bound = plan
            .bind(&evaluated, body_candidate.as_ref(), *span)
            .map_err(|error| {
                diagnostics.push(binding_diagnostic_with_code(error, "E3001"));
                CallOutcome::Failed
            })?;
        let [BoundSlot::Explicit {
            value: content,
            span: content_span,
        }, BoundSlot::Explicit {
            value: pattern,
            span: pattern_span,
        }, BoundSlot::Explicit {
            value: replacement,
            span: replacement_span,
        }] = <[BoundSlot<RuntimeValue>; 3]>::try_from(bound.slots)
            .map_err(|_| CallOutcome::Failed)?
        else {
            return Err(CallOutcome::Failed);
        };

        let pattern = builtins::scalar_string_conversion(&pattern).map_err(|error| {
            diagnostics.push(super::conversion_failure_diagnostic(
                value_conversion::ConversionFailure::new(
                    error,
                    Some(pattern_span),
                    Some("pattern"),
                    bound.parameters[1].name_span,
                    *span,
                ),
                Some("`.match` pattern"),
            ));
            CallOutcome::Failed
        })?;
        let unchanged_provenance = content
            .is_content()
            .then(|| (content.origin, content.provenance().clone()));
        let unchanged = |nodes| match unchanged_provenance {
            Some((origin, provenance)) => {
                RuntimeValue::content(nodes, origin).with_provenance(provenance)
            }
            None => RuntimeValue::static_content(nodes),
        };
        let mut content =
            self.match_inline_content(content, content_span, "content", diagnostics)?;
        if pattern.is_empty() {
            return Ok(unchanged(content));
        }
        let regex = RegexBuilder::new(&pattern)
            .backtrack_limit(100_000)
            .build()
            .map_err(|error| {
                diagnostics.push(match_diagnostic(
                    format_args!("invalid regex pattern: {error}"),
                    pattern_span,
                ));
                CallOutcome::Failed
            })?;
        let [IrNode::Paragraph {
            content: inlines, ..
        }] = content.as_mut_slice()
        else {
            // Empty content remains empty, even for a zero-width pattern.
            return Ok(unchanged(content));
        };
        let mut replacement = Some(replacement);
        let mut prepared = None;
        let mut matches = 0usize;
        let mut replacement_budget = ReplacementBudget::default();
        // Build a private result. A failing search or invocation returns
        // Failed, so the existing enclosing invocation checkpoint also
        // rolls back writes made by earlier successful callbacks.
        *inlines = replace_match_inlines(
            std::mem::take(inlines),
            &regex,
            context.resources,
            &mut |matched, matched_span| {
                matches = matches.saturating_add(1);
                self.check_materialized_elements_len(matches, *span, diagnostics)?;
                if let Some(value) = replacement.take() {
                    prepared = Some(self.prepare_match_replacement(
                        value,
                        replacement_span,
                        diagnostics,
                        context,
                    )?);
                }
                let Some(prepared) = prepared.as_ref() else {
                    diagnostics.push(match_diagnostic(
                        "replacement binding was not prepared",
                        *span,
                    ));
                    return Err(CallOutcome::Failed);
                };
                match prepared {
                    Replacement::Literal(inlines) => {
                        replacement_budget.charge(
                            inlines,
                            self.limits.max_materialized_elements,
                            *span,
                            diagnostics,
                        )?;
                        Ok(inlines.clone())
                    }
                    Replacement::Callback(callable) => {
                        let inlines = self.invoke_match_replacement(
                            callable,
                            matched,
                            matched_span,
                            diagnostics,
                            context,
                        )?;
                        replacement_budget.charge(
                            &inlines,
                            self.limits.max_materialized_elements,
                            *span,
                            diagnostics,
                        )?;
                        Ok(inlines)
                    }
                }
            },
        )
        .map_err(|error| match error {
            ReplaceError::Callback(outcome) => outcome,
            ReplaceError::Search(error, leaf_span) => {
                diagnostics.push(match_diagnostic(
                    format_args!("regex search failed: {error}"),
                    leaf_span,
                ));
                CallOutcome::Failed
            }
        })?;
        if matches == 0 {
            Ok(unchanged(content))
        } else {
            Ok(RuntimeValue::static_content(content))
        }
    }

    fn make_match_block_callable(
        &self,
        nodes: &[IrNode],
        parameters: Option<&[IrParameter]>,
        span: SourceSpan,
        diagnostics: &mut Vec<Diagnostic>,
        context: &EvaluationContext<'_>,
    ) -> Result<RuntimeCallable, CallOutcome> {
        let ordinary = || self.make_callable(parameters, nodes, span, context);
        if parameters.is_some() {
            return Ok(ordinary());
        }
        // The Markdown frontend does not contextualize match's body. Adapt
        // the source-backed first line using the same Quarkdown lambda
        // grammar, then retain the existing parsed IR for the remaining body.
        let [IrNode::Paragraph {
            content,
            span: first,
        }, rest @ ..] = nodes
        else {
            return Ok(ordinary());
        };
        let Some(source) = match_authored_source(context, *first, diagnostics)? else {
            return Ok(ordinary());
        };
        let first_text = &source[first.start..first.end];
        let line_end = first.start + first_text.find(['\r', '\n']).unwrap_or(first_text.len());
        let header =
            arkst_quarkdown::parse_lambda_header(source, ByteSpan::new(first.start, line_end))
                .map_err(|error| {
                    diagnostics.push(match_diagnostic(error.message, *first));
                    CallOutcome::Failed
                })?;
        let Some(header) = header else {
            return Ok(ordinary());
        };
        let after_header = line_end
            + source.get(line_end..).map_or(0, |tail| {
                if tail.starts_with("\r\n") {
                    2
                } else {
                    usize::from(tail.starts_with(['\r', '\n']))
                }
            });
        let parameters = match_lambda_parameters(header.parameters, first.source_id);
        let mut body = Vec::new();
        let body_content: Vec<_> = content
            .iter()
            .filter(|inline| inline_source_span(inline).start >= after_header)
            .cloned()
            .collect();
        if let Some(first_body_inline) = body_content.first() {
            body.push(IrNode::Paragraph {
                span: SourceSpan::new(
                    first.source_id,
                    inline_source_span(first_body_inline).start,
                    first.end,
                ),
                content: body_content,
            });
        }
        body.extend_from_slice(rest);
        let body_span = body.first().map_or(span, |node| {
            SourceSpan::new(span.source_id, ir_node_source_span(node).start, span.end)
        });
        Ok(self.make_callable(Some(&parameters), &body, body_span, context))
    }

    fn evaluate_match_replacement_candidate(
        &self,
        candidate: ArgumentCandidate<'_>,
        span: SourceSpan,
        diagnostics: &mut Vec<Diagnostic>,
        context: &mut EvaluationContext<'_>,
    ) -> Result<RuntimeValue, CallOutcome> {
        let ArgumentCandidate::Expression { value, .. } = &candidate else {
            return self.evaluate_argument_candidate(&candidate, &span, diagnostics, context);
        };
        if let IrValue::InlineBody(_) = value {
            // Contextual bodies cross the shared callable conversion without
            // being eagerly evaluated as ordinary content.
            return Ok(RuntimeValue::static_value((*value).clone()));
        }
        let IrValue::Content(nodes) = value else {
            return self.evaluate_argument_candidate(&candidate, &span, diagnostics, context);
        };
        if let [IrNode::FunctionCall {
            name,
            positional_args,
            named_args,
            body,
            ..
        }] = nodes.as_slice()
        {
            if super::is_variable_reference_call(
                name,
                positional_args,
                named_args,
                body.as_deref().map(CallBody::Block),
                context,
            ) {
                return self.evaluate_argument_candidate(&candidate, &span, diagnostics, context);
            }
        }

        // The frontend has already parsed the inline body and marked explicit
        // @lambda. For an unmarked authored callback, use the shared lambda
        // header parser on the original source, then keep the existing parsed
        // body nodes. Only the header's plain-text prefix is removed.
        if let [IrNode::Paragraph {
            content,
            span: source_span,
        }] = nodes.as_slice()
        {
            if let Some(source) = match_authored_source(context, *source_span, diagnostics)? {
                let structural_span = ByteSpan::new(source_span.start, source_span.end);
                let lambda = arkst_quarkdown::parse_callback_lambda(source, structural_span)
                    .map_err(|error| {
                        diagnostics.push(match_diagnostic(error.message, *source_span));
                        CallOutcome::Failed
                    })?;
                if let Some(lambda) = lambda.filter(|lambda| !lambda.implicit) {
                    let body_span =
                        SourceSpan::new(source_span.source_id, lambda.body.start, lambda.body.end);
                    let parameters =
                        match_lambda_parameters(lambda.parameters, source_span.source_id);
                    let mut body = Vec::new();
                    for inline in content {
                        let inline_span = inline_source_span(inline);
                        if inline_span.end <= body_span.start {
                            continue;
                        }
                        if inline_span.start >= body_span.start {
                            body.push(inline.clone());
                        } else if let IrInline::Text { content, .. } = inline {
                            let prefix = source.get(inline_span.start..body_span.start);
                            let Some(suffix) =
                                prefix.and_then(|prefix| content.strip_prefix(prefix))
                            else {
                                diagnostics.push(match_diagnostic(
                                    "cannot locate replacement lambda body",
                                    body_span,
                                ));
                                return Err(CallOutcome::Failed);
                            };
                            if !suffix.is_empty() {
                                body.push(IrInline::Text {
                                    content: suffix.to_string(),
                                    span: SourceSpan::new(
                                        source_span.source_id,
                                        body_span.start,
                                        inline_span.end,
                                    ),
                                });
                            }
                        } else {
                            diagnostics.push(match_diagnostic(
                                "cannot locate replacement lambda body",
                                body_span,
                            ));
                            return Err(CallOutcome::Failed);
                        }
                    }
                    let IrValue::Content(body) = dictionary_inline_value(body, body_span) else {
                        unreachable!("inline replacement body is Content")
                    };
                    return Ok(RuntimeValue::static_callable(self.make_callable(
                        Some(&parameters),
                        &body,
                        body_span,
                        context,
                    )));
                }
            }
        }
        Ok(RuntimeValue::static_callable(
            self.make_callable(None, nodes, span, context),
        ))
    }

    fn match_inline_content(
        &self,
        value: RuntimeValue,
        span: SourceSpan,
        parameter: &str,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<Vec<IrNode>, CallOutcome> {
        // Scalar strings are literal text. Rich source arguments and
        // callback content are already Markdown IR, not serialized text.
        let value = if let Some(text) = value.text_identity() {
            RuntimeValue::static_string(text)
        } else {
            value
        };
        let converted = value_conversion::convert_target_with_origin(
            &value,
            value_conversion::ConversionTarget::InlineContent,
            span,
        );
        if let Ok(value_conversion::TargetValue::Value(value)) = converted {
            if let Ok(nodes) = value.try_into_content_nodes() {
                if matches!(nodes.as_slice(), [] | [IrNode::Paragraph { .. }]) {
                    return Ok(nodes);
                }
            }
        }
        diagnostics.push(match_diagnostic(
            format_args!("{parameter} must be inline content"),
            span,
        ));
        Err(CallOutcome::Failed)
    }

    fn prepare_match_replacement(
        &self,
        value: RuntimeValue,
        span: SourceSpan,
        diagnostics: &mut Vec<Diagnostic>,
        context: &EvaluationContext<'_>,
    ) -> Result<Replacement, CallOutcome> {
        if let Ok(value_conversion::TargetValue::Value(callable)) =
            value_conversion::convert_target_with_origin(
                &value,
                value_conversion::ConversionTarget::Callable,
                span,
            )
        {
            if let Some(callable) = callable.into_callable() {
                let callable = self.materialize_runtime_callable(callable, context);
                if !validate_iteration_lambda(
                    callable.parameters.as_deref(),
                    "match",
                    false,
                    &span,
                    diagnostics,
                ) {
                    return Err(CallOutcome::Failed);
                }
                return Ok(Replacement::Callback(callable));
            }
        }
        self.match_inline_content(value, span, "replacement", diagnostics)
            .map(|nodes| Replacement::Literal(first_paragraph(nodes)))
    }

    fn invoke_match_replacement(
        &self,
        callable: &RuntimeCallable,
        matched: &str,
        span: SourceSpan,
        diagnostics: &mut Vec<Diagnostic>,
        context: &mut EvaluationContext<'_>,
    ) -> Result<Vec<IrInline>, CallOutcome> {
        let before = diagnostics.len();
        let outcome = self.invoke_callable(
            callable,
            vec![RuntimeValue::static_string(matched)],
            IterationOptions {
                span,
                allow_destructuring: false,
            },
            diagnostics,
            context,
        );
        if diagnostics[before..]
            .iter()
            .any(|d| matches!(d.severity, Severity::Error))
        {
            // Keep the actual failing function's diagnostic and its original
            // primary span. A callback's `.error` is not a regex failure.
            for diagnostic in &mut diagnostics[before..] {
                if is_explicit_error_diagnostic(diagnostic) {
                    diagnostic
                        .hints
                        .push("Originated from function: error".to_string());
                }
            }
            return Err(CallOutcome::Failed);
        }
        match outcome {
            CallOutcome::Value(value) if !runtime_value_contains_explicit_error(&value) => {
                let result_span = runtime_value_source_span(&value, &callable.span);
                self.match_inline_content(value, result_span, "replacement result", diagnostics)
                    .map(first_paragraph)
            }
            CallOutcome::NoValue => {
                diagnostics.push(no_value_required(callable.span));
                Err(CallOutcome::Failed)
            }
            _ => {
                diagnostics.push(match_diagnostic(
                    "replacement callback failed",
                    callable.span,
                ));
                Err(CallOutcome::Failed)
            }
        }
    }
}

fn replace_match_inlines(
    inlines: Vec<IrInline>,
    regex: &Regex,
    resources: Option<&dyn ResourceProvider>,
    replace: &mut impl FnMut(&str, SourceSpan) -> Result<Vec<IrInline>, CallOutcome>,
) -> Result<Vec<IrInline>, ReplaceError> {
    let mut output = Vec::with_capacity(inlines.len());
    for mut inline in inlines {
        match &mut inline {
            IrInline::Text { content, span } => {
                let mut search = regex.find_iter(content).peekable();
                if search.peek().is_some() {
                    let exact_spelling = resources
                        .and_then(|provider| provider.source_text(span.source_id))
                        .and_then(|source| source.get(span.start..span.end))
                        .is_some_and(|source| source == content.as_str());
                    let source_span = |start, end| {
                        if exact_spelling {
                            SourceSpan::new(span.source_id, span.start + start, span.start + end)
                        } else {
                            *span
                        }
                    };
                    let mut cursor = 0;
                    for matched in search {
                        let matched =
                            matched.map_err(|error| ReplaceError::Search(error, *span))?;
                        if cursor < matched.start() {
                            output.push(IrInline::Text {
                                content: content[cursor..matched.start()].to_string(),
                                span: source_span(cursor, matched.start()),
                            });
                        }
                        output.extend(
                            replace(
                                matched.as_str(),
                                source_span(matched.start(), matched.end()),
                            )
                            .map_err(ReplaceError::Callback)?,
                        );
                        cursor = matched.end();
                    }
                    if cursor < content.len() {
                        output.push(IrInline::Text {
                            content: content[cursor..].to_string(),
                            span: source_span(cursor, content.len()),
                        });
                    }
                    continue;
                }
            }
            IrInline::Emphasis { content, .. }
            | IrInline::Strong { content, .. }
            | IrInline::Strikethrough { content, .. }
            | IrInline::Underline { content, .. }
            | IrInline::Overline { content, .. }
            | IrInline::TextSize { content, .. }
            | IrInline::TextCase { content, .. }
            | IrInline::TextVariant { content, .. }
            | IrInline::TextScript { content, .. }
            | IrInline::TextColor { content, .. }
            | IrInline::Link { content, .. } => {
                *content =
                    replace_match_inlines(std::mem::take(content), regex, resources, replace)?;
            }
            // In particular, image alt and code are opaque.
            _ => {}
        }
        output.push(inline);
    }
    Ok(output)
}

fn match_lambda_parameters(
    parameters: Vec<arkst_quarkdown::LambdaParameter>,
    source_id: super::SourceId,
) -> Vec<IrParameter> {
    parameters
        .into_iter()
        .map(|parameter| IrParameter {
            name: parameter.name,
            optional: parameter.optional,
            name_span: SourceSpan::new(
                source_id,
                parameter.name_span.start,
                parameter.name_span.end,
            ),
            span: SourceSpan::new(source_id, parameter.span.start, parameter.span.end),
        })
        .collect()
}

enum ReplaceError {
    Callback(CallOutcome),
    Search(fancy_regex::Error, SourceSpan),
}

fn first_paragraph(nodes: Vec<IrNode>) -> Vec<IrInline> {
    match nodes.into_iter().next() {
        Some(IrNode::Paragraph { content, .. }) => content,
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        match_authored_source, EvaluationContext, Evaluator, IrInline, IrNode, SourceSpan,
    };
    use crate::{ast_to_ir::ast_to_ir_with_diagnostics_for_mode, DocumentMetadataDefaults};
    use arkst_markdown::Mode;
    use arkst_source::SourceId;

    #[test]
    fn authored_header_adaptation_diagnoses_missing_immutable_provenance() {
        let mut context = EvaluationContext::new();
        let span = SourceSpan::new(SourceId(198), 2, 12);
        let mut diagnostics = Vec::new();
        assert!(matches!(
            match_authored_source(&context, span, &mut diagnostics),
            Ok(None)
        ));
        assert!(diagnostics.is_empty());
        context.runtime_authored_callables = true;
        assert!(match_authored_source(&context, span, &mut diagnostics).is_err());
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].primary, Some(span));
        assert!(diagnostics[0].message.contains("source provenance"));
    }

    #[test]
    fn source_independent_callbacks_use_typed_scope_and_preserve_ordinary_text() {
        let parsed = arkst_markdown::parse_with_mode(
            ".match {a} {a} {label: literal}\n\n.match {b} {b} {@lambda item: .item}",
            Mode::Quarkdown,
        );
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let (document, lowering) = ast_to_ir_with_diagnostics_for_mode(
            &parsed.document,
            SourceId(198),
            &DocumentMetadataDefaults::default(),
            Mode::Quarkdown,
        );
        assert!(lowering.is_empty(), "{lowering:?}");
        let (evaluated, diagnostics) = Evaluator::new().evaluate(&document);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let texts: Vec<String> = evaluated
            .nodes
            .iter()
            .map(|node| match node {
                IrNode::Paragraph { content, .. } => content
                    .iter()
                    .map(|inline| match inline {
                        IrInline::Text { content, .. } => content.as_str(),
                        other => panic!("unexpected inline: {other:?}"),
                    })
                    .collect(),
                other => panic!("unexpected node: {other:?}"),
            })
            .collect();
        assert_eq!(texts, ["label: literal", "b"]);
    }
}
