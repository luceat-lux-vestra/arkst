//! Small, deterministic evaluator builtins used by the current semantic slice.

use crate::invocation_binder::BodyPolicy;
#[cfg(test)]
use crate::invocation_binder::{self, Candidate};
use crate::invocation_binder::{BoundInvocation, BoundSlot, ParameterMetadata};
use crate::unicode_case::{
    full_lowercase as unicode_full_lowercase, full_uppercase as unicode_full_uppercase,
    is_cased as unicode_is_cased, simple_lowercase as unicode_simple_lowercase,
    simple_titlecase_mapping as unicode_simple_titlecase_mapping,
    simple_uppercase as unicode_simple_uppercase, UNICODE_VERSION,
};
#[cfg(test)]
use crate::value_conversion::RuntimeNamedArg;
#[cfg(test)]
use crate::value_conversion::ValueOrigin;
use crate::value_conversion::{self, RuntimeValue, ScalarTarget, ScalarValue};
use arkst_ir::{
    IrColor, IrInline, IrKeybindingPart, IrNode, IrTextDecoration, IrTextScript, IrValue,
};
#[cfg(test)]
use arkst_source::SourceId;
use arkst_source::SourceSpan;

// Quarkdown v2.5.1 compatibility is pinned to the exact Temurin 25 oracle.
// Keep the generated mapping table aligned with that contract at compile time
// rather than allowing a future regeneration or dependency change to silently
// widen the supported character set.
const PINNED_JVM_UNICODE_VERSION: (u64, u64, u64) = (16, 0, 0);
#[cfg(test)]
const PINNED_JVM_VERSION: &str = "25.0.4.1";
#[cfg(test)]
const PINNED_JVM_RUNTIME_VERSION: &str = "25.0.4.1+1-LTS";
#[cfg(test)]
const PINNED_JVM_VENDOR_VERSION: &str = "Temurin-25.0.4.1+1";
#[cfg(test)]
const PINNED_JVM_ARCHIVE_SHA256: &str =
    "dbb698396d478e7fa2b1e50f4103324b2a99b90569ee27c33f2261f9215cf41e";
#[cfg(test)]
const PINNED_ORACLE_OUTPUT_SHA256: &str =
    "f4809697aa5eaf7e37de92d6eb1fd1fb58994ba85cc223bcd915e4ff4e79094d";
const _: () = {
    assert!(UNICODE_VERSION.0 == PINNED_JVM_UNICODE_VERSION.0);
    assert!(UNICODE_VERSION.1 == PINNED_JVM_UNICODE_VERSION.1);
    assert!(UNICODE_VERSION.2 == PINNED_JVM_UNICODE_VERSION.2);
};

