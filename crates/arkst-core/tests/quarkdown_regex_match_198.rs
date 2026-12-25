use arkst_core::ir::{IrComponent, IrInline, IrNode};
use arkst_core::{compile, CompileOptions, CompileResult, EvaluationLimits, VirtualProjectBuilder};

fn compile_qd(source: &str) -> CompileResult {
    compile_qd_with_options(source, &CompileOptions::default())
}

fn compile_qd_with_options(source: &str, options: &CompileOptions) -> CompileResult {
    let project = VirtualProjectBuilder::new()
        .entry("main.qd")
        .unwrap()
        .add_source("main.qd", source)
        .unwrap()
        .build()
        .unwrap();
    compile(&project, options)
}

fn inline_text(inlines: &[IrInline]) -> String {
    inlines
        .iter()
        .map(|inline| match inline {
            IrInline::Text { content, .. } | IrInline::Code { content, .. } => content.clone(),
            IrInline::Emphasis { content, .. }
            | IrInline::Strong { content, .. }
            | IrInline::Strikethrough { content, .. }
            | IrInline::Link { content, .. } => inline_text(content),
            other => panic!("unexpected inline: {other:?}"),
        })
        .collect()
}

fn paragraphs(result: &CompileResult) -> Vec<String> {
    result
        .ir
        .nodes
        .iter()
        .filter_map(|node| match node {
            IrNode::Paragraph { content, .. } => Some(inline_text(content)),
            _ => None,
        })
        .collect()
}

#[test]
fn replacements_keep_markup_and_callback_scope() {
    let result = compile_qd(concat!(
        ".match {*axa* **axa** ~~axa~~ [axa](https://example.test/axa) `axa`} {x} {@lambda hit: **.hit**}\n\n",
        ".match replacement:{hit: **.hit**} pattern:{x} content:{axa}\n\n",
        ".match {axa} {x} {.1}\n",
    ));
    assert!(result.diagnostics.is_empty(), "{result:#?}");
    assert_eq!(paragraphs(&result), ["axa axa axa axa axa", "axa", "axa"]);
    let IrNode::Paragraph { content, .. } = &result.ir.nodes[0] else {
        panic!("expected a paragraph")
    };
    assert!(matches!(&content[0], IrInline::Emphasis { content, .. }
        if matches!(&content[1], IrInline::Strong { content, .. } if inline_text(content) == "x")));
    assert!(content
        .iter()
        .any(|node| matches!(node, IrInline::Strikethrough { .. })));
    assert!(content
        .iter()
        .any(|node| matches!(node, IrInline::Link { destination, .. }
        if destination == "https://example.test/axa")));
    assert!(content
        .iter()
        .any(|node| matches!(node, IrInline::Code { content, .. } if content == "axa")));
}

#[test]
fn left_to_right_zero_width_and_utf8_do_not_consume_text() {
    let result = compile_qd(concat!(
        ".match {aaaaa} {aa} {X}\n\n",
        ".match {aba} {\"(?=a)\"} {X}\n\n",
        ".match {éaé} {\"(?=é)\"} {X}\n",
    ));
    assert!(result.diagnostics.is_empty(), "{result:#?}");
    assert_eq!(paragraphs(&result), ["XXa", "XabXa", "XéaXé"]);
}

#[test]
fn distinct_matches_update_callback_state_in_left_to_right_order() {
    let result = compile_qd(concat!(
        ".var {trace} {start}\n",
        ".match {baac} {\"[abc]\"}\n",
        "    hit:\n",
        "    .trace {.concatenate {.trace} {.hit}}\n",
        "    **.hit**\n\n",
        "observed: .trace",
    ));
    assert!(result.diagnostics.is_empty(), "{result:#?}");
    assert_eq!(paragraphs(&result), ["baac", "observed: startbaac"]);
}

#[test]
fn no_matches_do_not_invoke_any_replacement() {
    let result = compile_qd(concat!(
        ".match {*abc*} {} {@lambda .error {must-not-run}}\n\n",
        ".match {*abc*} {z} {.error {must-not-run}}\n",
    ));
    assert!(result.diagnostics.is_empty(), "{result:#?}");
    assert_eq!(paragraphs(&result), ["abc", "abc"]);
    assert!(result.ir.nodes.iter().all(|node| matches!(node,
        IrNode::Paragraph { content, .. } if matches!(content.as_slice(), [IrInline::Emphasis { .. }]))));
}

