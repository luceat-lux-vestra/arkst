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
use fancy_regex::{Regex, RegexBuilder};

pub(super) const MATCH_RECOVERY_HINT: &str =
    "The related invocation span identifies the failed `.match` output site.";

enum Replacement {
    Literal(Vec<IrInline>),
    Callback(RuntimeCallable),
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
        plan: Option<&BindingPlan>,
        first_origin: Option<ValueOrigin>,
        implicit_argument: Option<&RuntimeValue>,
    ) -> CallOutcome {
        match self.evaluate_regex_match_value(
            ordered, positional, named, body, lambda_parameters, span, diagnostics, context,
            plan, first_origin, implicit_argument,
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
        plan: Option<&BindingPlan>,
        first_origin: Option<ValueOrigin>,
        implicit_argument: Option<&RuntimeValue>,
    ) -> Result<RuntimeValue, CallOutcome> {
        let plan = plan.ok_or(CallOutcome::Failed)?;
        let candidates =
            argument_candidates(ordered, positional, named, *span, context, first_origin, implicit_argument)?;
        let replacement_index = plan.candidate_index(2);
        let mut evaluated = Vec::with_capacity(candidates.len());
        for (index, candidate) in candidates.into_iter().enumerate() {
            let mut evaluate = |value, candidate_span| {
                if replacement_index == Some(index) {
                    self.evaluate_match_replacement_candidate(value, candidate_span, diagnostics, context)
                } else {
                    self.evaluate_argument_candidate(&value, &candidate_span, diagnostics, context)
                }
            };
            evaluated.push(match candidate {
                Candidate::Positional { value, span } => Candidate::Positional {
                    value: evaluate(value, span)?,
                    span,
                },
                Candidate::Named { name, name_span, value, span } => Candidate::Named {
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
                    nodes, lambda_parameters, body_span, diagnostics, context,
                )?,
                CallBody::Inline(inlines) => {
                    let IrValue::Content(nodes) = dictionary_inline_value(inlines.to_vec(), body_span) else {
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
        let bound = plan.bind(&evaluated, body_candidate.as_ref(), *span).map_err(|error| {
            diagnostics.push(binding_diagnostic_with_code(error, "E3001"));
            CallOutcome::Failed
        })?;
        let [BoundSlot::Explicit { value: content, span: content_span },
             BoundSlot::Explicit { value: pattern, span: pattern_span },
             BoundSlot::Explicit { value: replacement, span: replacement_span }] =
            <[BoundSlot<RuntimeValue>; 3]>::try_from(bound.slots).map_err(|_| CallOutcome::Failed)?
        else {
            return Err(CallOutcome::Failed);
        };

        let pattern = builtins::scalar_string_conversion(&pattern).map_err(|error| {
            diagnostics.push(super::conversion_failure_diagnostic(
                value_conversion::ConversionFailure::new(
                    error, Some(pattern_span), Some("pattern"), bound.parameters[1].name_span, *span,
                ),
                Some("`.match` pattern"),
            ));
            CallOutcome::Failed
        })?;
        let unchanged_provenance = content.is_content()
            .then(|| (content.origin, content.provenance().clone()));
        let unchanged = |nodes| match unchanged_provenance {
            Some((origin, provenance)) => RuntimeValue::content(nodes, origin).with_provenance(provenance),
            None => RuntimeValue::static_content(nodes),
        };
        let mut content = self.match_inline_content(content, content_span, "content", diagnostics)?;
        if pattern.is_empty() {
            return Ok(unchanged(content));
        }
        let regex = RegexBuilder::new(&pattern).backtrack_limit(100_000).build().map_err(|error| {
            diagnostics.push(match_diagnostic(format_args!("invalid regex pattern: {error}"), pattern_span));
            CallOutcome::Failed
        })?;
        let [IrNode::Paragraph { content: inlines, .. }] = content.as_mut_slice() else {
            // Empty content remains empty, even for a zero-width pattern.
            return Ok(unchanged(content));
        };
        let mut replacement = Some(replacement);
        let mut prepared = None;
        let mut matches = 0usize;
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
                    prepared = Some(self.prepare_match_replacement(value, replacement_span, diagnostics, context)?);
                }
                match prepared.as_ref().expect("replacement is initialized on the first match") {
                    Replacement::Literal(inlines) => Ok(inlines.clone()),
                    Replacement::Callback(callable) => self.invoke_match_replacement(
                        callable, matched, matched_span, diagnostics, context,
                    ),
                }
            },
        ).map_err(|error| match error {
            ReplaceError::Callback(outcome) => outcome,
            ReplaceError::Search(error, leaf_span) => {
                diagnostics.push(match_diagnostic(format_args!("regex search failed: {error}"), leaf_span));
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
        let [IrNode::Paragraph { content, span: first }, rest @ ..] = nodes else {
            return Ok(ordinary());
        };
        let Some(source) = context.resources.and_then(|resources| resources.source_text(first.source_id)) else {
            return Ok(ordinary());
        };
        let Some(first_text) = source.get(first.start..first.end) else {
            return Ok(ordinary());
        };
        let line_end = first.start + first_text.find(['\r', '\n']).unwrap_or(first_text.len());
        let header = arkst_quarkdown::parse_lambda_header(source, ByteSpan::new(first.start, line_end))
            .map_err(|error| {
                diagnostics.push(match_diagnostic(error.message, *first));
                CallOutcome::Failed
            })?;
        let Some(header) = header else {
            return Ok(ordinary());
        };
        let after_header = line_end + source.get(line_end..).map_or(0, |tail| {
            if tail.starts_with("\r\n") { 2 }
            else { usize::from(tail.starts_with(['\r', '\n'])) }
        });
        let parameters = match_lambda_parameters(header.parameters, first.source_id);
        let mut body = Vec::new();
        let body_content: Vec<_> = content.iter()
            .filter(|inline| inline_source_span(inline).start >= after_header)
            .cloned()
            .collect();
        if let Some(first_body_inline) = body_content.first() {
            body.push(IrNode::Paragraph {
                span: SourceSpan::new(first.source_id, inline_source_span(first_body_inline).start, first.end),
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
        if let [IrNode::FunctionCall { name, positional_args, named_args, body, .. }] = nodes.as_slice() {
            if super::is_variable_reference_call(name, positional_args, named_args,
                body.as_deref().map(CallBody::Block), context)
            {
                return self.evaluate_argument_candidate(&candidate, &span, diagnostics, context);
            }
        }

        // The frontend has already parsed the inline body and marked explicit
        // @lambda. For an unmarked authored callback, use the shared lambda
        // header parser on the original source, then keep the existing parsed
        // body nodes. Only the header's plain-text prefix is removed.
        if let [IrNode::Paragraph { content, span: source_span }] = nodes.as_slice() {
            if let Some(source) = context.resources.and_then(|resources| resources.source_text(source_span.source_id)) {
                let structural_span = ByteSpan::new(source_span.start, source_span.end);
                let lambda = arkst_quarkdown::parse_callback_lambda(source, structural_span).map_err(|error| {
                    diagnostics.push(match_diagnostic(error.message, *source_span));
                    CallOutcome::Failed
                })?;
                if let Some(lambda) = lambda.filter(|lambda| !lambda.implicit) {
                    let body_span = SourceSpan::new(source_span.source_id, lambda.body.start, lambda.body.end);
                    let parameters = match_lambda_parameters(lambda.parameters, source_span.source_id);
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
                            let Some(suffix) = prefix.and_then(|prefix| content.strip_prefix(prefix)) else {
                                diagnostics.push(match_diagnostic("cannot locate replacement lambda body", body_span));
                                return Err(CallOutcome::Failed);
                            };
                            if !suffix.is_empty() {
                                body.push(IrInline::Text {
                                    content: suffix.to_string(),
                                    span: SourceSpan::new(source_span.source_id, body_span.start, inline_span.end),
                                });
                            }
                        } else {
                            diagnostics.push(match_diagnostic("cannot locate replacement lambda body", body_span));
                            return Err(CallOutcome::Failed);
                        }
                    }
                    let IrValue::Content(body) = dictionary_inline_value(body, body_span) else {
                        unreachable!("inline replacement body is Content")
                    };
                    return Ok(RuntimeValue::static_callable(
                        self.make_callable(Some(&parameters), &body, body_span, context),
                    ));
                }
            }
        }
        Ok(RuntimeValue::static_callable(self.make_callable(None, nodes, span, context)))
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
            &value, value_conversion::ConversionTarget::InlineContent, span,
        );
        if let Ok(value_conversion::TargetValue::Value(value)) = converted {
            if let Ok(nodes) = value.try_into_content_nodes() {
                if matches!(nodes.as_slice(), [] | [IrNode::Paragraph { .. }]) {
                    return Ok(nodes);
                }
            }
        }
        diagnostics.push(match_diagnostic(format_args!("{parameter} must be inline content"), span));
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
            value_conversion::convert_target_with_origin(&value, value_conversion::ConversionTarget::Callable, span)
        {
            if let Some(callable) = callable.into_callable() {
                let callable = self.materialize_runtime_callable(callable, context);
                if !validate_iteration_lambda(callable.parameters.as_deref(), "match", false, &span, diagnostics) {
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
            IterationOptions { span, allow_destructuring: false },
            diagnostics,
            context,
        );
        if diagnostics[before..].iter().any(|d| matches!(d.severity, Severity::Error)) {
            // Keep the actual failing function's diagnostic and its original
            // primary span. A callback's `.error` is not a regex failure.
            for diagnostic in &mut diagnostics[before..] {
                if is_explicit_error_diagnostic(diagnostic) {
                    diagnostic.hints.push("Originated from function: error".to_string());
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
                diagnostics.push(match_diagnostic("replacement callback failed", callable.span));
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
                        let matched = matched.map_err(|error| ReplaceError::Search(error, *span))?;
                        if cursor < matched.start() {
                            output.push(IrInline::Text {
                                content: content[cursor..matched.start()].to_string(),
                                span: source_span(cursor, matched.start()),
                            });
                        }
                        output.extend(
                            replace(matched.as_str(), source_span(matched.start(), matched.end()))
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
            | IrInline::Link { content, .. } => {
                *content = replace_match_inlines(std::mem::take(content), regex, resources, replace)?;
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
    parameters.into_iter().map(|parameter| IrParameter {
        name: parameter.name,
        optional: parameter.optional,
        name_span: SourceSpan::new(source_id, parameter.name_span.start, parameter.name_span.end),
        span: SourceSpan::new(source_id, parameter.span.start, parameter.span.end),
    }).collect()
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