#[cfg(test)]
type Arguments<'a> = &'a [RuntimeValue];
#[cfg(test)]
type NamedArguments<'a> = &'a [RuntimeNamedArg];
type BoundArguments = Vec<Option<RuntimeValue>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuiltinError {
    pub message: String,
    pub(crate) conversion: Option<BuiltinConversionFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuiltinConversionFailure {
    pub(crate) parameter: String,
    pub(crate) error: value_conversion::ConversionError,
    pub(crate) candidate_span: Option<SourceSpan>,
    pub(crate) parameter_span: Option<SourceSpan>,
}

impl BuiltinError {
    fn with_message(mut self, message: String) -> Self {
        self.message = message;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinKind {
    Sum,
    Subtract,
    Multiply,
    Divide,
    Rem,
    Pow,
    Abs,
    Negate,
    Sqrt,
    Logn,
    Pi,
    Sin,
    Cos,
    Tan,
    Truncate,
    Round,
    IsEven,
    String,
    Concatenate,
    Uppercase,
    Lowercase,
    Capitalize,
    IsEmpty,
    IsNotEmpty,
    StartsWith,
    Plaintext,
    Text,
    Codespan,
    Math,
    Keybinding,
    LoremIpsum,
    None,
    Otherwise,
    IsNone,
    IsLower,
    IsGreater,
    Equals,
    Not,
    And,
    Or,
    Color,
    EmptyCollection,
    EmptyDictionary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinBodyPolicy {
    Reject,
    /// A block body is the final parameter's raw, source-backed dynamic
    /// candidate. The evaluator must not evaluate or stringify its parsed
    /// representation before target conversion.
    BindRaw,
    /// Raw source-backed body occupies the first argument slot (math content),
    /// unlike scalar builtins whose body occupies the last slot.
    BindRawFirst,
    BindEvaluatedContent,
    /// A parsed inline body occupies the FIRST declared slot, before the
    /// optional URL parameter of pinned Quarkdown `.text`.
    BindEvaluatedFirst,
}

impl BuiltinBodyPolicy {
    pub(crate) const fn binder_policy(self) -> BodyPolicy {
        match self {
            Self::Reject => BodyPolicy::Reject,
            Self::BindRaw | Self::BindEvaluatedContent => BodyPolicy::BindFinal,
            Self::BindRawFirst | Self::BindEvaluatedFirst => BodyPolicy::BindFirst,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BuiltinSignature {
    pub(crate) parameter_names: &'static [&'static str],
    pub(crate) defaulted_parameters: &'static [usize],
    pub(crate) max_positional: usize,
    pub(crate) allows_named: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BuiltinSpec {
    pub(crate) name: &'static str,
    pub(crate) kind: BuiltinKind,
    pub(crate) signature: BuiltinSignature,
    pub(crate) body_policy: BuiltinBodyPolicy,
}

const fn builtin_spec(
    name: &'static str,
    kind: BuiltinKind,
    parameter_names: &'static [&'static str],
    max_positional: usize,
    allows_named: bool,
    body_policy: BuiltinBodyPolicy,
) -> BuiltinSpec {
    builtin_spec_with_defaults(
        name,
        kind,
        parameter_names,
        &[],
        max_positional,
        allows_named,
        body_policy,
    )
}

const fn builtin_spec_with_defaults(
    name: &'static str,
    kind: BuiltinKind,
    parameter_names: &'static [&'static str],
    defaulted_parameters: &'static [usize],
    max_positional: usize,
    allows_named: bool,
    body_policy: BuiltinBodyPolicy,
) -> BuiltinSpec {
    BuiltinSpec {
        name,
        kind,
        signature: BuiltinSignature {
            parameter_names,
            defaulted_parameters,
            max_positional,
            allows_named,
        },
        body_policy,
    }
}

/// Independently authored deterministic placeholder paragraph. This is not
/// the GPL-licensed pinned Quarkdown resource: exact text parity is outside
/// this bounded implementation slice.
const LOREM_IPSUM_TEXT: &str = "Lorem ipsum dolor sit amet. Integer cursus neque vel arcu luctus, vitae posuere velit facilisis. Curabitur vitae purus sed sapien laoreet tincidunt. Morbi tempor erat ac nibh dignissim, in tincidunt nisl placerat. Donec porta lorem at eros vestibulum, ut viverra justo cursus.";

/// The complete regular scalar builtin inventory.
///
/// Names, signatures, body policy, and dispatch identity are deliberately
/// stored together. Bespoke evaluator-owned native calls are not represented
/// here; their ownership remains explicit in `evaluator.rs`.
static REGULAR_BUILTINS: &[BuiltinSpec] = &[
    builtin_spec(
        "sum",
        BuiltinKind::Sum,
        &["a", "b"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "subtract",
        BuiltinKind::Subtract,
        &["a", "b"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "multiply",
        BuiltinKind::Multiply,
        &["a", "by"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "divide",
        BuiltinKind::Divide,
        &["a", "by"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "rem",
        BuiltinKind::Rem,
        &["a", "b"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "pow",
        BuiltinKind::Pow,
        &["base", "to"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "abs",
        BuiltinKind::Abs,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "negate",
        BuiltinKind::Negate,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "sqrt",
        BuiltinKind::Sqrt,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "logn",
        BuiltinKind::Logn,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "pi",
        BuiltinKind::Pi,
        &[],
        0,
        true,
        BuiltinBodyPolicy::Reject,
    ),
    builtin_spec(
        "sin",
        BuiltinKind::Sin,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "cos",
        BuiltinKind::Cos,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "tan",
        BuiltinKind::Tan,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "truncate",
        BuiltinKind::Truncate,
        &["x", "decimals"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "round",
        BuiltinKind::Round,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "iseven",
        BuiltinKind::IsEven,
        &["x"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "string",
        BuiltinKind::String,
        &["value"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec_with_defaults(
        "concatenate",
        BuiltinKind::Concatenate,
        &["a", "with", "if"],
        &[2],
        3,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "uppercase",
        BuiltinKind::Uppercase,
        &["string"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "lowercase",
        BuiltinKind::Lowercase,
        &["string"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "capitalize",
        BuiltinKind::Capitalize,
        &["string"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "isempty",
        BuiltinKind::IsEmpty,
        &["string"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "isnotempty",
        BuiltinKind::IsNotEmpty,
        &["string"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec_with_defaults(
        "startswith",
        BuiltinKind::StartsWith,
        &["string", "prefix", "ignorecase"],
        &[2],
        3,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "plaintext",
        BuiltinKind::Plaintext,
        &["content"],
        1,
        true,
        BuiltinBodyPolicy::BindEvaluatedContent,
    ),
    // Preserve the two-position text/url prefix. Closed weight, style,
    // decoration, size, case, variant, script, and color options are named-only
    // shared-binder slots.
    builtin_spec_with_defaults(
        "text",
        BuiltinKind::Text,
        &[
            "text",
            "url",
            "weight",
            "style",
            "decoration",
            "size",
            "case",
            "variant",
            "script",
            "color",
        ],
        &[1, 2, 3, 4, 5, 6, 7, 8, 9],
        2,
        true,
        BuiltinBodyPolicy::BindEvaluatedFirst,
    ),
    builtin_spec(
        "codespan",
        BuiltinKind::Codespan,
        &["text"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    // Pinned Primitives.kt: @Body content precedes optional block/ref.
    // Style/extension and inline math remain outside this bounded slice;
    // an indented raw block body may infer block:true.
    builtin_spec_with_defaults(
        "math",
        BuiltinKind::Math,
        &["content", "block", "ref"],
        &[1, 2],
        3,
        true,
        BuiltinBodyPolicy::BindRawFirst,
    ),
    builtin_spec(
        "keybinding",
        BuiltinKind::Keybinding,
        &["input"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "loremipsum",
        BuiltinKind::LoremIpsum,
        &[],
        0,
        false,
        BuiltinBodyPolicy::Reject,
    ),
    builtin_spec(
        "none",
        BuiltinKind::None,
        &[],
        0,
        false,
        BuiltinBodyPolicy::Reject,
    ),
    builtin_spec(
        "otherwise",
        BuiltinKind::Otherwise,
        &["value", "fallback"],
        2,
        false,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "isnone",
        BuiltinKind::IsNone,
        &["value"],
        1,
        false,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec_with_defaults(
        "islower",
        BuiltinKind::IsLower,
        &["a", "than", "orequals"],
        &[2],
        3,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec_with_defaults(
        "isgreater",
        BuiltinKind::IsGreater,
        &["a", "than", "orequals"],
        &[2],
        3,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "equals",
        BuiltinKind::Equals,
        &["a", "to"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "not",
        BuiltinKind::Not,
        &["value"],
        1,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "and",
        BuiltinKind::And,
        &["a", "b"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "or",
        BuiltinKind::Or,
        &["a", "b"],
        2,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec_with_defaults(
        "color",
        BuiltinKind::Color,
        &["base", "red", "green", "blue", "alpha"],
        &[0, 1, 2, 3, 4],
        5,
        true,
        BuiltinBodyPolicy::BindRaw,
    ),
    builtin_spec(
        "emptycollection",
        BuiltinKind::EmptyCollection,
        &[],
        0,
        false,
        BuiltinBodyPolicy::Reject,
    ),
    builtin_spec(
        "emptydictionary",
        BuiltinKind::EmptyDictionary,
        &[],
        0,
        false,
        BuiltinBodyPolicy::Reject,
    ),
];

#[cfg(test)]
pub(crate) fn regular_builtins() -> &'static [BuiltinSpec] {
    REGULAR_BUILTINS
}

pub(crate) fn lookup(name: &str) -> Option<&'static BuiltinSpec> {
    REGULAR_BUILTINS.iter().find(|builtin| builtin.name == name)
}

/// Returns the explicit slot metadata shared with the engine binder. The
/// regular builtin inventory remains the single owner of parameter names,
/// named-argument capability, and omission policy.
pub(crate) fn binding_parameters(builtin: &BuiltinSpec) -> Vec<ParameterMetadata<'static>> {
    builtin
        .signature
        .parameter_names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let parameter = if builtin.signature.defaulted_parameters.contains(&index) {
                ParameterMetadata::defaulted(name)
            } else {
                ParameterMetadata::required(name)
            };
            parameter
                .named(builtin.signature.allows_named)
                .positional(index < builtin.signature.max_positional)
        })
        .collect()
}

/// Evaluates one supported builtin without source or backend conversion.
#[cfg(test)]
pub(crate) fn evaluate(
    name: &str,
    positional_args: &[IrValue],
    named_args: &[arkst_ir::IrNamedArg],
    has_body: bool,
) -> Result<IrValue, BuiltinError> {
    let positional = positional_args
        .iter()
        .cloned()
        .map(RuntimeValue::dynamic_value)
        .collect::<Vec<_>>();
    let named = named_args
        .iter()
        .cloned()
        .map(|arg| RuntimeNamedArg {
            name: arg.name,
            name_span: arg.name_span,
            value: RuntimeValue::new(arg.value, ValueOrigin::Dynamic),
            span: arg.span,
        })
        .collect::<Vec<_>>();
    let builtin =
        lookup(name).ok_or_else(|| error(format!("`.{name}` has no builtin implementation")))?;
    evaluate_with_origins(builtin, &positional, &named, has_body)
}

/// Evaluates a builtin with the invocation-time DynamicValue distinction
/// preserved by the evaluator. The public-to-the-crate `evaluate` wrapper
/// above remains useful for focused builtin tests, where raw arguments model
/// Quarkdown's dynamic argument boundary.
#[cfg(test)]
pub(crate) fn evaluate_with_origins(
    builtin: &BuiltinSpec,
    positional_args: Arguments<'_>,
    named_args: NamedArguments<'_>,
    has_body: bool,
) -> Result<IrValue, BuiltinError> {
    evaluate_runtime_with_origins(builtin, positional_args, named_args, has_body)
        .map(RuntimeValue::into_ir_value)
}

#[cfg(test)]
fn evaluate_runtime_with_origins(
    builtin: &BuiltinSpec,
    positional_args: Arguments<'_>,
    named_args: NamedArguments<'_>,
    has_body: bool,
) -> Result<RuntimeValue, BuiltinError> {
    let parameters = binding_parameters(builtin);
    let fallback_span = SourceSpan::new(SourceId(0), 0, 0);
    let mut candidates = Vec::with_capacity(positional_args.len() + named_args.len());
    candidates.extend(
        positional_args
            .iter()
            .cloned()
            .map(|value| Candidate::Positional {
                value,
                span: fallback_span,
            }),
    );
    candidates.extend(named_args.iter().map(|argument| Candidate::Named {
        name: argument.name.clone(),
        name_span: argument.name_span,
        value: argument.value.clone(),
        span: argument.span,
    }));
    let body = has_body.then_some(Candidate::Positional {
        value: RuntimeValue::static_none(),
        span: fallback_span,
    });
    let plan = invocation_binder::plan(
        &parameters,
        &candidates,
        body.as_ref(),
        builtin.body_policy.binder_policy(),
        fallback_span,
    )
    .map_err(|failure| error(format!("`.{}` {}", builtin.name, failure.message)))?;
    let bound = plan
        .bind(&candidates, body.as_ref(), fallback_span)
        .map_err(|failure| error(format!("`.{}` {}", builtin.name, failure.message)))?;
    evaluate_bound(builtin, bound, fallback_span, has_body)
}

/// Evaluates a builtin after the engine-owned binder has selected every slot.
/// Native handlers receive only target-specific values; they do not perform
/// positional/named assignment or argument-count validation.
pub(crate) fn evaluate_bound(
    builtin: &BuiltinSpec,
    bound: BoundInvocation<RuntimeValue>,
    call_span: SourceSpan,
    is_block_call: bool,
) -> Result<RuntimeValue, BuiltinError> {
    let candidate_spans = bound
        .slots
        .iter()
        .map(|slot| match slot {
            BoundSlot::Explicit { span, .. } => Some(*span),
            BoundSlot::Omitted | BoundSlot::Defaulted => None,
        })
        .collect::<Vec<_>>();
    let parameter_spans = bound
        .parameters
        .iter()
        .map(|parameter| parameter.name_span)
        .collect::<Vec<_>>();
    let arguments = bound
        .slots
        .into_iter()
        .map(|slot| match slot {
            BoundSlot::Explicit { value, .. } => Some(value),
            BoundSlot::Omitted | BoundSlot::Defaulted => None,
        })
        .collect::<BoundArguments>();
    let result = match builtin.kind {
        BuiltinKind::Sum
        | BuiltinKind::Subtract
        | BuiltinKind::Multiply
        | BuiltinKind::Divide
        | BuiltinKind::Rem
        | BuiltinKind::Pow => evaluate_numeric(builtin, arguments),
        BuiltinKind::Abs | BuiltinKind::Negate | BuiltinKind::Sqrt | BuiltinKind::IsEven => {
            evaluate_unary_numeric(builtin, arguments)
        }
        BuiltinKind::Logn | BuiltinKind::Sin | BuiltinKind::Cos | BuiltinKind::Tan => {
            evaluate_transcendental(builtin, arguments)
        }
        BuiltinKind::Pi => evaluate_pi(builtin, arguments),
        BuiltinKind::Truncate => evaluate_truncate(builtin, arguments),
        BuiltinKind::Round => evaluate_round(builtin, arguments),
        BuiltinKind::String => evaluate_string(builtin, arguments),
        BuiltinKind::Concatenate => evaluate_concatenate(builtin, arguments),
        BuiltinKind::Uppercase | BuiltinKind::Lowercase | BuiltinKind::Capitalize => {
            evaluate_case(builtin, arguments)
        }
        BuiltinKind::IsEmpty | BuiltinKind::IsNotEmpty => evaluate_empty_check(builtin, arguments),
        BuiltinKind::StartsWith => evaluate_startswith(builtin, arguments),
        BuiltinKind::Plaintext => evaluate_plaintext(builtin, arguments),
        BuiltinKind::Text => evaluate_text(arguments, call_span),
        BuiltinKind::Codespan => evaluate_codespan(arguments, call_span),
        BuiltinKind::Math => evaluate_math(arguments, call_span, is_block_call),
        BuiltinKind::Keybinding => evaluate_keybinding(arguments, call_span),
        BuiltinKind::LoremIpsum => Ok(RuntimeValue::static_string(LOREM_IPSUM_TEXT.to_string())),
        BuiltinKind::None => evaluate_none(builtin, arguments),
        BuiltinKind::Otherwise => evaluate_otherwise(builtin, arguments),
        BuiltinKind::IsNone => evaluate_isnone(builtin, arguments),
        BuiltinKind::IsLower | BuiltinKind::IsGreater => evaluate_ordering(builtin, arguments),
        BuiltinKind::Equals => evaluate_equals(builtin, arguments),
        BuiltinKind::Not => evaluate_not(builtin, arguments),
        BuiltinKind::And | BuiltinKind::Or => evaluate_boolean_binary(builtin, arguments),
        BuiltinKind::Color => evaluate_color(arguments),
        BuiltinKind::EmptyCollection => Ok(RuntimeValue::static_collection(Vec::new())),
        BuiltinKind::EmptyDictionary => Ok(RuntimeValue::static_dictionary(Vec::new(), call_span)
            .expect("empty runtime dictionary invariant")),
    };
    result.map_err(|mut error| {
        if let Some(conversion) = error.conversion.as_mut() {
            let parameter_index = builtin
                .signature
                .parameter_names
                .iter()
                .position(|name| *name == conversion.parameter);
            conversion.candidate_span =
                parameter_index.and_then(|index| candidate_spans.get(index).copied().flatten());
            conversion.parameter_span =
                parameter_index.and_then(|index| parameter_spans.get(index).copied().flatten());
        }
        error
    })
}

fn static_result(value: RuntimeValue) -> Result<RuntimeValue, BuiltinError> {
    Ok(value)
}

fn evaluate_color(mut arguments: BoundArguments) -> Result<RuntimeValue, BuiltinError> {
    let base = arguments
        .remove(0)
        .map(|value| {
            value_conversion::convert_color_with_origin(&value).map_err(|cause| {
                conversion_error("`.color` `base` must be a Color".to_string(), "base", cause)
            })
        })
        .transpose()?
        .unwrap_or(IrColor {
            red: 0,
            green: 0,
            blue: 0,
            alpha: 1.0,
        });

    let red = color_channel(arguments.remove(0), "red", base.red)?;
    let green = color_channel(arguments.remove(0), "green", base.green)?;
    let blue = color_channel(arguments.remove(0), "blue", base.blue)?;
    let alpha = arguments
        .remove(0)
        .map(|value| numeric_argument(&value, "alpha").map(f64::from))
        .transpose()?
        .unwrap_or(base.alpha);
    if !(0.0..=1.0).contains(&alpha) {
        return Err(conversion_error(
            "`.color` `alpha` must be between 0 and 1".to_string(),
            "alpha",
            value_conversion::ConversionError::InvalidText {
                target: value_conversion::ConversionTarget::Number,
            },
        ));
    }

    static_result(RuntimeValue::static_color(IrColor {
        red,
        green,
        blue,
        alpha,
    }))
}

fn color_channel(
    argument: Option<RuntimeValue>,
    parameter: &str,
    default: u8,
) -> Result<u8, BuiltinError> {
    let Some(argument) = argument else {
        return Ok(default);
    };
    let value = integer_argument(&argument, parameter)?;
    u8::try_from(value).map_err(|_| {
        conversion_error(
            format!("`.color` `{parameter}` must be between 0 and 255"),
            parameter,
            value_conversion::ConversionError::InvalidText {
                target: value_conversion::ConversionTarget::Integer,
            },
        )
    })
}

fn evaluate_ordering(
    builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let name = builtin.name;

    let a = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires a first numeric argument")))?;
    let b = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires a `than` numeric argument")))?;
    let orequals = arguments
        .remove(0)
        .map(|value| boolean_argument(&value, "orequals"))
        .transpose()?
        .unwrap_or(false);
    let a = numeric_argument(&a, "a")?;
    let b = numeric_argument(&b, "than")?;
    let result = if builtin.kind == BuiltinKind::IsLower {
        if orequals {
            a <= b
        } else {
            a < b
        }
    } else if orequals {
        a >= b
    } else {
        a > b
    };
    static_result(RuntimeValue::static_boolean(result))
}

fn evaluate_equals(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let left = arguments
        .remove(0)
        .ok_or_else(|| error("`.equals` requires a first value argument".to_string()))?;
    let right = arguments
        .remove(0)
        .ok_or_else(|| error("`.equals` requires a `to` value argument".to_string()))?;
    static_result(RuntimeValue::static_boolean(values_equal(&left, &right)))
}

fn evaluate_not(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.not` requires exactly one boolean argument".to_string()))?;
    static_result(RuntimeValue::static_boolean(!boolean_argument(
        &value, "value",
    )?))
}

fn evaluate_boolean_binary(
    builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let left = arguments.remove(0).ok_or_else(|| {
        error(format!(
            "`.{}` requires a first boolean argument",
            builtin.name
        ))
    })?;
    let right = arguments.remove(0).ok_or_else(|| {
        error(format!(
            "`.{}` requires a second boolean argument",
            builtin.name
        ))
    })?;
    let left = boolean_argument(&left, "a")?;
    let right = boolean_argument(&right, "b")?;
    static_result(RuntimeValue::static_boolean(
        if builtin.kind == BuiltinKind::And {
            left && right
        } else {
            left || right
        },
    ))
}

fn evaluate_string(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.string` requires one value argument".to_string()))?;
    if value.is_unit() {
        return static_result(RuntimeValue::static_string("kotlin.Unit".to_string()));
    }
    let text = scalar_string_argument_result(&value, "value").map_err(|error| {
        error.with_message("`.string` requires a scalar value that can adapt to text".to_string())
    })?;
    static_result(RuntimeValue::static_string(text))
}

fn evaluate_concatenate(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let a = arguments
        .remove(0)
        .ok_or_else(|| error("`.concatenate` requires an `a` string argument".to_string()))?;
    let with = arguments
        .remove(0)
        .ok_or_else(|| error("`.concatenate` requires a `with` string argument".to_string()))?;
    let condition = arguments
        .remove(0)
        .map(|value| boolean_argument(&value, "if"))
        .transpose()?
        .unwrap_or(true);
    let a = scalar_string_argument_result(&a, "a").map_err(|error| {
        error.with_message("`.concatenate` argument `a` cannot adapt to text".to_string())
    })?;
    let with = scalar_string_argument_result(&with, "with").map_err(|error| {
        error.with_message("`.concatenate` argument `with` cannot adapt to text".to_string())
    })?;
    if condition {
        static_result(RuntimeValue::static_string(format!("{a}{with}")))
    } else {
        static_result(RuntimeValue::static_string(a))
    }
}

fn evaluate_empty_check(
    builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let name = builtin.name;
    let value = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires one string argument")))?;
    let text = scalar_string_argument_result(&value, "string").map_err(|error| {
        error.with_message(format!(
            "`.{name}` requires a scalar value that can adapt to text"
        ))
    })?;
    let is_empty = text.is_empty();
    static_result(RuntimeValue::static_boolean(
        if builtin.kind == BuiltinKind::IsEmpty {
            is_empty
        } else {
            !is_empty
        },
    ))
}

fn evaluate_startswith(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let string = arguments
        .remove(0)
        .ok_or_else(|| error("`.startswith` requires a `string` argument".to_string()))?;
    let prefix = arguments
        .remove(0)
        .ok_or_else(|| error("`.startswith` requires a `prefix` argument".to_string()))?;
    let ignorecase = arguments
        .remove(0)
        .map(|value| boolean_argument(&value, "ignorecase"))
        .transpose()?
        .unwrap_or(false);
    let string = scalar_string_argument_result(&string, "string").map_err(|error| {
        error.with_message("`.startswith` argument `string` cannot adapt to text".to_string())
    })?;
    let prefix = scalar_string_argument_result(&prefix, "prefix").map_err(|error| {
        error.with_message("`.startswith` argument `prefix` cannot adapt to text".to_string())
    })?;
    let result = if ignorecase {
        starts_with_ignore_case(&string, &prefix)
    } else {
        string.starts_with(&prefix)
    };
    static_result(RuntimeValue::static_boolean(result))
}

/// Reproduces the pinned JVM `String.startsWith(prefix, ignoreCase)` contract:
/// a prefix is compared one Unicode character at a time using the pinned
/// JVM's simple case relation. For valid UTF-8, this is equivalent to the
/// JVM's code-point-aware `regionMatches` path. In particular, this does not
/// apply full-string case conversion or Unicode normalization.
fn starts_with_ignore_case(string: &str, prefix: &str) -> bool {
    let mut string_characters = string.chars();
    for prefix_character in prefix.chars() {
        let Some(string_character) = string_characters.next() else {
            return false;
        };
        if !kotlin_char_equals(string_character, prefix_character) {
            return false;
        }
    }
    true
}

/// Kotlin/JVM's case-insensitive character comparison compares the simple
/// uppercase forms first, then the simple lowercase forms of those results.
fn kotlin_char_equals(left: char, right: char) -> bool {
    if left == right {
        return true;
    }

    let left_upper = simple_uppercase(left);
    let right_upper = simple_uppercase(right);
    left_upper == right_upper || simple_lowercase(left_upper) == simple_lowercase(right_upper)
}

/// Kotlin/JVM's `uppercaseChar` and `lowercaseChar` use Unicode's simple
/// mappings. These are kept separate from the full mappings used by the
/// string case operations: U+1F80, for example, has a two-scalar full
/// uppercase mapping but a one-scalar simple uppercase mapping.
fn simple_uppercase(character: char) -> char {
    unicode_simple_uppercase(character)
}

fn simple_lowercase(character: char) -> char {
    unicode_simple_lowercase(character)
}

/// Apply Kotlin's `Char.titlecase()` mapping, preserving the distinction from
/// uppercase and retaining all original trailing scalars at the caller.
fn unicode_titlecase(character: char) -> String {
    let uppercase = unicode_mapping_to_string(&unicode_full_uppercase(character))
        .filter(|mapping| !mapping.is_empty())
        .unwrap_or_else(|| character.to_string());
    if uppercase.chars().count() > 1 {
        // This is Kotlin's exact Char.titlecaseImpl exception for U+0149.
        // Its full uppercase mapping is "ʼN" and Kotlin preserves that
        // mapping instead of lowercasing the trailing N.
        if character == '\u{0149}' {
            return uppercase;
        }

        let mut result = String::new();
        if let Some(first) = uppercase.chars().next() {
            result.push(first);
            for character in uppercase.chars().skip(1) {
                result.push_str(
                    &unicode_mapping_to_string(&unicode_full_lowercase(character))
                        .filter(|mapping| !mapping.is_empty())
                        .unwrap_or_else(|| character.to_string()),
                );
            }
        }
        return result;
    }

    unicode_simple_titlecase_mapping(character)
        .unwrap_or(character)
        .to_string()
}

fn unicode_mapping_to_string(mapping: &[u32]) -> Option<String> {
    let mut result = String::new();
    for &codepoint in mapping {
        if codepoint == 0 {
            break;
        }
        result.push(char::from_u32(codepoint)?);
    }
    Some(result)
}

/// Kotlin/JVM's locale-invariant `String.lowercase()` (`toLowerCase(Locale.ROOT)`).
/// Unconditional mappings come from the pinned full-lowercase table. Greek
/// Final_Sigma uses the exact generated Locale.ROOT word boundaries from the
/// same pinned Temurin 25 runtime, so punctuation sequences are contextual.
pub(crate) fn canonical_lowercase(text: &str) -> String {
    let characters: Vec<_> = text.chars().collect();
    let boundaries = characters
        .contains(&'\u{03A3}')
        .then(|| crate::word_break::boundaries(&characters));
    let mut result = String::with_capacity(text.len());
    for (index, &character) in characters.iter().enumerate() {
        if character == '\u{03A3}'
            && is_final_sigma(
                &characters,
                index,
                boundaries
                    .as_deref()
                    .expect("sigma requires word boundaries"),
            )
        {
            result.push('\u{03C2}');
            continue;
        }
        match unicode_mapping_to_string(&unicode_full_lowercase(character)) {
            Some(mapping) if !mapping.is_empty() => result.push_str(&mapping),
            _ => result.push(character),
        }
    }
    result
}

fn is_final_sigma(characters: &[char], index: usize, boundaries: &[bool]) -> bool {
    debug_assert_eq!(boundaries.len(), characters.len() + 1);
    let mut cursor = index;
    let mut has_cased_before = false;
    while cursor > 0 && !boundaries[cursor] {
        cursor -= 1;
        if unicode_is_cased(characters[cursor]) {
            has_cased_before = true;
            break;
        }
    }
    if !has_cased_before {
        return false;
    }

    cursor = index + 1;
    while cursor < characters.len() && !boundaries[cursor] {
        if unicode_is_cased(characters[cursor]) {
            return false;
        }
        cursor += 1;
    }
    true
}

/// A callable inline code producer; the shared binder/converter owns the
/// String contract while this node reuses existing Markdown code lowering.
fn evaluate_codespan(
    mut arguments: BoundArguments,
    call_span: SourceSpan,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.codespan` requires a text argument".to_string()))?;
    let content = scalar_string_argument_result(&value, "text")?;
    static_result(RuntimeValue::static_content(vec![IrNode::Paragraph {
        content: vec![IrInline::Code {
            content,
            span: call_span,
        }],
        span: call_span,
    }]))
}

/// Bounded pinned-v2.5.1 `.math` block producer. The first String slot
/// uses shared source-backed conversion. An omitted or explicitly None block
/// option infers true from an indented body, following pinned nullable semantics;
/// inline math, TeX macros, references and styling remain
/// unsupported rather than approximated by Typst.
fn evaluate_math(
    mut arguments: BoundArguments,
    call_span: SourceSpan,
    is_block_call: bool,
) -> Result<RuntimeValue, BuiltinError> {
    let content = arguments
        .remove(0)
        .ok_or_else(|| error("`.math` requires TeX content".to_string()))?;
    let source = scalar_string_argument_result(&content, "content")?;
    let block = arguments.remove(0);
    match block.as_ref() {
        Some(value) if value.is_true_boolean() => {}
        None if is_block_call => {}
        Some(value) if is_block_call && value.is_none() => {}
        _ => {
            return Err(error(
                "`.math` requires block:true or an indented block body; inline math is unsupported"
                    .to_string(),
            ));
        }
    }
    if let Some(reference) = arguments.remove(0) {
        if !reference.is_none() {
            return Err(error(
                "`.math` ref indexing is not implemented in this bounded block slice".to_string(),
            ));
        }
    }

    // Typst and TeX math syntaxes are not identical. Admit only independently
    // shareable arithmetic identifier/operator syntax, never emit arbitrary
    // TeX commands or silently misrender them as Typst expressions.
    if source.trim().is_empty()
        || !source.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b' ' | b'+' | b'-' | b'=' | b'^' | b'_' | b'(' | b')')
        })
    {
        return Err(error(
            "`.math` requires nonempty, shared ASCII arithmetic syntax; TeX-only expressions are unsupported"
                .to_string(),
        ));
    }
    static_result(RuntimeValue::static_content(vec![IrNode::Math {
        source,
        display: true,
        span: call_span,
    }]))
}

/// Produce backend-neutral ordered key parts using the shared String binder.
fn evaluate_keybinding(
    mut arguments: BoundArguments,
    span: SourceSpan,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("keybinding requires input".to_string()))?;
    let input = scalar_string_argument_result(&value, "input")?;
    let parts = input
        .split(['+', ',', '-'])
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(|key| match key.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "mod" => IrKeybindingPart::PrimaryModifier,
            "ctrl" | "control" => IrKeybindingPart::CtrlModifier,
            "alt" | "option" => IrKeybindingPart::AltModifier,
            "shift" => IrKeybindingPart::ShiftModifier,
            "plus" => IrKeybindingPart::Key("+".to_string()),
            "comma" => IrKeybindingPart::Key(",".to_string()),
            "dash" | "minus" => IrKeybindingPart::Key("-".to_string()),
            "dot" | "period" => IrKeybindingPart::Key(".".to_string()),
            _ => {
                let mut chars = key.chars();
                let first = chars.next().unwrap_or_default();
                IrKeybindingPart::Key(format!("{}{}", first.to_uppercase(), chars.as_str()))
            }
        })
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return Err(error("keybinding requires at least one key".to_string()));
    }
    static_result(RuntimeValue::static_content(vec![IrNode::Paragraph {
        content: vec![IrInline::Keybinding { parts, span }],
        span,
    }]))
}

/// The default .text transform is visually transparent. Closed weight and
/// style subsets reuse Strong and Emphasis. The closed decoration domain uses
/// narrow Underline, Overline, and Strikethrough nodes without flattening
/// children. Other formatting dimensions remain unsupported.
/// The pinned `.text url` String input may be parsed as one Markdown
/// autolink. Preserve that exact URL without broadening scalar String
/// conversion to arbitrary formatted or linked content.
fn text_url_string_conversion(
    value: &RuntimeValue,
) -> Result<String, value_conversion::ConversionError> {
    scalar_string_conversion(value).or_else(|error| {
        let Some(nodes) = value.as_content_nodes() else {
            return Err(error);
        };
        let [IrNode::Paragraph { content, .. }] = nodes else {
            return Err(error);
        };
        let [IrInline::Link {
            content,
            destination,
            title: None,
            ..
        }] = content.as_slice()
        else {
            return Err(error);
        };
        let [IrInline::Text { content: label, .. }] = content.as_slice() else {
            return Err(error);
        };
        if label == destination {
            Ok(destination.clone())
        } else {
            Err(error)
        }
    })
}

fn wrap_text_decoration(
    content: &mut Vec<IrInline>,
    decoration: Option<IrTextDecoration>,
    span: SourceSpan,
) {
    let wrap = |content: &mut Vec<IrInline>,
                constructor: fn(Vec<IrInline>, SourceSpan) -> IrInline| {
        let original = std::mem::take(content);
        *content = vec![constructor(original, span)];
    };
    let underline = |content, span| IrInline::Underline { content, span };
    let overline = |content, span| IrInline::Overline { content, span };
    let strike = |content, span| IrInline::Strikethrough { content, span };

    match decoration {
        None => {}
        Some(IrTextDecoration::Underline) => wrap(content, underline),
        Some(IrTextDecoration::Overline) => wrap(content, overline),
        Some(IrTextDecoration::UnderOverline) => {
            wrap(content, overline);
            wrap(content, underline);
        }
        Some(IrTextDecoration::Strikethrough) => wrap(content, strike),
        Some(IrTextDecoration::All) => {
            wrap(content, strike);
            wrap(content, overline);
            wrap(content, underline);
        }
    }
}

fn evaluate_text(
    mut arguments: BoundArguments,
    call_span: SourceSpan,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.text` requires inline content".to_string()))?;
    let url = arguments
        .remove(0)
        .map(|value| match value.is_none() {
            true => Ok(None),
            false => {
                let url = text_url_string_conversion(&value).map_err(|cause| {
                    conversion_error(
                        "`.text` `url` must be a String or None".to_string(),
                        "url",
                        cause,
                    )
                })?;
                Ok(Some(url))
            }
        })
        .transpose()?
        .flatten();
    let bold = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(false);
            }
            let weight = scalar_string_argument_result(&value, "weight")?;
            value_conversion::parse_text_weight(&weight)
                .map(|weight| weight.is_some())
                .ok_or_else(|| error("`.text` weight must be normal, bold, or None".to_string()))
        })
        .transpose()?
        .unwrap_or(false);
    let italic = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(false);
            }
            let style = scalar_string_argument_result(&value, "style")?;
            value_conversion::parse_text_style(&style)
                .map(|style| style.is_some())
                .ok_or_else(|| error("`.text` style must be normal, italic, or None".to_string()))
        })
        .transpose()?
        .unwrap_or(false);
    let decoration = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(None);
            }
            let decoration = scalar_string_argument_result(&value, "decoration")?;
            value_conversion::parse_text_decoration(&decoration).ok_or_else(|| {
                error(
                    "`.text` decoration must be none, underline, overline, underoverline, strikethrough, all, or None"
                        .to_string(),
                )
            })
        })
        .transpose()?
        .flatten();
    let size = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(None);
            }
            let size = scalar_string_argument_result(&value, "size")?;
            value_conversion::parse_text_size(&size).ok_or_else(|| {
                error(
                    "`.text` size must be tiny, small, normal, medium, large, larger, huge, or None"
                        .to_string(),
                )
            })
        })
        .transpose()?
        .flatten();
    let text_case = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(None);
            }
            let text_case = scalar_string_argument_result(&value, "case")?;
            value_conversion::parse_text_case(&text_case).ok_or_else(|| {
                error(
                    "`.text` case must be none, uppercase, lowercase, capitalize, or None"
                        .to_string(),
                )
            })
        })
        .transpose()?
        .flatten();
    let variant = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(None);
            }
            let variant = scalar_string_argument_result(&value, "variant")?;
            value_conversion::parse_text_variant(&variant).ok_or_else(|| {
                error("`.text` variant must be normal, smallcaps, or None".to_string())
            })
        })
        .transpose()?
        .flatten();
    let script = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(None);
            }
            let script = scalar_string_argument_result(&value, "script")?;
            match script.to_ascii_lowercase().as_str() {
                "sub" => Ok(Some(IrTextScript::Subscript)),
                "sup" => Ok(Some(IrTextScript::Superscript)),
                _ => Err(error(
                    "`.text` script must be sub, sup, or None".to_string(),
                )),
            }
        })
        .transpose()?
        .flatten();
    let color = arguments
        .remove(0)
        .map(|value| {
            if value.is_none() {
                return Ok(None);
            }
            value_conversion::convert_color_with_origin(&value)
                .map(Some)
                .map_err(|cause| {
                    conversion_error(
                        "`.text` `color` must be a Color or None".to_string(),
                        "color",
                        cause,
                    )
                })
        })
        .transpose()?
        .flatten();
    let nodes = value.try_into_content_nodes().map_err(|_| {
        error("`.text` requires a single inline paragraph, not block content".to_string())
    })?;
    match nodes {
        nodes
            if url.is_none()
                && !bold
                && !italic
                && decoration.is_none()
                && size.is_none()
                && text_case.is_none()
                && variant.is_none()
                && script.is_none()
                && color.is_none()
                && nodes.is_empty() =>
        {
            Ok(RuntimeValue::static_content(nodes))
        }
        nodes if nodes.is_empty() => {
            // Upstream accepts an empty inline body, but the Typst/Link
            // projection of an empty display label is not proven here.
            Err(error(
                "`.text` URL requires nonempty inline content".to_string(),
            ))
        }
        mut nodes if matches!(nodes.as_slice(), [IrNode::Paragraph { .. }]) => {
            if let IrNode::Paragraph { content, .. } = &mut nodes[0] {
                if bold {
                    let original = std::mem::take(content);
                    *content = vec![IrInline::Strong {
                        content: original,
                        span: call_span,
                    }];
                }
                if italic {
                    let original = std::mem::take(content);
                    *content = vec![IrInline::Emphasis {
                        content: original,
                        span: call_span,
                    }];
                }
                wrap_text_decoration(content, decoration, call_span);
                if let Some(size) = size {
                    let original = std::mem::take(content);
                    *content = vec![IrInline::TextSize {
                        size,
                        content: original,
                        span: call_span,
                    }];
                }
                if let Some(case) = text_case {
                    let original = std::mem::take(content);
                    *content = vec![IrInline::TextCase {
                        case,
                        content: original,
                        span: call_span,
                    }];
                }
                if let Some(variant) = variant {
                    let original = std::mem::take(content);
                    *content = vec![IrInline::TextVariant {
                        variant,
                        content: original,
                        span: call_span,
                    }];
                }
                if let Some(script) = script {
                    let original = std::mem::take(content);
                    *content = vec![IrInline::TextScript {
                        script,
                        content: original,
                        span: call_span,
                    }];
                }
                if let Some(color) = color {
                    let original = std::mem::take(content);
                    *content = vec![IrInline::TextColor {
                        color,
                        content: original,
                        span: call_span,
                    }];
                }
            }
            if let Some(destination) = url {
                if let IrNode::Paragraph { content, .. } = &mut nodes[0] {
                    // v2.5.1 Text.kt uses text.children.toPlainText() only
                    // when url is explicitly specified but blank. Reuse
                    // the existing bounded inline projection: do not
                    // broaden regular String conversion or reparse Markdown.
                    let destination = if destination.trim().is_empty() {
                        let mut derived = String::new();
                        plain_text_from_inlines(content, &mut derived).ok_or_else(|| {
                            error("`.text` blank `url` has unsupported inline content".to_string())
                        })?;
                        if derived.is_empty() {
                            return Err(error(
                                "`.text` blank `url` requires nonempty derived text".to_string(),
                            ));
                        }
                        derived
                    } else {
                        destination
                    };
                    let children = std::mem::take(content);
                    *content = vec![IrInline::Link {
                        content: children,
                        destination,
                        title: None,
                        span: call_span,
                    }];
                }
            }
            Ok(RuntimeValue::static_content(nodes))
        }
        _ => Err(error(
            "`.text` requires a single inline paragraph, not block content".to_string(),
        )),
    }
}

fn evaluate_plaintext(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let content = arguments
        .remove(0)
        .ok_or_else(|| error("`.plaintext` requires one content argument".to_string()))?;
    let text = match content.as_content_nodes() {
        Some(nodes) => plain_text_from_content(nodes),
        None => content.plain_text_scalar(),
    }
    .ok_or_else(|| {
        error(
            "`.plaintext` requires already-parsed inline content or a supported scalar value"
                .to_string(),
        )
    })?;
    static_result(RuntimeValue::static_string(text))
}

fn numeric_argument(value: &RuntimeValue, parameter: &str) -> Result<f32, BuiltinError> {
    Ok(numeric_argument_value(value, parameter)? as f32)
}

fn numeric_argument_value(value: &RuntimeValue, parameter: &str) -> Result<f64, BuiltinError> {
    match value_conversion::convert_scalar_with_origin(value, ScalarTarget::Number) {
        Ok(ScalarValue::Number(number)) => Ok(number),
        Ok(_) => Err(conversion_error(
            format!("`{parameter}` must be numeric"),
            parameter,
            value_conversion::ConversionError::UnsupportedValue {
                target: value_conversion::ConversionTarget::Number,
            },
        )),
        Err(error) => Err(conversion_error(
            format!("`{parameter}` must be numeric"),
            parameter,
            error,
        )),
    }
}

fn boolean_argument(value: &RuntimeValue, parameter: &str) -> Result<bool, BuiltinError> {
    match value_conversion::convert_scalar_with_origin(value, ScalarTarget::Boolean) {
        Ok(ScalarValue::Boolean(value)) => Ok(value),
        Ok(_) => Err(conversion_error(
            format!("`{parameter}` must be boolean"),
            parameter,
            value_conversion::ConversionError::UnsupportedValue {
                target: value_conversion::ConversionTarget::Boolean,
            },
        )),
        Err(error) => Err(conversion_error(
            format!("`{parameter}` must be boolean"),
            parameter,
            error,
        )),
    }
}

fn values_equal(left: &RuntimeValue, right: &RuntimeValue) -> bool {
    if left.semantic_eq(right) {
        return true;
    }
    // Clean-room v2.5.1/v2.6 evidence shows Unit and None compare equal in
    // either direction even though Unit is not None (`.isnone(Unit)` is
    // false) and Unit does not compare equal to its "kotlin.Unit" String
    // projection. Keep this semantic equivalence separate from plain-text
    // fallback so conversion does not become value identity.
    if (left.is_unit() && right.is_none()) || (left.is_none() && right.is_unit()) {
        return true;
    }
    match (comparable_plain_text(left), comparable_plain_text(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Mirrors the public equality helper's plain-text fallback without turning
/// structured values into text for unrelated operations. Rich content is
/// projected only because upstream `.equals` explicitly compares its plain
/// text representation as a final equality branch.
fn comparable_plain_text(value: &RuntimeValue) -> Option<String> {
    if let Some(value) = value.equality_plain_text_scalar() {
        return Some(value);
    }
    let nodes = value.as_content_nodes()?;
    let mut text = String::new();
    for node in nodes {
        append_node_plain_text(node, &mut text)?;
    }
    Some(text)
}

fn append_node_plain_text(node: &IrNode, output: &mut String) -> Option<()> {
    match node {
        IrNode::Paragraph { content, .. } | IrNode::Heading { content, .. } => {
            for inline in content {
                append_inline_plain_text(inline, output)?;
            }
        }
        IrNode::Blockquote { content, .. } => {
            for child in content {
                append_node_plain_text(child, output)?;
            }
        }
        IrNode::UnorderedList { items, .. } | IrNode::OrderedList { items, .. } => {
            for item in items {
                for child in &item.nodes {
                    append_node_plain_text(child, output)?;
                }
            }
        }
        IrNode::Table { header, rows, .. } => {
            append_row_plain_text(header, output)?;
            for row in rows {
                append_row_plain_text(row, output)?;
            }
        }
        IrNode::CodeBlock { source, .. } => output.push_str(source),
        IrNode::FunctionCall { .. }
        | IrNode::ChainedFunctionCall { .. }
        | IrNode::FunctionDeclaration { .. }
        | IrNode::Component { .. }
        | IrNode::PageMarginContent { .. }
        | IrNode::RawHtml { .. }
        | IrNode::TargetSpecificContent { .. }
        | IrNode::ThematicBreak { .. }
        | IrNode::PageBreak { .. }
        | IrNode::Math { .. } => return None,
    }
    Some(())
}

fn append_row_plain_text(row: &arkst_ir::IrTableRow, output: &mut String) -> Option<()> {
    for cell in &row.cells {
        for inline in &cell.content {
            append_inline_plain_text(inline, output)?;
        }
    }
    Some(())
}

fn append_inline_plain_text(inline: &IrInline, output: &mut String) -> Option<()> {
    match inline {
        IrInline::Text { content, .. } | IrInline::Code { content, .. } => output.push_str(content),
        // v2.5.1 `NodeUtils.toPlainText()` omits both forms of whitespace.
        IrInline::Whitespace { .. } => {}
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
        | IrInline::Link { content, .. } => {
            for child in content {
                append_inline_plain_text(child, output)?;
            }
        }
        IrInline::SoftBreak { .. } | IrInline::HardBreak { .. } => output.push('\n'),
        IrInline::DirectiveCall { .. }
        | IrInline::ChainedDirectiveCall { .. }
        | IrInline::PageCounter { .. }
        | IrInline::PageNumberFormat { .. }
        | IrInline::PageNumberReset { .. }
        | IrInline::LastHeading { .. }
        | IrInline::Keybinding { .. }
        | IrInline::InlineCollapse { .. }
        | IrInline::RawHtml { .. }
        | IrInline::ExplicitError { .. }
        | IrInline::InvocationFailure { .. }
        | IrInline::TargetSpecificContent { .. } => return None,
        IrInline::Image { .. } => return None,
    }
    Some(())
}

/// Transitional IR-only plain-text projection retained for evaluator document
/// metadata paths. Public `.plaintext` evaluation must stay runtime-owned and
/// must not route through this helper.
pub(crate) fn plain_text_argument(value: &IrValue) -> Option<String> {
    match value {
        IrValue::Identifier(value) => Some(value.clone()),
        IrValue::Boolean(value) => Some(value.to_string()),
        IrValue::Number(value) => Some(value.to_string()),
        IrValue::Content(nodes) => plain_text_from_content(nodes),
        IrValue::String(_)
        | IrValue::Range(_)
        | IrValue::Collection(_)
        | IrValue::Pair(_)
        | IrValue::Dictionary(_)
        | IrValue::Callable(_)
        | IrValue::InlineBody(_)
        | IrValue::Size(_)
        | IrValue::Color(_)
        | IrValue::Enum(_)
        | IrValue::Component(_)
        | IrValue::Unit
        | IrValue::None => None,
    }
}

fn plain_text_from_content(nodes: &[IrNode]) -> Option<String> {
    let mut output = String::new();
    for node in nodes {
        let IrNode::Paragraph { content, .. } = node else {
            return None;
        };
        plain_text_from_inlines(content, &mut output)?;
    }
    Some(output)
}

fn plain_text_from_inlines(inlines: &[IrInline], output: &mut String) -> Option<()> {
    for inline in inlines {
        match inline {
            IrInline::Text { content, .. } | IrInline::Code { content, .. } => {
                output.push_str(content);
            }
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
            | IrInline::Link { content, .. } => plain_text_from_inlines(content, output)?,
            IrInline::SoftBreak { .. } => output.push('\n'),
            // v2.5.1 `NodeUtils.toPlainText()` does not emit hard-break text.
            IrInline::HardBreak { .. } | IrInline::Image { .. } | IrInline::Whitespace { .. } => {}
            IrInline::DirectiveCall { .. }
            | IrInline::ChainedDirectiveCall { .. }
            | IrInline::PageCounter { .. }
            | IrInline::PageNumberFormat { .. }
            | IrInline::PageNumberReset { .. }
            | IrInline::LastHeading { .. }
            | IrInline::Keybinding { .. }
            | IrInline::InlineCollapse { .. }
            | IrInline::RawHtml { .. }
            | IrInline::ExplicitError { .. }
            | IrInline::InvocationFailure { .. }
            | IrInline::TargetSpecificContent { .. } => {
                return None;
            }
        }
    }
    Some(())
}

/// Projects already-evaluated table-cell inline content through the same
/// bounded plain-text contract used by `.plaintext` and equality fallback.
///
/// Table computation consumes visible cell values, not their presentation
/// wrappers. Keeping this adapter here prevents a second, subtly different
/// inline-to-text implementation from growing in the evaluator.
pub(crate) fn table_cell_plain_text(inlines: &[IrInline]) -> Option<String> {
    let mut output = String::new();
    plain_text_from_inlines(inlines, &mut output)?;
    Some(output)
}

fn evaluate_otherwise(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.otherwise` requires a value argument".to_string()))?;
    let fallback = arguments
        .remove(0)
        .ok_or_else(|| error("`.otherwise` requires a fallback argument".to_string()))?;
    if value.is_none() {
        Ok(fallback)
    } else {
        Ok(value)
    }
}

fn evaluate_none(
    _builtin: &BuiltinSpec,
    _arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    static_result(RuntimeValue::static_none())
}

fn evaluate_isnone(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.isnone` requires one value argument".to_string()))?;
    static_result(RuntimeValue::static_boolean(value.is_none()))
}

fn evaluate_numeric(
    builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let name = builtin.name;
    let first = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires numeric arguments")))?;
    let second = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires numeric arguments")))?;
    let first = numeric_argument(&first, builtin.signature.parameter_names[0])
        .map_err(|error| error.with_message(format!("`.{name}` requires numeric arguments")))?;
    let second = numeric_argument(&second, builtin.signature.parameter_names[1])
        .map_err(|error| error.with_message(format!("`.{name}` requires numeric arguments")))?;

    let result = match builtin.kind {
        BuiltinKind::Sum => first + second,
        BuiltinKind::Subtract => first - second,
        BuiltinKind::Multiply => first * second,
        BuiltinKind::Divide => first / second,
        BuiltinKind::Rem => first % second,
        BuiltinKind::Pow => first.powi(kotlin_float_to_int(second)),
        _ => unreachable!("unrecognized binary numeric builtin: {name}"),
    };
    Ok(numeric_result(result))
}

fn evaluate_unary_numeric(
    builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let name = builtin.name;
    let value = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires one numeric argument")))?;
    let value = numeric_argument(&value, "x")
        .map_err(|error| error.with_message(format!("`.{name}` requires a numeric argument")))?;

    match builtin.kind {
        BuiltinKind::Abs => Ok(numeric_result(value.abs())),
        BuiltinKind::Negate => Ok(numeric_result(-value)),
        BuiltinKind::Sqrt => Ok(numeric_result(value.sqrt())),
        BuiltinKind::IsEven => static_result(RuntimeValue::static_boolean(
            kotlin_float_to_int(value) % 2 == 0,
        )),
        _ => Err(error(format!(
            "`.{name}` has no unary numeric implementation"
        ))),
    }
}

fn evaluate_transcendental(
    builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let name = builtin.name;
    let value = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires one numeric argument")))?;
    let value = numeric_argument(&value, "x")
        .map_err(|error| error.with_message(format!("`.{name}` requires a numeric argument")))?;
    Ok(numeric_result(deterministic_transcendental(
        builtin.kind,
        value,
    )))
}

fn evaluate_pi(
    _builtin: &BuiltinSpec,
    arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    debug_assert!(arguments.is_empty());

    // Quarkdown passes kotlin.math.PI as a Double to NumberValue. Keep this
    // binary64 constant separate from the Float result normalization used by
    // arithmetic and transcendental builtins.
    static_result(RuntimeValue::static_number(std::f64::consts::PI))
}

/// Reproduces the JVM observable boundary of Kotlin's Float overloads without
/// calling platform `std` math. Kotlin/JVM first adapts the argument to Float,
/// calls `java.lang.Math` on the widened binary64 value, and narrows the result
/// back to Float. `libm` is pinned and built with no default features so these
/// operations use its pure-Rust software implementations on native and WASM
/// targets rather than an OS libc/libm or a target-specific math intrinsic.
fn deterministic_transcendental(kind: BuiltinKind, value: f32) -> f32 {
    let value = f64::from(value);
    let result = match kind {
        BuiltinKind::Logn => libm::log(value),
        BuiltinKind::Sin => libm::sin(value),
        BuiltinKind::Cos => libm::cos(value),
        BuiltinKind::Tan => libm::tan(value),
        _ => unreachable!("unrecognized transcendental builtin"),
    };
    result as f32
}

fn evaluate_truncate(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.truncate` requires a numeric `x` argument".to_string()))?;
    let decimals = arguments
        .remove(0)
        .ok_or_else(|| error("`.truncate` requires an integer `decimals` argument".to_string()))?;
    let value = numeric_argument(&value, "x").map_err(|error| {
        error.with_message("`.truncate` requires a numeric `x` argument".to_string())
    })?;
    let decimals = integer_argument(&decimals, "decimals")?;
    if decimals < 0 {
        return Err(error(
            "`.truncate` requires non-negative `decimals`".to_string(),
        ));
    }

    // NumberValue turns every integral Float (including infinities after
    // Kotlin's clamped toInt conversion) into an Int before truncate sees it.
    // Keep that branch separate from the floating post-processing formula.
    if decimals == 0 || number_value_is_integral(value) {
        return static_result(RuntimeValue::static_number(f64::from(kotlin_float_to_int(
            value,
        ))));
    }

    // This deliberately follows Math.kt's observable boundaries:
    // x.toFloat() * (10.0.pow(decimals)) is Double arithmetic, the product is
    // converted with Double.toInt(), and the final division is Float.
    let multiplier = 10.0_f64.powi(decimals);
    let product = f64::from(value) * multiplier;
    let truncated = kotlin_double_to_int(product);
    let result = truncated as f32 / multiplier as f32;
    Ok(numeric_result(result))
}

fn evaluate_round(
    _builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let value = arguments
        .remove(0)
        .ok_or_else(|| error("`.round` requires one numeric argument".to_string()))?;
    let value = numeric_argument(&value, "x")
        .map_err(|error| error.with_message("`.round` requires a numeric argument".to_string()))?;
    static_result(RuntimeValue::static_number(f64::from(kotlin_round_to_int(
        value,
    ))))
}

/// Applies the `NumberValue` normalization visible at the upstream output
/// boundary: integral Float values become Int values, including Kotlin's
/// clamped conversions for infinities and out-of-range finite values.
fn numeric_result(value: f32) -> RuntimeValue {
    if value.is_nan() {
        return RuntimeValue::static_number(f64::NAN);
    }
    if value.ceil() == value.floor() {
        return RuntimeValue::static_number(f64::from(kotlin_float_to_int(value)));
    }
    RuntimeValue::static_number(f64::from(value))
}

/// Mirrors Kotlin `Float.toInt()`: truncate toward zero, map NaN to zero,
/// and clamp finite/infinite values to the signed Int range.
fn kotlin_float_to_int(value: f32) -> i32 {
    let value = f64::from(value);
    if value.is_nan() {
        0
    } else if value <= f64::from(i32::MIN) {
        i32::MIN
    } else if value >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        value.trunc() as i32
    }
}

/// Mirrors Kotlin `Double.toInt()` for the truncate multiplier product.
fn kotlin_double_to_int(value: f64) -> i32 {
    if value.is_nan() {
        0
    } else if value <= f64::from(i32::MIN) {
        i32::MIN
    } else if value >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        value.trunc() as i32
    }
}

/// NumberValue's normalization predicate, including its NaN/Infinity edges.
fn number_value_is_integral(value: f32) -> bool {
    value.ceil() == value.floor()
}

/// Strictly adapts the narrow `decimals: Int` parameter boundary.
///
/// Quarkdown accepts an integral numeric representation such as `2` or `2.0`
/// after the DynamicValue Number conversion and NumberValue normalization.
/// Static StringValue text and fractional NumberValue results are not silently
/// converted to an Int.
fn integer_argument(value: &RuntimeValue, parameter: &str) -> Result<i32, BuiltinError> {
    let number = match value_conversion::convert_scalar_with_origin(value, ScalarTarget::Number) {
        Ok(ScalarValue::Number(number)) => Some(number as f32),
        Ok(_) | Err(_) => None,
    };
    let Some(number) = number else {
        return Err(conversion_error(
            format!("`{parameter}` must be an integer"),
            parameter,
            value_conversion::ConversionError::UnsupportedValue {
                target: value_conversion::ConversionTarget::Integer,
            },
        ));
    };
    if !number_value_is_integral(number) {
        return Err(conversion_error(
            format!("`{parameter}` must be an integer"),
            parameter,
            value_conversion::ConversionError::InvalidText {
                target: value_conversion::ConversionTarget::Integer,
            },
        ));
    }
    Ok(kotlin_float_to_int(number))
}

/// Reproduces Kotlin's `kotlin.math.round(Float)` followed by `toInt()`.
/// Kotlin uses ties-to-even; Rust's default `round` is not used here.
fn kotlin_round_to_int(value: f32) -> i32 {
    if !value.is_finite() || number_value_is_integral(value) {
        return kotlin_float_to_int(value);
    }

    let lower = value.floor();
    let fraction = value - lower;
    let rounded = if fraction < 0.5 {
        lower
    } else if fraction > 0.5 || lower % 2.0 != 0.0 {
        lower + 1.0
    } else {
        lower
    };
    kotlin_float_to_int(rounded)
}

fn evaluate_case(
    builtin: &BuiltinSpec,
    mut arguments: BoundArguments,
) -> Result<RuntimeValue, BuiltinError> {
    let name = builtin.name;
    let value = arguments
        .remove(0)
        .ok_or_else(|| error(format!("`.{name}` requires one string argument")))?;
    let text = scalar_string_argument_result(&value, "string").map_err(|error| {
        error.with_message(format!(
            "`.{name}` requires a scalar value that can adapt to text"
        ))
    })?;
    let transformed = match builtin.kind {
        BuiltinKind::Uppercase => text.to_uppercase(),
        BuiltinKind::Lowercase => text.to_lowercase(),
        BuiltinKind::Capitalize => {
            let mut characters = text.chars();
            let Some(first) = characters.next() else {
                return static_result(RuntimeValue::static_string(text));
            };
            let mut result = if first.len_utf16() == 1 {
                unicode_titlecase(first)
            } else {
                // Kotlin's `replaceFirstChar` passes the leading UTF-16
                // surrogate to `Char.titlecase`, which leaves supplementary
                // input unchanged.
                first.to_string()
            };
            result.push_str(characters.as_str());
            result
        }
        _ => return Err(error(format!("`.{name}` has no case transformation"))),
    };
    static_result(RuntimeValue::static_string(transformed))
}

fn error(message: String) -> BuiltinError {
    BuiltinError {
        message,
        conversion: None,
    }
}

fn conversion_error(
    message: String,
    parameter: &str,
    error: value_conversion::ConversionError,
) -> BuiltinError {
    BuiltinError {
        message,
        conversion: Some(BuiltinConversionFailure {
            parameter: parameter.to_string(),
            error,
            candidate_span: None,
            parameter_span: None,
        }),
    }
}

/// Applies the context-free String conversion boundary used by scalar string
/// builtins. Rich content remains the separate `.plaintext`/native-content
/// path; it is not silently serialized or reparsed here.
pub(crate) fn scalar_string_conversion(
    value: &RuntimeValue,
) -> Result<String, value_conversion::ConversionError> {
    match value_conversion::convert_scalar_with_origin(value, ScalarTarget::String) {
        Ok(ScalarValue::String(value)) => Ok(value),
        Ok(_) => Err(value_conversion::ConversionError::UnsupportedValue {
            target: value_conversion::ConversionTarget::String,
        }),
        Err(error) => value
            .as_content_nodes()
            .and_then(plain_scalar_content_argument)
            .ok_or(error),
    }
}

/// Applies the independently evidenced Quarkdown logger `message: String`
/// conversion boundary without widening ordinary String consumers.
///
/// Clean-room v2.5.1/v2.6.0 evidence shows logger messages accept the normal
/// scalar/plain-content boundary plus Unit, None, all four Range endpoint
/// shapes, the recursively compositional Pair projection independently
/// observed by clean-room #395 across left/right/balanced nesting through
/// depth 4 (including Range/None members), and the observed flat ordered
/// Dictionary shape with string keys and scalar entry text/number values.
/// Clean-room #403 proves that only a Collection originating directly from a
/// Markdown list uses Markdown-list text, while #405 proves that projection is
/// source-spelling-sensitive. The evaluator therefore supplies the exact
/// source-backed String only for the independently evidenced direct-variable
/// provenance boundary; operation-generated Collections remain fail-closed.
pub(crate) fn logger_string_conversion(
    runtime: &RuntimeValue,
) -> Result<String, value_conversion::ConversionError> {
    match scalar_string_conversion(runtime) {
        Ok(value) => Ok(value),
        Err(error) => logger_structured_string_value(runtime)
            .or_else(|| {
                runtime
                    .as_content_nodes()
                    .and_then(|_| runtime.source_backed_markdown_text())
                    .map(ToOwned::to_owned)
            })
            .ok_or(error),
    }
}

fn logger_structured_string_value(value: &RuntimeValue) -> Option<String> {
    if value.is_unit() {
        return Some("kotlin.Unit".to_string());
    }
    if value.is_none() {
        return Some("None".to_string());
    }
    if let Some(range) = value.as_range_value() {
        return Some(logger_range_string(range));
    }
    if let Some((first, second)) = value.as_pair_values() {
        let first = logger_pair_member_string(first)?;
        let second = logger_pair_member_string(second)?;
        return Some(format!(
            "[DynamicValue(unwrappedValue={first}, evaluationContext=null), \
             DynamicValue(unwrappedValue={second}, evaluationContext=null)]"
        ));
    }
    if let Some(entries) = value.as_dictionary_entries() {
        let mut rendered = String::from("{");
        for (index, entry) in entries.iter().enumerate() {
            let (key, value) = entry.as_pair_values()?;
            let key = key.as_string()?;
            let value = logger_dictionary_entry_string(value)?;
            if index > 0 {
                rendered.push_str(", ");
            }
            rendered.push_str(key);
            rendered.push_str("=DynamicValue(unwrappedValue=");
            rendered.push_str(&value);
            rendered.push_str(", evaluationContext=null)");
        }
        rendered.push('}');
        return Some(rendered);
    }
    None
}

fn logger_range_string(range: &arkst_ir::IrRange) -> String {
    format!(
        "{}..{}",
        range
            .start
            .map_or_else(String::new, |value| value.to_string()),
        range
            .end
            .map_or_else(String::new, |value| value.to_string())
    )
}

fn logger_pair_member_string(value: &RuntimeValue) -> Option<String> {
    // #378/#390 establish the supported Pair leaves. Clean-room #395
    // independently confirms that Pair projection composes recursively
    // across left/right/balanced shapes through depth 4. Source-authored
    // recursion remains bounded by the evaluator's existing depth budget;
    // unrelated structured categories remain fail-closed.
    if let Some(value) = value.as_string().or_else(|| value.as_identifier()) {
        return Some(value.to_owned());
    }
    if value.is_none() {
        return Some("None".to_string());
    }
    if let Some(range) = value.as_range_value() {
        return Some(logger_range_string(range));
    }
    value
        .as_pair_values()
        .and_then(|_| logger_structured_string_value(value))
}

fn logger_dictionary_entry_string(value: &RuntimeValue) -> Option<String> {
    // #390 independently evidenced only the flat Markdown dictionary
    // shape with ordinary scalar entry text/number values. Arkst keeps
    // those entry values as one Paragraph-backed Content value, so
    // project only that exact internal representation here. Rich content,
    // nested structures, and typed values from other producers stay
    // fail-closed until separately evidenced.
    logger_dictionary_plain_entry_text(value.as_content_nodes()?)
}

fn logger_dictionary_plain_entry_text(nodes: &[IrNode]) -> Option<String> {
    let [IrNode::Paragraph { content, .. }] = nodes else {
        return None;
    };
    let mut rendered = String::new();
    for inline in content {
        match inline {
            IrInline::Text { content, .. } => rendered.push_str(content),
            _ => return None,
        }
    }
    Some(rendered)
}

fn scalar_string_argument_result(
    value: &RuntimeValue,
    parameter: &str,
) -> Result<String, BuiltinError> {
    scalar_string_conversion(value).map_err(|error| {
        conversion_error(
            format!("`{parameter}` cannot adapt to text"),
            parameter,
            error,
        )
    })
}

fn plain_scalar_content_argument(nodes: &[IrNode]) -> Option<String> {
    let mut text = String::new();
    for node in nodes {
        let IrNode::Paragraph { content, .. } = node else {
            return None;
        };
        for inline in content {
            let IrInline::Text { content, .. } = inline else {
                return None;
            };
            text.push_str(content);
        }
    }
    Some(text)
}

/// Applies the existing structural text boundary used by resource and native
/// content consumers. Plain paragraph content is adapted structurally; rich
/// content is not rendered or round-tripped through a backend. Scalar builtin
/// conversion uses [`scalar_string_conversion`] instead.
pub(crate) fn adapt_string_argument(value: &IrValue) -> Option<String> {
    match value {
        IrValue::String(text) | IrValue::Identifier(text) => Some(text.clone()),
        IrValue::Boolean(value) => Some(value.to_string()),
        IrValue::Number(value) => Some(value.to_string()),
        IrValue::Unit | IrValue::None => None,
        IrValue::Range(_)
        | IrValue::Collection(_)
        | IrValue::Pair(_)
        | IrValue::Dictionary(_)
        | IrValue::Callable(_)
        | IrValue::InlineBody(_)
        | IrValue::Size(_)
        | IrValue::Color(_)
        | IrValue::Enum(_)
        | IrValue::Component(_) => None,
        IrValue::Content(nodes) => plain_scalar_content_argument(nodes),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        canonical_lowercase, deterministic_transcendental, evaluate, evaluate_runtime_with_origins,
        evaluate_with_origins, logger_string_conversion, lookup, regular_builtins,
        simple_lowercase as unicode_simple_lowercase, simple_uppercase as unicode_simple_uppercase,
        unicode_titlecase, BuiltinBodyPolicy, PINNED_JVM_ARCHIVE_SHA256,
        PINNED_JVM_RUNTIME_VERSION, PINNED_JVM_UNICODE_VERSION, PINNED_JVM_VENDOR_VERSION,
        PINNED_JVM_VERSION, PINNED_ORACLE_OUTPUT_SHA256,
    };
    use crate::unicode_case::{
        full_lowercase as unicode_full_lowercase, full_uppercase as unicode_full_uppercase,
        simple_titlecase_mapping as unicode_simple_titlecase_mapping, CASED_RECORD_COUNT,
        ORACLE_OUTPUT_SHA256, REFERENCE_JVM_ARCHIVE_SHA256, REFERENCE_JVM_RUNTIME_VERSION,
        REFERENCE_JVM_VENDOR_VERSION, REFERENCE_JVM_VERSION, SCALAR_MAPPING_RECORD_COUNT,
        UNICODE_VERSION, UTF16_CHAR_RECORD_COUNT,
    };
    use crate::value_conversion::{RuntimeValue, ValueOrigin, ValueProvenance};
    use arkst_ir::{
        IrCallable, IrColor, IrDictionary, IrInline, IrNode, IrPair, IrRange, IrSize, IrSizeUnit,
        IrValue,
    };
    use arkst_source::{SourceId, SourceSpan};

    fn number(value: f64) -> IrValue {
        IrValue::Number(value)
    }

    fn named_arg(name: &str, value: IrValue) -> arkst_ir::IrNamedArg {
        arkst_ir::IrNamedArg {
            name: name.to_string(),
            name_span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 0),
            value,
            span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 0),
        }
    }

    #[test]
    fn logger_conversion_stays_runtime_owned_for_structured_values() {
        let span = SourceSpan::new(SourceId(23), 4, 12);
        let nested_pair = RuntimeValue::pair(
            RuntimeValue::static_value(IrValue::String("left".into())),
            RuntimeValue::pair(
                RuntimeValue::static_value(IrValue::None),
                RuntimeValue::static_value(IrValue::Range(IrRange {
                    start: Some(2),
                    end: None,
                    span,
                })),
                span,
                ValueOrigin::Dynamic,
            ),
            span,
            ValueOrigin::Dynamic,
        );
        assert_eq!(
            logger_string_conversion(&nested_pair)
                .expect("independently evidenced nested Pair should render"),
            "[DynamicValue(unwrappedValue=left, evaluationContext=null), \
             DynamicValue(unwrappedValue=[DynamicValue(unwrappedValue=None, evaluationContext=null), \
             DynamicValue(unwrappedValue=2.., evaluationContext=null)], evaluationContext=null)]"
        );

        let dictionary = RuntimeValue::dynamic_value(IrValue::Dictionary(IrDictionary {
            entries: vec![IrPair {
                first: Box::new(IrValue::String("amount".into())),
                second: Box::new(IrValue::Content(vec![IrNode::Paragraph {
                    content: vec![IrInline::Text {
                        content: "42".into(),
                        span,
                    }],
                    span,
                }])),
                span,
            }],
            span,
        }));
        assert_eq!(
            logger_string_conversion(&dictionary).expect("flat evidenced Dictionary should render"),
            "{amount=DynamicValue(unwrappedValue=42, evaluationContext=null)}"
        );

        let unsupported_pair = RuntimeValue::pair(
            RuntimeValue::static_value(IrValue::String("left".into())),
            RuntimeValue::static_value(IrValue::Number(2.0)),
            span,
            ValueOrigin::Dynamic,
        );
        assert!(logger_string_conversion(&unsupported_pair).is_err());
    }

    #[test]
    fn logger_source_backed_content_preserves_exact_spelling_only_with_provenance() {
        let span = SourceSpan::new(SourceId(29), 0, 8);
        let rich_content = IrValue::Content(vec![IrNode::Paragraph {
            content: vec![IrInline::Strong {
                content: vec![IrInline::Text {
                    content: "strong".into(),
                    span,
                }],
                span,
            }],
            span,
        }]);
        let source_backed = RuntimeValue::dynamic_value(rich_content.clone())
            .with_provenance(ValueProvenance::source_backed_markdown_text("**strong**"));
        assert_eq!(
            logger_string_conversion(&source_backed)
                .expect("source-backed rich Content should retain exact source spelling"),
            "**strong**"
        );

        let materialized = RuntimeValue::dynamic_value(rich_content);
        assert!(logger_string_conversion(&materialized).is_err());
    }

    #[test]
    fn otherwise_preserves_present_source_backed_runtime_value() {
        let span = SourceSpan::new(SourceId(7), 3, 11);
        let selected = RuntimeValue::dynamic_value(IrValue::Content(vec![IrNode::Paragraph {
            content: vec![IrInline::Text {
                content: "selected".into(),
                span,
            }],
            span,
        }]))
        .with_provenance(ValueProvenance::source_backed_markdown_text("selected"));
        let fallback = RuntimeValue::static_value(IrValue::String("unused".into()));

        let actual = evaluate_runtime_with_origins(
            lookup("otherwise").expect("otherwise builtin"),
            &[selected.clone(), fallback],
            &[],
            false,
        )
        .expect("present value should be selected");

        assert_eq!(actual, selected);
        assert_eq!(actual.origin, ValueOrigin::Dynamic);
        assert_eq!(actual.source_backed_markdown_text(), Some("selected"));
    }

    #[test]
    fn otherwise_preserves_fallback_collection_nested_runtime_evidence() {
        let span = SourceSpan::new(SourceId(9), 5, 10);
        let source_backed_child =
            RuntimeValue::dynamic_value(IrValue::Content(vec![IrNode::Paragraph {
                content: vec![IrInline::Text {
                    content: "child".into(),
                    span,
                }],
                span,
            }]))
            .with_provenance(ValueProvenance::source_backed_markdown_text("child"));
        let materialized_child = RuntimeValue::static_value(IrValue::Number(7.0));
        let fallback = RuntimeValue::collection(
            vec![source_backed_child.clone(), materialized_child.clone()],
            ValueOrigin::Dynamic,
        );

        let actual = evaluate_runtime_with_origins(
            lookup("otherwise").expect("otherwise builtin"),
            &[RuntimeValue::static_value(IrValue::None), fallback.clone()],
            &[],
            false,
        )
        .expect("None should select the supplied fallback");

        assert_eq!(actual, fallback);
        let children = actual
            .into_collection()
            .expect("fallback must remain a collection");
        assert_eq!(children, vec![source_backed_child, materialized_child]);
    }

    #[test]
    fn regular_inventory_is_unique_complete_and_round_trips() {
        let inventory = regular_builtins();
        assert!(!inventory.is_empty());
        let mut dispatch_kinds = Vec::new();

        for (index, builtin) in inventory.iter().enumerate() {
            assert_eq!(lookup(builtin.name), Some(builtin));
            assert!(
                builtin.signature.max_positional <= builtin.signature.parameter_names.len(),
                "{} exceeds declared parameter count",
                builtin.name
            );
            if builtin.name == "text" {
                assert_eq!(builtin.signature.max_positional, 2);
                assert_eq!(
                    builtin.signature.parameter_names,
                    &[
                        "text",
                        "url",
                        "weight",
                        "style",
                        "decoration",
                        "size",
                        "case",
                        "variant",
                        "script",
                        "color"
                    ]
                );
            } else {
                assert_eq!(
                    builtin.signature.max_positional,
                    builtin.signature.parameter_names.len(),
                    "{} unexpectedly declares named-only parameters",
                    builtin.name
                );
            }
            for (parameter_index, parameter) in builtin.signature.parameter_names.iter().enumerate()
            {
                assert!(
                    !builtin.signature.parameter_names[..parameter_index].contains(parameter),
                    "{}.{} is duplicated in its signature",
                    builtin.name,
                    parameter
                );
            }
            assert!(
                inventory[index + 1..]
                    .iter()
                    .all(|other| other.name != builtin.name),
                "{} is registered more than once",
                builtin.name
            );
            assert!(
                !dispatch_kinds.contains(&builtin.kind),
                "{} reuses another builtin dispatch identity",
                builtin.name
            );
            dispatch_kinds.push(builtin.kind);
        }
    }

    #[test]
    fn regular_body_fallback_policy_is_declared_per_signature() {
        for builtin in regular_builtins() {
            let expected = if builtin.name == "text" {
                BuiltinBodyPolicy::BindEvaluatedFirst
            } else if builtin.name == "math" {
                BuiltinBodyPolicy::BindRawFirst
            } else if builtin.name == "plaintext" {
                BuiltinBodyPolicy::BindEvaluatedContent
            } else if builtin.signature.parameter_names.is_empty() {
                BuiltinBodyPolicy::Reject
            } else {
                BuiltinBodyPolicy::BindRaw
            };
            assert_eq!(
                builtin.body_policy, expected,
                "unexpected body policy for .{}",
                builtin.name
            );
        }
    }

    #[test]
    fn numeric_surface_is_registered_and_preserves_typed_results() {
        for name in [
            "sum", "subtract", "multiply", "divide", "rem", "pow", "abs", "negate", "sqrt", "logn",
            "pi", "sin", "cos", "tan", "truncate", "round", "iseven",
        ] {
            assert_eq!(lookup(name).map(|builtin| builtin.name), Some(name));
        }

        assert_eq!(
            evaluate(
                "subtract",
                &[number(10.0)],
                &[named_arg("b", number(3.0))],
                false
            )
            .expect("named subtraction should evaluate"),
            number(7.0)
        );
        assert_eq!(
            evaluate(
                "multiply",
                &[number(-2.0)],
                &[named_arg("by", number(2.5))],
                false,
            )
            .expect("mixed multiplication should evaluate"),
            number(f64::from((-2.0_f32) * 2.5_f32))
        );
        assert_eq!(
            evaluate(
                "divide",
                &[],
                &[named_arg("a", number(7.0)), named_arg("by", number(2.0))],
                false,
            )
            .expect("named division should evaluate"),
            number(f64::from(3.5_f32))
        );
        assert_eq!(
            evaluate(
                "sum",
                &[IrValue::Identifier("10".into())],
                &[named_arg("b", IrValue::String("-2.5".into()))],
                false,
            )
            .expect("numeric scalar text should adapt"),
            number(f64::from(7.5_f32))
        );
        assert_eq!(
            evaluate(
                "abs",
                &[],
                &[named_arg("x", IrValue::String("-3.5".into()))],
                false,
            )
            .expect("numeric text should adapt for unary operations"),
            number(f64::from(3.5_f32))
        );
        assert_eq!(
            evaluate("negate", &[number(-2.5)], &[], false)
                .expect("negation should remain numeric"),
            number(f64::from(2.5_f32))
        );
        assert_eq!(
            evaluate("sqrt", &[number(9.0)], &[], false).expect("square root should evaluate"),
            number(3.0)
        );
        assert_eq!(
            evaluate("iseven", &[IrValue::Identifier("-4".into())], &[], false)
                .expect("evenness should return a typed boolean"),
            IrValue::Boolean(true)
        );
    }

    #[test]
    fn decimal_numeric_surface_matches_upstream_boundaries() {
        assert_eq!(
            evaluate("truncate", &[number(201.06194), number(2.0)], &[], false)
                .expect("positional decimals should bind"),
            number(f64::from(201.06_f32))
        );
        assert_eq!(
            evaluate(
                "truncate",
                &[number(201.06194)],
                &[named_arg("decimals", number(1.0))],
                false,
            )
            .expect("named decimals should bind"),
            number(201.0)
        );
        assert_eq!(
            evaluate("truncate", &[number(-1.29), number(1.0)], &[], false)
                .expect("negative truncation should use zero direction"),
            number(f64::from(-1.2_f32))
        );
        assert_eq!(
            evaluate("truncate", &[number(201.06194), number(0.0)], &[], false)
                .expect("zero decimals should use toInt"),
            number(201.0)
        );
        assert_eq!(
            evaluate("truncate", &[number(201.0), number(2.0)], &[], false)
                .expect("integral values should remain integral"),
            number(201.0)
        );
        assert_eq!(
            evaluate(
                "truncate",
                &[IrValue::String("-1.29".into()), number(1.0)],
                &[],
                false,
            )
            .expect("numeric text x should use the existing Number boundary"),
            number(f64::from(-1.2_f32))
        );
        assert_eq!(
            evaluate(
                "truncate",
                &[
                    evaluate("sum", &[number(100.0), number(1.06194)], &[], false)
                        .expect("nested numeric x should evaluate")
                ],
                &[named_arg("decimals", number(2.0))],
                false,
            )
            .expect("nested numeric result should bind as x"),
            number(f64::from(101.06_f32))
        );

        assert!(evaluate("truncate", &[number(1.0), number(1.5)], &[], false).is_err());
        assert!(evaluate("truncate", &[], &[], false).is_err());
        assert!(evaluate(
            "truncate",
            &[number(1.0), number(2.0), number(3.0)],
            &[],
            false,
        )
        .is_err());
        assert_eq!(
            evaluate(
                "truncate",
                &[number(1.0)],
                &[named_arg("decimals", IrValue::String("2".into()))],
                false,
            )
            .expect("dynamic String decimals should use Number conversion"),
            number(1.0)
        );
        assert_eq!(
            evaluate(
                "truncate",
                &[number(1.0)],
                &[named_arg("decimals", IrValue::String("2.0".into()))],
                false,
            )
            .expect("integral dynamic Float text should normalize to Int"),
            number(1.0)
        );
        assert!(evaluate(
            "truncate",
            &[number(1.0)],
            &[named_arg("decimals", IrValue::String("1.5".into()))],
            false,
        )
        .is_err());
        assert!(evaluate_with_origins(
            lookup("truncate").expect("truncate is in the regular inventory"),
            &[
                RuntimeValue::dynamic_value(number(1.0)),
                RuntimeValue::static_value(IrValue::String("2".into())),
            ],
            &[],
            false,
        )
        .is_err());
        assert!(evaluate("truncate", &[number(1.0), number(-1.0)], &[], false).is_err());
        assert!(evaluate("truncate", &[number(1.0), number(-1.5)], &[], false).is_err());
        assert!(evaluate("truncate", &[number(1.0), number(f64::NAN)], &[], false).is_err());
        assert_eq!(
            evaluate(
                "truncate",
                &[number(1.25), number(f64::INFINITY)],
                &[],
                false
            )
            .expect("infinite decimals should follow Int normalization"),
            number(0.0)
        );
        assert_eq!(
            evaluate(
                "truncate",
                &[number(1.25), number(f64::from(i32::MAX))],
                &[],
                false,
            )
            .expect("large decimals should not use a Arkst-only limit"),
            number(0.0)
        );
        assert!(evaluate(
            "truncate",
            &[number(1.0)],
            &[named_arg("unknown", number(2.0))],
            false
        )
        .is_err());
        assert!(evaluate(
            "truncate",
            &[number(1.0), number(2.0)],
            &[named_arg("x", number(3.0))],
            false
        )
        .is_err());
        assert!(evaluate("truncate", &[number(1.0), number(2.0)], &[], true).is_err());

        assert_eq!(
            evaluate("round", &[number(2.5)], &[], false).expect("2.5 should round"),
            number(2.0)
        );
        assert_eq!(
            evaluate("round", &[number(3.5)], &[], false).expect("3.5 should round"),
            number(4.0)
        );
        assert_eq!(
            evaluate("round", &[number(-2.5)], &[], false).expect("-2.5 should round"),
            number(-2.0)
        );
        assert_eq!(
            evaluate("round", &[number(-3.5)], &[], false).expect("-3.5 should round"),
            number(-4.0)
        );
        for (input, expected) in [(2.49, 2.0), (2.51, 3.0), (-2.49, -2.0), (-2.51, -3.0)] {
            assert_eq!(
                evaluate("round", &[number(input)], &[], false).expect("non-tie should round"),
                number(expected)
            );
        }
        assert_eq!(
            evaluate("round", &[], &[named_arg("x", number(2.5))], false)
                .expect("named x should bind"),
            number(2.0)
        );
        assert_eq!(
            evaluate("round", &[number(f64::NAN)], &[], false)
                .expect("NaN should follow Kotlin Float.toInt"),
            number(0.0)
        );
        assert_eq!(
            evaluate("round", &[number(f64::INFINITY)], &[], false)
                .expect("positive infinity should clamp"),
            number(f64::from(i32::MAX))
        );
        assert_eq!(
            evaluate("round", &[number(f64::NEG_INFINITY)], &[], false)
                .expect("negative infinity should clamp"),
            number(f64::from(i32::MIN))
        );
        assert_eq!(
            evaluate("round", &[number(1.0e30)], &[], false)
                .expect("large finite values should clamp"),
            number(f64::from(i32::MAX))
        );
        assert!(evaluate("round", &[IrValue::Boolean(true)], &[], false).is_err());
        assert!(evaluate("round", &[], &[], false).is_err());
        assert!(evaluate("round", &[number(1.0), number(2.0)], &[], false).is_err());
        assert!(evaluate(
            "round",
            &[number(1.0)],
            &[named_arg("x", number(2.0))],
            false
        )
        .is_err());
        assert!(evaluate(
            "round",
            &[number(1.0)],
            &[named_arg("unknown", number(2.0))],
            false
        )
        .is_err());
        assert!(evaluate("round", &[number(1.0)], &[], true).is_err());
    }

    #[test]
    fn transcendental_numeric_surface_matches_upstream_boundaries() {
        assert_eq!(
            evaluate("pi", &[], &[], false).expect("pi has zero arguments"),
            number(std::f64::consts::PI)
        );
        assert_eq!(
            evaluate("logn", &[number(1.0)], &[], false).expect("ln(1) should normalize to zero"),
            number(0.0)
        );
        assert_eq!(
            evaluate("sin", &[number(0.0)], &[], false).expect("sin(0) should normalize to zero"),
            number(0.0)
        );
        assert_eq!(
            evaluate("cos", &[number(0.0)], &[], false).expect("cos(0) should normalize to one"),
            number(1.0)
        );
        assert_eq!(
            evaluate("tan", &[number(0.0)], &[], false).expect("tan(0) should normalize to zero"),
            number(0.0)
        );
        assert_eq!(
            evaluate("cos", &[number(std::f64::consts::PI)], &[], false)
                .expect("cos(pi) should use the Float-adapted pi"),
            number(-1.0)
        );
        assert_eq!(
            evaluate(
                "cos",
                &[],
                &[named_arg("x", number(std::f64::consts::PI))],
                false,
            )
            .expect("named x should bind for cosine"),
            number(-1.0)
        );
        assert_eq!(
            evaluate(
                "logn",
                &[evaluate("sum", &[number(1.0), number(1.0)], &[], false)
                    .expect("nested arithmetic should produce a number")],
                &[],
                false,
            )
            .expect("nested numeric results should remain typed"),
            number(f64::from(libm::log(2.0_f64) as f32))
        );
        assert_eq!(
            evaluate("pi", &[], &[], false)
                .and_then(|value| evaluate("multiply", &[value, number(2.0)], &[], false))
                .and_then(|value| evaluate("cos", &[value], &[], false))
                .expect("pi::multiply {2}::cos should chain as typed values"),
            number(1.0)
        );
        assert_eq!(
            evaluate("sin", &[IrValue::String("1".into())], &[], false)
                .expect("numeric text should use numeric_argument"),
            number(f64::from(libm::sin(1.0_f64) as f32))
        );

        assert!(matches!(
            evaluate("logn", &[number(0.0)], &[], false),
            Ok(IrValue::Number(value)) if value == f64::from(i32::MIN)
        ));
        assert!(matches!(
            evaluate("logn", &[number(-1.0)], &[], false),
            Ok(IrValue::Number(value)) if value.is_nan()
        ));
        assert!(matches!(
            evaluate("sin", &[number(f64::INFINITY)], &[], false),
            Ok(IrValue::Number(value)) if value.is_nan()
        ));
        assert!(matches!(
            evaluate("cos", &[number(f64::NEG_INFINITY)], &[], false),
            Ok(IrValue::Number(value)) if value.is_nan()
        ));
        assert!(matches!(
            evaluate("tan", &[number(f64::NAN)], &[], false),
            Ok(IrValue::Number(value)) if value.is_nan()
        ));
    }

    #[test]
    fn deterministic_transcendental_math_has_stable_representative_bits() {
        for (name, input, expected_bits) in [
            ("logn", 2.0_f32, 0x3f31_7218),
            ("logn", f32::from_bits(0x402d_f854), 0x3f7f_ffff),
            ("sin", 1.0_f32, 0x3f57_6aa4),
            ("sin", f32::from_bits(0x4049_0fdb), 0xb3bb_bd2e),
            ("cos", 1.0_f32, 0x3f0a_5140),
            ("cos", f32::from_bits(0x4049_0fdb), 0xbf80_0000),
            ("tan", 1.0_f32, 0x3fc7_5923),
            ("tan", f32::from_bits(0x4049_0fdb), 0x33bb_bd2e),
        ] {
            assert_eq!(
                deterministic_transcendental(
                    lookup(name)
                        .expect("transcendental builtin is registered")
                        .kind,
                    input,
                )
                .to_bits(),
                expected_bits,
                "{name}({input:?}) changed"
            );
        }

        assert_eq!(
            deterministic_transcendental(lookup("sin").expect("sin is registered").kind, -0.0,)
                .to_bits(),
            (-0.0_f32).to_bits()
        );
        assert_eq!(
            deterministic_transcendental(lookup("tan").expect("tan is registered").kind, -0.0,)
                .to_bits(),
            (-0.0_f32).to_bits()
        );
        assert_eq!(
            deterministic_transcendental(lookup("cos").expect("cos is registered").kind, -0.0,)
                .to_bits(),
            1.0_f32.to_bits()
        );
        assert_eq!(
            deterministic_transcendental(lookup("logn").expect("logn is registered").kind, 0.0,)
                .to_bits(),
            f32::NEG_INFINITY.to_bits()
        );
        assert!(deterministic_transcendental(lookup("logn").unwrap().kind, -1.0).is_nan());
        assert!(deterministic_transcendental(lookup("sin").unwrap().kind, f32::INFINITY).is_nan());
    }

    #[test]
    fn numeric_arithmetic_matches_upstream_float_and_integer_boundaries() {
        assert_eq!(
            evaluate("subtract", &[number(-2.0), number(5.0)], &[], false)
                .expect("negative subtraction should evaluate"),
            number(-7.0)
        );
        assert_eq!(
            evaluate("divide", &[number(-7.0), number(2.0)], &[], false)
                .expect("negative division should evaluate"),
            number(f64::from(-3.5_f32))
        );
        assert!(matches!(
            evaluate("divide", &[number(1.0), number(0.0)], &[], false),
            Ok(IrValue::Number(value)) if value == f64::from(i32::MAX)
        ));
        assert!(matches!(
            evaluate("divide", &[number(0.0), number(0.0)], &[], false),
            Ok(IrValue::Number(value)) if value.is_nan()
        ));
        assert_eq!(
            evaluate("rem", &[number(-5.0), number(2.0)], &[], false)
                .expect("negative left remainder should evaluate"),
            number(-1.0)
        );
        assert_eq!(
            evaluate("rem", &[number(5.0), number(-2.0)], &[], false)
                .expect("negative right remainder should evaluate"),
            number(1.0)
        );
        assert!(matches!(
            evaluate("rem", &[number(1.5), number(0.0)], &[], false),
            Ok(IrValue::Number(value)) if value.is_nan()
        ));
        assert_eq!(
            evaluate(
                "pow",
                &[number(2.0)],
                &[named_arg("to", number(-2.0))],
                false
            )
            .expect("negative exponent should evaluate"),
            number(f64::from((2.0_f32).powi(-2)))
        );
        assert_eq!(
            evaluate(
                "pow",
                &[number(-2.0)],
                &[named_arg("to", number(0.5))],
                false
            )
            .expect("fractional exponent should truncate before pow"),
            number(1.0)
        );
        assert_eq!(
            evaluate(
                "pow",
                &[number(0.0)],
                &[named_arg("to", number(0.0))],
                false
            )
            .expect("zero exponent should use Kotlin Float.pow semantics"),
            number(1.0)
        );
        assert_eq!(
            evaluate("abs", &[number(-0.0)], &[], false).expect("absolute zero should evaluate"),
            number(0.0)
        );
        assert!(matches!(
            evaluate("negate", &[number(0.0)], &[], false),
            Ok(IrValue::Number(value)) if value == 0.0 && value.is_sign_positive()
        ));
        assert!(matches!(
            evaluate("sqrt", &[number(-1.0)], &[], false),
            Ok(IrValue::Number(value)) if value.is_nan()
        ));
        assert_eq!(
            evaluate("iseven", &[number(-3.9)], &[], false)
                .expect("non-integral values should truncate toward zero"),
            IrValue::Boolean(false)
        );
        assert_eq!(
            evaluate("iseven", &[number(-4.9)], &[], false)
                .expect("negative non-integral values should truncate toward zero"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate("iseven", &[number(f64::NAN)], &[], false)
                .expect("NaN should follow Kotlin Float.toInt"),
            IrValue::Boolean(true)
        );
    }

    #[test]
    fn numeric_builtins_share_argument_binding_and_fail_closed() {
        let binary = ["sum", "subtract", "multiply", "divide", "rem", "pow"];
        let unary = [
            "abs", "negate", "sqrt", "iseven", "logn", "sin", "cos", "tan",
        ];

        for name in binary {
            assert!(
                evaluate(name, &[number(1.0)], &[], false).is_err(),
                "{name} missing"
            );
            assert!(
                evaluate(name, &[number(1.0), number(2.0), number(3.0)], &[], false).is_err(),
                "{name} too many"
            );
            assert!(
                evaluate(
                    name,
                    &[number(1.0), number(2.0)],
                    &[named_arg("unknown", number(3.0))],
                    false
                )
                .is_err(),
                "{name} unknown named"
            );
            assert!(
                evaluate(
                    name,
                    &[number(1.0), number(2.0)],
                    &[named_arg("a", number(3.0))],
                    false
                )
                .is_err(),
                "{name} duplicate binding"
            );
            assert!(
                evaluate(name, &[IrValue::Boolean(true), number(2.0)], &[], false).is_err(),
                "{name} invalid conversion"
            );
            assert!(
                evaluate(name, &[number(1.0), number(2.0)], &[], true).is_err(),
                "{name} block body"
            );
        }

        for name in unary {
            assert!(evaluate(name, &[], &[], false).is_err(), "{name} missing");
            assert!(
                evaluate(name, &[number(1.0), number(2.0)], &[], false).is_err(),
                "{name} too many"
            );
            assert!(
                evaluate(
                    name,
                    &[number(1.0)],
                    &[named_arg("unknown", number(2.0))],
                    false
                )
                .is_err(),
                "{name} unknown named"
            );
            assert!(
                evaluate(name, &[number(1.0)], &[named_arg("x", number(2.0))], false).is_err(),
                "{name} duplicate binding"
            );
            assert!(
                evaluate(name, &[IrValue::Boolean(true)], &[], false).is_err(),
                "{name} invalid conversion"
            );
            assert!(
                evaluate(name, &[number(1.0)], &[], true).is_err(),
                "{name} block body"
            );
        }

        assert!(evaluate("pi", &[number(1.0)], &[], false).is_err());
        assert!(evaluate("pi", &[], &[named_arg("x", number(1.0))], false).is_err());
        assert!(evaluate("pi", &[], &[], true).is_err());
    }

    #[test]
    fn string_surface_is_registered_and_returns_typed_values() {
        for name in [
            "string",
            "concatenate",
            "uppercase",
            "lowercase",
            "capitalize",
            "isempty",
            "isnotempty",
            "startswith",
            "plaintext",
        ] {
            assert_eq!(lookup(name).map(|builtin| builtin.name), Some(name));
        }

        assert_eq!(
            evaluate("string", &[IrValue::String("  Hello  ".into())], &[], false,)
                .expect("quoted scalar should preserve inner whitespace"),
            IrValue::String("  Hello  ".into())
        );
        assert_eq!(
            evaluate("string", &[number(3.5)], &[], false).expect("number adapts to text"),
            IrValue::String("3.5".into())
        );
        assert_eq!(
            evaluate(
                "string",
                &[],
                &[named_arg("value", IrValue::Boolean(true))],
                false,
            )
            .expect("named string argument should bind"),
            IrValue::String("true".into())
        );

        assert_eq!(
            evaluate("string", &[IrValue::Unit], &[], false)
                .expect("Unit has an explicitly evidenced .string projection"),
            IrValue::String("kotlin.Unit".into())
        );
        for name in [
            "uppercase",
            "lowercase",
            "capitalize",
            "isempty",
            "isnotempty",
        ] {
            assert!(
                evaluate(name, &[IrValue::Unit], &[], false).is_err(),
                "{name} must not inherit the .string(Unit) exception"
            );
        }
        assert!(
            evaluate(
                "concatenate",
                &[IrValue::Unit, IrValue::String("x".into())],
                &[],
                false
            )
            .is_err(),
            "generic string-family conversion must reject Unit"
        );
    }

    #[test]
    fn plaintext_projects_evaluated_inline_structure() {
        let span = |start, end| SourceSpan::new(SourceId(0), start, end);
        let content = IrValue::Content(vec![IrNode::Paragraph {
            content: vec![
                IrInline::Text {
                    content: "one ".into(),
                    span: span(0, 4),
                },
                IrInline::Strong {
                    content: vec![IrInline::Emphasis {
                        content: vec![IrInline::Strikethrough {
                            content: vec![IrInline::Text {
                                content: "two".into(),
                                span: span(4, 7),
                            }],
                            span: span(4, 7),
                        }],
                        span: span(4, 7),
                    }],
                    span: span(4, 7),
                },
                IrInline::Text {
                    content: " ".into(),
                    span: span(7, 8),
                },
                IrInline::Code {
                    content: "cargo test".into(),
                    span: span(8, 20),
                },
                IrInline::Text {
                    content: " ".into(),
                    span: span(20, 21),
                },
                IrInline::Link {
                    content: vec![IrInline::Text {
                        content: "label".into(),
                        span: span(21, 26),
                    }],
                    destination: "https://example.com".into(),
                    title: None,
                    span: span(21, 50),
                },
                IrInline::SoftBreak { span: span(50, 51) },
                IrInline::Text {
                    content: "next".into(),
                    span: span(51, 55),
                },
                IrInline::HardBreak { span: span(55, 57) },
                IrInline::Image {
                    content: vec![IrInline::Text {
                        content: "alt must be skipped".into(),
                        span: span(57, 76),
                    }],
                    destination: "image.png".into(),
                    title: None,
                    span: span(57, 76),
                },
            ],
            span: span(0, 76),
        }]);

        assert_eq!(
            evaluate("plaintext", &[content], &[], false).expect("content projects"),
            IrValue::String("one two cargo test label\nnext".into())
        );
        assert_eq!(
            evaluate("plaintext", &[IrValue::Content(Vec::new())], &[], false,)
                .expect("empty content projects to an empty string"),
            IrValue::String(String::new())
        );
        assert_eq!(
            evaluate(
                "plaintext",
                &[IrValue::Identifier("hello".into())],
                &[],
                false
            )
            .expect("identifier scalar is supported"),
            IrValue::String("hello".into())
        );
    }

    #[test]
    fn plaintext_omits_dimensionless_and_dimensioned_whitespace() {
        let span = SourceSpan::new(SourceId(0), 0, 1);
        let dimensionless = IrValue::Content(vec![IrNode::Paragraph {
            content: vec![
                IrInline::Text {
                    content: "A".into(),
                    span,
                },
                IrInline::Whitespace {
                    width: None,
                    height: None,
                    span,
                },
                IrInline::Text {
                    content: "B".into(),
                    span,
                },
            ],
            span,
        }]);
        let dimensioned = IrValue::Content(vec![IrNode::Paragraph {
            content: vec![
                IrInline::Text {
                    content: "A".into(),
                    span,
                },
                IrInline::Whitespace {
                    width: Some(IrSize {
                        value: 2.0,
                        unit: IrSizeUnit::Cm,
                    }),
                    height: Some(IrSize {
                        value: 1.0,
                        unit: IrSizeUnit::Pt,
                    }),
                    span,
                },
                IrInline::Text {
                    content: "B".into(),
                    span,
                },
            ],
            span,
        }]);

        assert_eq!(
            evaluate("plaintext", &[dimensionless], &[], false)
                .expect("dimensionless whitespace should be omitted"),
            IrValue::String("AB".into())
        );
        assert_eq!(
            evaluate("plaintext", &[dimensioned], &[], false)
                .expect("dimensioned whitespace should be omitted"),
            IrValue::String("AB".into())
        );
    }

    #[test]
    fn plain_text_fallback_omits_whitespace_without_rejecting_dimensioned_form() {
        let span = SourceSpan::new(SourceId(0), 0, 1);
        let content = IrValue::Content(vec![IrNode::Paragraph {
            content: vec![
                IrInline::Text {
                    content: "A".into(),
                    span,
                },
                IrInline::Whitespace {
                    width: Some(IrSize {
                        value: 2.0,
                        unit: IrSizeUnit::Cm,
                    }),
                    height: None,
                    span,
                },
                IrInline::Text {
                    content: "B".into(),
                    span,
                },
            ],
            span,
        }]);

        assert_eq!(
            evaluate(
                "equals",
                &[content, IrValue::String("AB".into())],
                &[],
                false
            )
            .expect("dimensioned whitespace should not reject plain-text fallback"),
            IrValue::Boolean(true)
        );
    }

    #[test]
    fn plaintext_rejects_reparse_and_unsupported_values() {
        let span = SourceSpan::new(SourceId(0), 0, 1);
        let values = [
            IrValue::String("**not parsed**".into()),
            IrValue::None,
            IrValue::Collection(Vec::new()),
            IrValue::Range(IrRange {
                start: Some(1),
                end: Some(2),
                span,
            }),
            IrValue::Pair(IrPair {
                first: Box::new(IrValue::Identifier("a".into())),
                second: Box::new(IrValue::Identifier("b".into())),
                span,
            }),
            IrValue::Dictionary(IrDictionary {
                entries: Vec::new(),
                span,
            }),
            IrValue::Callable(IrCallable {
                parameters: None,
                body: Vec::new(),
                span,
                capture: None,
            }),
        ];

        for value in values {
            assert!(
                evaluate("plaintext", &[value], &[], false).is_err(),
                "unsupported value must fail closed"
            );
        }

        let unresolved = IrValue::Content(vec![IrNode::Paragraph {
            content: vec![IrInline::DirectiveCall {
                name: "unknown".into(),
                positional_args: Vec::new(),
                named_args: Vec::new(),
                ordered_args: None,
                body: None,
                span,
            }],
            span,
        }]);
        assert!(evaluate("plaintext", &[unresolved], &[], false).is_err());
        assert!(evaluate("plaintext", &[], &[], true).is_err());
    }

    #[test]
    fn plaintext_reuses_single_content_argument_binding() {
        let content = IrValue::Identifier("hello".into());
        assert!(evaluate("plaintext", &[], &[], false).is_err());
        assert!(evaluate("plaintext", &[content.clone(), content.clone()], &[], false).is_err());
        assert!(evaluate(
            "plaintext",
            std::slice::from_ref(&content),
            &[named_arg("unknown", content.clone())],
            false
        )
        .is_err());
        assert!(evaluate(
            "plaintext",
            std::slice::from_ref(&content),
            &[named_arg("content", content.clone())],
            false
        )
        .is_err());
        assert_eq!(
            evaluate(
                "plaintext",
                &[],
                &[named_arg("content", IrValue::Identifier("hello".into()))],
                false
            )
            .expect("named content should bind"),
            IrValue::String("hello".into())
        );
    }

    #[test]
    fn string_operations_bind_named_arguments_and_defaults() {
        assert_eq!(
            evaluate(
                "concatenate",
                &[IrValue::Identifier("abc".into())],
                &[named_arg("with", IrValue::Identifier("def".into()))],
                false,
            )
            .expect("named concatenate argument should bind"),
            IrValue::String("abcdef".into())
        );
        assert_eq!(
            evaluate(
                "concatenate",
                &[
                    IrValue::Identifier("abc".into()),
                    IrValue::Identifier("def".into()),
                    IrValue::Identifier("no".into()),
                ],
                &[],
                false,
            )
            .expect("boolean identifier should adapt at the invocation boundary"),
            IrValue::String("abc".into())
        );
        assert_eq!(
            evaluate(
                "startswith",
                &[
                    IrValue::String("Hello".into()),
                    IrValue::String("He".into())
                ],
                &[],
                false,
            )
            .expect("startswith should use a false default"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate(
                "startswith",
                &[
                    IrValue::String("Hello".into()),
                    IrValue::String("he".into()),
                ],
                &[named_arg("ignorecase", IrValue::Identifier("yes".into()))],
                false,
            )
            .expect("named ignorecase should bind"),
            IrValue::Boolean(true)
        );
    }

    #[test]
    fn string_case_and_empty_operations_cover_unicode_and_boundaries() {
        for name in ["uppercase", "lowercase"] {
            assert!(matches!(
                evaluate(
                    name,
                    &[],
                    &[named_arg("string", IrValue::Identifier("Hello".into()))],
                    false,
                ),
                Ok(IrValue::String(_))
            ));
        }
        assert_eq!(
            evaluate(
                "capitalize",
                &[IrValue::Identifier("hello, world!".into())],
                &[],
                false,
            )
            .expect("capitalize should adapt a scalar identifier"),
            IrValue::String("Hello, world!".into())
        );
        assert_eq!(
            evaluate("capitalize", &[IrValue::String(String::new())], &[], false)
                .expect("empty capitalization should succeed"),
            IrValue::String(String::new())
        );
        assert_eq!(
            evaluate("capitalize", &[IrValue::String("É".into())], &[], false)
                .expect("one-character capitalization should succeed"),
            IrValue::String("É".into())
        );
        assert_eq!(
            evaluate(
                "capitalize",
                &[IrValue::String("éclair".into())],
                &[],
                false
            )
            .expect("Unicode capitalization should succeed"),
            IrValue::String("Éclair".into())
        );
        for (input, expected) in [
            ("hello", "Hello"),
            ("Hello", "Hello"),
            ("ǳabc", "ǲabc"),
            ("ßabc", "Ssabc"),
            ("ﬀabc", "Ffabc"),
            ("ᾀabc", "Ἀιabc"),
            // Kotlin preserves this historical Char.titlecaseImpl exception
            // instead of lowercasing the trailing N of the full uppercase.
            ("ŉabc", "ʼNabc"),
            ("é—ßabc", "É—ßabc"),
            // `replaceFirstChar` receives a UTF-16 Char, so a supplementary
            // first character is unchanged by the pinned Kotlin contract.
            ("𐐨abc", "𐐨abc"),
            // U+A7D0/U+A7D1 are among the case mappings added after the former
            // JDK 17/Unicode 13 baseline and are now covered by the pinned
            // Temurin 25/Unicode 16 oracle.
            ("ꟑabc", "Ꟑabc"),
        ] {
            assert_eq!(
                evaluate("capitalize", &[IrValue::String(input.into())], &[], false)
                    .expect("titlecase capitalization should succeed"),
                IrValue::String(expected.into()),
                "capitalize({input:?})"
            );
        }
        assert_eq!(
            evaluate("isempty", &[IrValue::String(String::new())], &[], false)
                .expect("empty string should be accepted"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate("isnotempty", &[IrValue::String(" ".into())], &[], false)
                .expect("whitespace is not empty"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate("isempty", &[IrValue::String(" ".into())], &[], false)
                .expect("whitespace should not be trimmed"),
            IrValue::Boolean(false)
        );
        for value in ["", " ", "value", "값"] {
            let empty = evaluate("isempty", &[IrValue::String(value.to_string())], &[], false)
                .expect("isempty should evaluate");
            let not_empty = evaluate(
                "isnotempty",
                &[IrValue::String(value.to_string())],
                &[],
                false,
            )
            .expect("isnotempty should evaluate");
            assert_eq!(
                not_empty,
                IrValue::Boolean(!matches!(empty, IrValue::Boolean(true))),
                "predicate complement for {value:?}"
            );
        }
    }

    #[test]
    fn unicode_case_mapping_version_is_pinned_to_temurin_25_oracle() {
        assert_eq!(
            UNICODE_VERSION, PINNED_JVM_UNICODE_VERSION,
            "case mappings must stay on the pinned Temurin 25 Unicode version"
        );
        assert_eq!(
            REFERENCE_JVM_VERSION, PINNED_JVM_VERSION,
            "case mappings must stay on the pinned Temurin Java version"
        );
        assert_eq!(
            REFERENCE_JVM_RUNTIME_VERSION, PINNED_JVM_RUNTIME_VERSION,
            "case mappings must stay on the pinned Temurin runtime"
        );
        assert_eq!(
            REFERENCE_JVM_VENDOR_VERSION, PINNED_JVM_VENDOR_VERSION,
            "case mappings must stay on the pinned Temurin vendor build"
        );
        assert_eq!(REFERENCE_JVM_ARCHIVE_SHA256, PINNED_JVM_ARCHIVE_SHA256);
        assert_eq!(ORACLE_OUTPUT_SHA256, PINNED_ORACLE_OUTPUT_SHA256);
    }

    #[test]
    fn simple_case_mappings_are_not_inferred_from_full_mappings() {
        assert_eq!(unicode_simple_uppercase('\u{1F80}'), '\u{1F88}');
        assert_eq!(unicode_simple_lowercase('\u{1F88}'), '\u{1F80}');
        assert_eq!(
            unicode_full_uppercase('\u{1F80}'),
            [0x1F08, 0x0399, 0],
            "U+1F80 must retain its distinct full uppercase mapping"
        );
    }

    fn oracle_codepoint(value: &str) -> u32 {
        u32::from_str_radix(value, 16).expect("oracle code point should be hexadecimal")
    }

    fn oracle_mapping(value: &str) -> [u32; 3] {
        if value == "-" {
            return [0; 3];
        }
        let mut mapping = [0; 3];
        for (index, codepoint) in value.split(',').enumerate() {
            assert!(
                index < mapping.len(),
                "oracle mapping has more than three scalars"
            );
            mapping[index] = oracle_codepoint(codepoint);
        }
        mapping
    }

    fn decode_oracle_string(value: &str) -> String {
        if value == "-" {
            return String::new();
        }
        value
            .split(',')
            .map(oracle_codepoint)
            .map(|codepoint| char::from_u32(codepoint).expect("oracle output is Unicode"))
            .collect()
    }

    #[test]
    fn jdk25_oracle_matches_all_generated_case_mappings() {
        let Ok(path) = std::env::var("ARKST_JDK25_UNICODE_MAPS") else {
            return;
        };
        let maps = std::fs::read_to_string(path).expect("read transient JDK25 mapping oracle");
        let mut scalar_count = 0;
        let mut char_count = 0;
        let mut cased_count = 0;
        let mut bmp_capitalize_count = 0;
        for line in maps.lines() {
            let fields: Vec<_> = line.split('\t').collect();
            match fields.first().copied() {
                Some("SCALAR") => {
                    assert_eq!(fields.len(), 4, "malformed SCALAR oracle row: {line}");
                    let character = char::from_u32(oracle_codepoint(fields[1]))
                        .expect("SCALAR oracle input is a Unicode scalar");
                    assert_eq!(
                        unicode_simple_uppercase(character) as u32,
                        oracle_codepoint(fields[2]),
                        "simple uppercase mismatch for {line}"
                    );
                    assert_eq!(
                        unicode_simple_lowercase(character) as u32,
                        oracle_codepoint(fields[3]),
                        "simple lowercase mismatch for {line}"
                    );
                    scalar_count += 1;
                }
                Some("CHAR") => {
                    assert_eq!(fields.len(), 8, "malformed CHAR oracle row: {line}");
                    let code_unit = oracle_codepoint(fields[1]);
                    let Some(character) = char::from_u32(code_unit) else {
                        // Java's Char case mappings preserve every isolated
                        // UTF-16 surrogate. Rust chars cannot represent
                        // those rows, and replaceFirstChar bypasses a
                        // supplementary leading scalar after observing its
                        // high surrogate, so assert the exact identity
                        // invariant here instead of treating them as covered.
                        for field in &fields[2..8] {
                            assert_eq!(
                                *field, fields[1],
                                "isolated surrogate mapping changed for {line}"
                            );
                        }
                        char_count += 1;
                        continue;
                    };
                    assert_eq!(
                        unicode_simple_uppercase(character) as u32,
                        oracle_codepoint(fields[2]),
                        "simple UTF-16 uppercase mismatch for {line}"
                    );
                    assert_eq!(
                        unicode_simple_lowercase(character) as u32,
                        oracle_codepoint(fields[3]),
                        "simple UTF-16 lowercase mismatch for {line}"
                    );
                    assert_eq!(
                        unicode_simple_titlecase_mapping(character).unwrap_or(character) as u32,
                        oracle_codepoint(fields[4]),
                        "simple titlecase mismatch for {line}"
                    );
                    assert_eq!(
                        unicode_full_uppercase(character),
                        oracle_mapping(fields[5]),
                        "full uppercase mismatch for {line}"
                    );
                    assert_eq!(
                        unicode_full_lowercase(character),
                        oracle_mapping(fields[6]),
                        "full lowercase mismatch for {line}"
                    );
                    assert_eq!(
                        unicode_titlecase(character),
                        decode_oracle_string(fields[7]),
                        "final titlecase mismatch for {line}"
                    );

                    // Tie the public builtin itself to the external oracle
                    // for the complete valid BMP first-character domain,
                    // rather than relying only on helper-level assertions
                    // and a small hand-selected corpus.
                    let sentinel = '\u{E000}';
                    let mut input = character.to_string();
                    input.push(sentinel);
                    let mut expected = decode_oracle_string(fields[7]);
                    expected.push(sentinel);
                    let actual = evaluate("capitalize", &[IrValue::String(input)], &[], false)
                        .expect("capitalize should evaluate");
                    assert_eq!(
                        actual,
                        IrValue::String(expected),
                        "capitalize first-character mismatch for {line}"
                    );
                    bmp_capitalize_count += 1;
                    char_count += 1;
                }
                Some("CASED") => {
                    assert_eq!(fields.len(), 2, "malformed CASED oracle row: {line}");
                    let codepoint = oracle_codepoint(fields[1]);
                    let character =
                        char::from_u32(codepoint).expect("CASED oracle input is a Unicode scalar");
                    assert!(crate::unicode_case::is_cased(character));
                    cased_count += 1;
                }
                Some(kind) => panic!("unknown JDK25 oracle row type {kind}"),
                None => panic!("empty JDK25 oracle row"),
            }
        }
        assert_eq!(scalar_count, SCALAR_MAPPING_RECORD_COUNT);
        assert_eq!(char_count, UTF16_CHAR_RECORD_COUNT);
        assert_eq!(cased_count, CASED_RECORD_COUNT);
        assert_eq!(bmp_capitalize_count, 63488);
    }

    #[test]
    fn jdk25_oracle_matches_public_string_builtins() {
        let (Ok(corpus_path), Ok(output_path)) = (
            std::env::var("ARKST_JDK25_UNICODE_CORPUS"),
            std::env::var("ARKST_JDK25_UNICODE_CORPUS_OUTPUT"),
        ) else {
            return;
        };
        let corpus = std::fs::read_to_string(corpus_path).expect("read JDK25 corpus");
        let output_text =
            std::fs::read_to_string(output_path).expect("read transient JDK25 corpus oracle");
        let outputs: Vec<_> = output_text.lines().collect();
        let requests: Vec<_> = corpus
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .collect();
        assert_eq!(outputs.len(), requests.len(), "JDK25 corpus result count");

        for (request, output) in requests.into_iter().zip(outputs) {
            let fields: Vec<_> = request.split('\t').collect();
            let result_fields: Vec<_> = output.split('\t').collect();
            assert_eq!(
                result_fields.first(),
                fields.first(),
                "corpus operation: {request}"
            );
            match fields.first().copied() {
                Some("CAP") => {
                    assert_eq!(fields.len(), 2);
                    assert_eq!(result_fields.len(), 2);
                    let expected = IrValue::String(decode_oracle_string(result_fields[1]));
                    let actual = evaluate(
                        "capitalize",
                        &[IrValue::String(fields[1].to_string())],
                        &[],
                        false,
                    )
                    .expect("capitalize should evaluate");
                    assert_eq!(actual, expected, "capitalize({:?})", fields[1]);
                }
                Some("START") => {
                    assert_eq!(fields.len(), 3);
                    assert_eq!(result_fields.len(), 2);
                    let expected = IrValue::Boolean(result_fields[1] == "true");
                    let actual = evaluate(
                        "startswith",
                        &[
                            IrValue::String(fields[1].to_string()),
                            IrValue::String(fields[2].to_string()),
                        ],
                        &[named_arg("ignorecase", IrValue::Boolean(true))],
                        false,
                    )
                    .expect("startswith should evaluate");
                    assert_eq!(
                        actual, expected,
                        "startswith({:?}, {:?})",
                        fields[1], fields[2]
                    );
                }
                Some("LOWER") => {
                    assert_eq!(fields.len(), 2);
                    assert_eq!(result_fields.len(), 2);
                    assert_eq!(
                        canonical_lowercase(fields[1]),
                        decode_oracle_string(result_fields[1]),
                        "lowercase({:?})",
                        fields[1]
                    );
                }
                Some(kind) => panic!("unknown corpus operation {kind}"),
                None => panic!("empty corpus request"),
            }
        }
    }

    #[test]
    fn startswith_matches_kotlin_character_case_contract_without_normalization() {
        for (string, prefix, ignorecase, expected) in [
            ("Hello", "He", false, true),
            ("Hello", "he", false, false),
            ("Hello", "", false, true),
            ("Hello", "he", true, true),
            ("Hello", "Ho", true, false),
            ("Hello", "", true, true),
            ("Hi", "Hello", false, false),
            ("Hi", "HELLO", true, false),
            ("Σigma", "ς", true, true),
            ("Σιγμα", "ςΙ", true, true),
            // U+1F80 has distinct full and simple uppercase mappings. JVM
            // Character comparison uses the simple U+1F88 mapping.
            ("ᾀabc", "ᾈ", true, true),
            ("ſound", "S", true, true),
            ("İstanbul", "i", true, true),
            // The JVM's regionMatches path compares supplementary code points
            // with simple mappings, without full case-fold expansion.
            ("𐐀nicode", "𐐨", true, true),
            // Full case folding would match this, but Kotlin's character-wise
            // comparison does not expand ß to the two-character string "ss".
            ("ßeta", "ss", true, false),
            // Case comparison does not normalize a decomposed prefix to NFC.
            ("Éclair", "e\u{301}", true, false),
            // U+A7D0/U+A7D1 are case-paired in the pinned Unicode 16 oracle.
            ("ꟑabc", "Ꟑ", true, true),
        ] {
            assert_eq!(
                evaluate(
                    "startswith",
                    &[
                        IrValue::String(string.into()),
                        IrValue::String(prefix.into()),
                    ],
                    &[named_arg("ignorecase", IrValue::Boolean(ignorecase))],
                    false,
                )
                .expect("startswith should evaluate"),
                IrValue::Boolean(expected),
                "startswith({string:?}, {prefix:?}, ignorecase={ignorecase})"
            );
        }
    }

    #[test]
    fn string_operations_reject_unsupported_values_and_invalid_bindings() {
        for name in [
            "string",
            "uppercase",
            "lowercase",
            "capitalize",
            "isempty",
            "isnotempty",
            "startswith",
        ] {
            let arguments = if name == "startswith" {
                vec![IrValue::String("value".into()), IrValue::None]
            } else {
                vec![IrValue::None]
            };
            assert!(evaluate(name, &arguments, &[], false).is_err(), "{name}");
        }
        assert!(evaluate("string", &[IrValue::Collection(Vec::new())], &[], false).is_err());
        let rich_content = IrValue::Content(vec![IrNode::Paragraph {
            content: vec![IrInline::Strong {
                content: vec![IrInline::Text {
                    content: "rich".into(),
                    span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 4),
                }],
                span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 4),
            }],
            span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 4),
        }]);
        assert!(evaluate("string", &[rich_content], &[], false).is_err());
        assert!(evaluate(
            "concatenate",
            &[
                IrValue::Identifier("a".into()),
                IrValue::Identifier("b".into())
            ],
            &[named_arg("if", IrValue::Identifier("maybe".into()))],
            false,
        )
        .is_err());
        assert!(evaluate(
            "startswith",
            &[
                IrValue::String("Hello".into()),
                IrValue::String("he".into())
            ],
            &[named_arg("ignorecase", IrValue::Identifier("maybe".into()))],
            false,
        )
        .is_err());
        assert!(evaluate("capitalize", &[], &[], false).is_err());
        assert!(evaluate(
            "capitalize",
            &[IrValue::Identifier("a".into())],
            &[named_arg("string", IrValue::Identifier("b".into()))],
            false,
        )
        .is_err());
        assert!(evaluate("isnotempty", &[IrValue::Identifier("a".into())], &[], true,).is_err());
        assert!(evaluate(
            "concatenate",
            &[
                IrValue::Identifier("a".into()),
                IrValue::Identifier("b".into())
            ],
            &[named_arg("unknown", IrValue::Identifier("c".into()))],
            false,
        )
        .is_err());
        assert!(evaluate(
            "concatenate",
            &[
                IrValue::Identifier("a".into()),
                IrValue::Identifier("b".into())
            ],
            &[named_arg("a", IrValue::Identifier("c".into()))],
            false,
        )
        .is_err());
        assert!(evaluate(
            "startswith",
            &[IrValue::String("a".into()), IrValue::String("b".into())],
            &[named_arg("ignorecase", IrValue::Boolean(false))],
            true,
        )
        .is_err());
    }

    #[test]
    fn logical_surface_is_registered_and_evaluates_typed_results() {
        for name in ["islower", "isgreater", "equals", "not", "and", "or"] {
            assert_eq!(lookup(name).map(|builtin| builtin.name), Some(name));
        }

        assert_eq!(
            evaluate(
                "islower",
                &[number(2.0)],
                &[arkst_ir::IrNamedArg {
                    name: "than".into(),
                    name_span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 0),
                    value: number(3.0),
                    span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 0),
                }],
                false,
            )
            .expect("comparison should evaluate"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate(
                "isgreater",
                &[number(3.0), number(3.0), IrValue::Boolean(true)],
                &[],
                false
            )
            .expect("inclusive comparison should evaluate"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate("not", &[IrValue::Identifier("yes".into())], &[], false)
                .expect("boolean negation should evaluate"),
            IrValue::Boolean(false)
        );
        for (name, left, right, expected) in [
            ("and", true, true, true),
            ("and", true, false, false),
            ("and", false, true, false),
            ("or", false, false, false),
            ("or", false, true, true),
            ("or", true, false, true),
        ] {
            assert_eq!(
                evaluate(
                    name,
                    &[IrValue::Boolean(left), IrValue::Boolean(right)],
                    &[],
                    false,
                )
                .expect("binary boolean operation should evaluate"),
                IrValue::Boolean(expected),
                "{name}({left}, {right})",
            );
        }
    }

    #[test]
    fn equality_preserves_types_and_uses_upstream_plain_text_fallback() {
        assert_eq!(
            evaluate(
                "equals",
                &[number(2.0), IrValue::String("2".into())],
                &[],
                false
            )
            .expect("numeric text equality should evaluate"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate(
                "equals",
                &[
                    IrValue::Content(vec![IrNode::Paragraph {
                        content: vec![IrInline::Strong {
                            content: vec![IrInline::Text {
                                content: "same".into(),
                                span: arkst_source::SourceSpan::new(
                                    arkst_source::SourceId(0),
                                    0,
                                    4,
                                ),
                            }],
                            span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 4,),
                        }],
                        span: arkst_source::SourceSpan::new(arkst_source::SourceId(0), 0, 4),
                    }]),
                    IrValue::String("same".into()),
                ],
                &[],
                false,
            )
            .expect("rich plain-text equality should evaluate"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate(
                "equals",
                &[IrValue::Boolean(true), IrValue::String("true".into())],
                &[],
                false,
            )
            .expect("typed equality should evaluate"),
            IrValue::Boolean(false)
        );
    }

    #[test]
    fn equality_ignores_runtime_metadata_and_preserves_unit_none_exception() {
        let span = SourceSpan::new(SourceId(19), 2, 8);
        let left = RuntimeValue::pair(
            RuntimeValue::dynamic_value(number(7.0))
                .with_provenance(ValueProvenance::source_backed_markdown_text("7")),
            RuntimeValue::static_value(IrValue::String("same".into())),
            span,
            ValueOrigin::Dynamic,
        );
        let right = RuntimeValue::pair(
            RuntimeValue::static_value(number(7.0)),
            RuntimeValue::dynamic_value(IrValue::String("same".into()))
                .with_provenance(ValueProvenance::source_backed_markdown_text("same")),
            span,
            ValueOrigin::Static,
        );
        let actual = evaluate_runtime_with_origins(
            lookup("equals").expect("equals builtin"),
            &[left, right],
            &[],
            false,
        )
        .expect("runtime metadata-neutral equality should evaluate");
        assert_eq!(actual, IrValue::Boolean(true));

        assert_eq!(
            evaluate("equals", &[IrValue::Unit, IrValue::None], &[], false)
                .expect("Unit/None equality should evaluate"),
            IrValue::Boolean(true)
        );
        assert_eq!(
            evaluate("equals", &[IrValue::None, IrValue::Unit], &[], false)
                .expect("None/Unit equality should evaluate"),
            IrValue::Boolean(true)
        );
    }

    #[test]
    fn logical_builtins_reject_invalid_values_and_duplicate_bindings() {
        assert!(evaluate("not", &[number(1.0)], &[], false).is_err());
        assert!(evaluate(
            "islower",
            &[number(1.0), IrValue::Boolean(true)],
            &[],
            false
        )
        .is_err());
        assert!(evaluate("equals", &[number(1.0)], &[], false).is_err());
        assert!(evaluate("equals", &[number(1.0), number(1.0)], &[], true).is_err());
        assert!(evaluate("and", &[IrValue::Boolean(true), number(1.0)], &[], false).is_err());
        assert!(evaluate("or", &[number(1.0), IrValue::Boolean(false)], &[], false).is_err());
        assert!(evaluate("and", &[IrValue::Boolean(true)], &[], false).is_err());
        assert!(evaluate(
            "or",
            &[IrValue::Boolean(false), IrValue::Boolean(true)],
            &[],
            true,
        )
        .is_err());
    }

    #[test]
    fn color_factory_is_registered_typed_derived_and_range_checked() {
        let spec = lookup("color").expect("color builtin");
        assert_eq!(
            spec.signature.parameter_names,
            &["base", "red", "green", "blue", "alpha"]
        );
        assert_eq!(spec.signature.defaulted_parameters, &[0, 1, 2, 3, 4]);
        assert_eq!(spec.signature.max_positional, 5);
        assert_eq!(spec.body_policy, BuiltinBodyPolicy::BindRaw);

        assert_eq!(
            evaluate("color", &[], &[], false).expect("default color"),
            IrValue::Color(IrColor {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 1.0,
            })
        );

        let base = IrColor {
            red: 10,
            green: 20,
            blue: 30,
            alpha: 0.75,
        };
        assert_eq!(
            evaluate(
                "color",
                &[IrValue::Color(base)],
                &[
                    named_arg("red", number(99.0)),
                    named_arg("alpha", number(0.4)),
                ],
                false,
            )
            .expect("derived color"),
            IrValue::Color(IrColor {
                red: 99,
                green: 20,
                blue: 30,
                alpha: f64::from(0.4_f32),
            })
        );

        for (name, value) in [
            ("red", number(-1.0)),
            ("green", number(256.0)),
            ("blue", number(1.5)),
            ("alpha", number(f64::NAN)),
            ("alpha", number(1.01)),
        ] {
            assert!(
                evaluate("color", &[], &[named_arg(name, value)], false).is_err(),
                "invalid {name} must fail"
            );
        }
    }

    #[test]
    fn empty_factories_are_registered_typed_and_body_rejecting() {
        assert_eq!(
            evaluate("emptycollection", &[], &[], false).expect("empty collection should evaluate"),
            IrValue::Collection(Vec::new())
        );
        assert!(matches!(
            evaluate("emptydictionary", &[], &[], false),
            Ok(IrValue::Dictionary(IrDictionary { entries, .. })) if entries.is_empty()
        ));

        for name in ["emptycollection", "emptydictionary"] {
            assert_eq!(lookup(name).map(|builtin| builtin.name), Some(name));
            assert!(evaluate(name, &[IrValue::String("extra".into())], &[], false).is_err());
            assert!(evaluate(name, &[], &[], true).is_err());
        }
    }
}