#[test]
fn image_alt_is_opaque_but_local_image_policy_still_applies() {
    let result = compile_qd(".match {x ![x](image.png) x} {x} {Y}");
    assert!(result.diagnostics.is_empty(), "{result:#?}");
    let [IrNode::Paragraph { content, .. }] = result.ir.nodes.as_slice() else {
        panic!("expected paragraph: {result:#?}");
    };
    let index = content
        .iter()
        .position(|item| matches!(item, IrInline::Image { .. }))
        .unwrap();
    let IrInline::Image {
        destination,
        content: alt,
        ..
    } = &content[index]
    else {
        unreachable!("selected image node");
    };
    assert_eq!(destination, "image.png");
    assert_eq!(inline_text(alt), "x");
    assert_eq!(inline_text(&content[..index]), "Y ");
    assert_eq!(inline_text(&content[index + 1..]), " Y");

    let remote = compile_qd(".match {![x](https://example.test/image.png)} {x} {Y}");
    assert!(
        remote
            .diagnostics
            .iter()
            .any(|d| d.message.contains("image resource scheme")),
        "{remote:#?}"
    );
}

#[test]
fn image_exception_requires_resolved_native_ownership() {
    for source in [
        ".function {match}\n    content pattern replacement:\n    .content\n\n.match {![x](image.png)} {x} {Y}",
        ".var {match} {original}\n.match {![x](image.png)}\n\nvalue: .match",
    ] {
        let result = compile_qd(source);
        assert_eq!(result.diagnostics.len(), 1, "{result:#?}");
        assert_eq!(result.diagnostics[0].code, "E8001");
        assert!(result.diagnostics[0].message.contains("Markdown syntax `image`"), "{result:#?}");
        assert!(!result.ir.nodes.iter().any(|node| matches!(node,
            IrNode::Paragraph { content, .. } if content.iter().any(|inline| matches!(inline, IrInline::Image { .. }))
        )), "{result:#?}");
    }
}

fn style_signature(inlines: &[IrInline]) -> Vec<String> {
    let mut result = Vec::new();
    for inline in inlines {
        let (attribute, content) = match inline {
            IrInline::Text { content, .. } => {
                result.push(format!("text:{content}"));
                continue;
            }
            IrInline::Code { content, .. } => {
                result.push(format!("code:{content}"));
                continue;
            }
            IrInline::TextSize { size, content, .. } => (format!("size:{size:?}"), content),
            IrInline::TextCase { case, content, .. } => (format!("case:{case:?}"), content),
            IrInline::TextVariant {
                variant, content, ..
            } => (format!("variant:{variant:?}"), content),
            IrInline::TextScript {
                script, content, ..
            } => (format!("script:{script:?}"), content),
            IrInline::TextColor { color, content, .. } => (format!("color:{color:?}"), content),
            IrInline::Underline { content, .. } => ("underline".into(), content),
            IrInline::Overline { content, .. } => ("overline".into(), content),
            other => panic!("unexpected formatting node: {other:?}"),
        };
        result.push(attribute);
        result.extend(style_signature(content));
        result.push("end".into());
    }
    result
}

#[test]
fn formatting_wrapper_attributes_and_opaque_code_are_unchanged() {
    let result = compile_qd(concat!(
        ".match {.text text:{x `x`} size:{small} case:{uppercase} variant:{smallcaps} script:{sup} color:{purple} decoration:{underoverline}} {x} {Y}\n\n",
        ".text text:{Y `x`} size:{small} case:{uppercase} variant:{smallcaps} script:{sup} color:{purple} decoration:{underoverline}",
    ));
    assert!(result.diagnostics.is_empty(), "{result:#?}");
    let signatures: Vec<_> = result
        .ir
        .nodes
        .iter()
        .map(|node| match node {
            IrNode::Paragraph { content, .. } => style_signature(content),
            other => panic!("expected paragraph: {other:?}"),
        })
        .collect();
    assert_eq!(signatures.len(), 2);
    // Text fragments can be split at a replacement boundary; wrapper
    // ownership and attributes must otherwise be identical.
    let actual = signatures[0].join("|").replace("text:Y|text: ", "text:Y ");
    assert_eq!(actual, signatures[1].join("|"));
}

#[test]
fn aggregate_replacement_budget_is_atomic_for_small_limits() {
    let options = |max_materialized_elements| CompileOptions {
        evaluation_limits: EvaluationLimits {
            max_materialized_elements,
            ..EvaluationLimits::default()
        },
        ..CompileOptions::default()
    };
    let source = concat!(
        ".var {state} {original}\n",
        ".match {aa} {a}\n",
        "    .state {touched}\n",
        "    XYZ\n\n",
        "state: .state",
    );
    // Each callback's three-byte result individually fits. Only the
    // aggregate (six bytes) exceeds five, after the first callback ran.
    let failed = compile_qd_with_options(source, &options(5));
    assert_eq!(failed.diagnostics.len(), 1, "{failed:#?}");
    assert!(
        failed.diagnostics[0]
            .message
            .contains("replacement output exceeds"),
        "{failed:#?}"
    );
    assert_eq!(paragraphs(&failed), ["state: original"]);
    let control = compile_qd_with_options(source, &options(6));
    assert!(control.diagnostics.is_empty(), "{control:#?}");
    assert_eq!(paragraphs(&control), ["XYZXYZ", "state: touched"]);

    // A rich one-byte result has two nested nodes. Cumulative structural
    // accounting must reject four retained nodes under a limit of three.
    let rich = compile_qd_with_options(".match {aa} {a} {**X**}", &options(3));
    assert!(
        rich.diagnostics
            .iter()
            .any(|d| d.message.contains("replacement output exceeds")),
        "{rich:#?}"
    );
    assert!(paragraphs(&rich).is_empty());
    let no_match = compile_qd_with_options(".match {unchanged} {z} {**X**}", &options(1));
    assert!(no_match.diagnostics.is_empty(), "{no_match:#?}");
    assert_eq!(paragraphs(&no_match), ["unchanged"]);
}

#[test]
fn separate_leaves_and_dynamic_chain_arguments_keep_their_boundaries() {
    let result = compile_qd(concat!(
        ".match {a**a**} {aa} {X}\n\n",
        ".var {subject} {ababa}\n",
        ".subject::match {a} {X}\n",
    ));
    assert!(result.diagnostics.is_empty(), "{result:#?}");
    assert_eq!(paragraphs(&result), ["aa", "XbXbX"]);
}

#[test]
fn unsupported_block_content_is_diagnosed_without_flattening() {
    let result = compile_qd(".var {items}\n    - alpha\n    - beta\n\n.match {.items} {a} {X}\n");
    assert_eq!(result.diagnostics.len(), 1, "{result:#?}");
    assert!(
        result.diagnostics[0]
            .message
            .contains("content must be inline content"),
        "{result:#?}"
    );
}

#[test]
fn invalid_regex_renders_at_inline_call_site_with_diagnostic_provenance() {
    let source = "Before .match {abc} {\"(\"} {X} after.\n\nNext paragraph.";
    let result = compile_qd(source);
    assert_eq!(result.diagnostics.len(), 1, "{result:#?}");
    let diagnostic = &result.diagnostics[0];
    assert!(
        diagnostic.message.contains("function match"),
        "{diagnostic:?}"
    );
    let primary = diagnostic.primary.unwrap();
    assert_eq!(&source[primary.start..primary.end], "{\"(\"}");
    let failure = result
        .ir
        .nodes
        .iter()
        .find_map(|node| match node {
            IrNode::Component {
                component: IrComponent::InvocationFailure(failure),
            } => Some(failure),
            _ => None,
        })
        .expect("expected recovered invocation");
    assert_eq!(failure.source_echo, ".match {abc} {\"(\"} {X}");
    assert_eq!(
        &source[failure.span.start..failure.span.end],
        failure.source_echo
    );
    assert_eq!(
        paragraphs(&result),
        ["Before ", " after.", "Next paragraph."]
    );
}

#[test]
fn later_replacement_failure_discards_earlier_output_and_preserves_error_owner() {
    let source = concat!(
        ".var {state} {original}\n",
        ".match {ab} {\"[ab]\"}\n",
        "    hit:\n",
        "    .state {touched}\n",
        "    .if {.equals {.hit} {b}}\n",
        "        .error {bad-match}\n",
        "    replacement\n\n",
        "continued: .state\n",
    );
    let result = compile_qd(source);
    assert_eq!(result.diagnostics.len(), 1, "{result:#?}");
    let diagnostic = &result.diagnostics[0];
    assert_eq!(diagnostic.code, "E3011", "{result:#?}");
    assert!(diagnostic.message.contains("bad-match"), "{result:#?}");
    let primary = diagnostic.primary.unwrap();
    assert!(source[primary.start..primary.end].starts_with(".error"));
    assert!(matches!(&result.ir.nodes[0],
        IrNode::Component { component: IrComponent::InvocationFailure(failure) }
            if failure.source_echo.starts_with(".match")));
    assert_eq!(paragraphs(&result), ["continued: original"]);
}
