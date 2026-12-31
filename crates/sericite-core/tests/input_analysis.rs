use sericite_core::Kernel;
use sericite_core::compiler::{
    CompileLimits, InputAnalysis, InputContinuation, InputStatus, TokenKind,
};

fn analyze(source: &str) -> InputAnalysis {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let result = kernel
        .analyze_input(root, source, CompileLimits::default())
        .unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    result
}

fn assert_continuation(source: &str, continuation: InputContinuation) {
    let result = analyze(source);
    assert_eq!(result.status, InputStatus::Continue, "source {source:?}");
    assert_eq!(result.continuation, Some(continuation), "source {source:?}");
}

fn assert_invalid(source: &str) {
    assert_eq!(
        analyze(source).status,
        InputStatus::Invalid,
        "source {source:?}"
    );
}

fn assert_compiles(source: &str) {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    program.dispose(&mut kernel.meter(route)).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn input_analysis_distinguishes_continuation_from_permanent_errors() {
    let cases = [
        (
            "def f():  # say hi",
            InputStatus::Continue,
            Some(InputContinuation::BlockHeader),
        ),
        (
            "if True: # comment",
            InputStatus::Continue,
            Some(InputContinuation::BlockHeader),
        ),
        (
            "values = (1,",
            InputStatus::Continue,
            Some(InputContinuation::Delimiter),
        ),
        (
            "value = '''open",
            InputStatus::Continue,
            Some(InputContinuation::Literal),
        ),
        (
            "@decorator",
            InputStatus::Continue,
            Some(InputContinuation::Decorator),
        ),
        (
            "def f():\n    return 1",
            InputStatus::Continue,
            Some(InputContinuation::OpenBlock),
        ),
        ("x = 1  # :", InputStatus::Complete, None),
        ("x = 1  # \\", InputStatus::Complete, None),
        ("def f():\n    return 1\n", InputStatus::Complete, None),
        ("values = )(", InputStatus::Invalid, None),
        ("name = 'open", InputStatus::Invalid, None),
        ("value = 1e+", InputStatus::Invalid, None),
    ];
    for (source, status, continuation) in cases {
        let result = analyze(source);
        assert_eq!(result.status, status, "source {source:?}");
        assert_eq!(result.continuation, continuation, "source {source:?}");
    }
}

#[test]
fn dedent_to_top_level_finalizes_compound_input() {
    for source in [
        "if True:\n    print('inside')\nprint('after')",
        "def f():\n    return 1\nf()",
        "if True:\n    if True:\n        pass\n    pass\npass",
        "try:\n    pass\nexcept ...:\n    pass\npass",
    ] {
        assert_compiles(source);
        assert_eq!(
            analyze(source).status,
            InputStatus::Complete,
            "source {source:?}"
        );
    }
    for source in [
        "if True:\n    pass",
        "if True:\n    if True:\n        pass\n    pass",
        "try:\n    pass\nexcept ...:\n    pass",
    ] {
        assert_continuation(source, InputContinuation::OpenBlock);
    }
}

#[test]
fn try_bodies_and_clause_headers_continue_at_input_end() {
    for source in [
        "try:\n    pass",
        "def f():\n    try:\n        pass",
        "if True:\n    try:\n        pass",
        "while True:\n    try:\n        pass",
        "def f():\n    if True:\n        while True:\n            try:\n                pass",
    ] {
        assert_continuation(source, InputContinuation::OpenBlock);
    }

    for source in [
        "try:\n    pass\nexcept ...:",
        "try:\n    pass\nfinally:",
        "try:\n    pass\nexcept zero_division:\n    pass\nexcept ...:",
        "try:\n    pass\nexcept ...:\n    pass\nelse:",
        "try:\n    pass\nexcept ...:\n    pass\nfinally:",
        "try:\n    pass\nexcept ...:\n    pass\nelse:\n    pass\nfinally:",
    ] {
        assert_continuation(source, InputContinuation::BlockHeader);
    }

    for source in [
        "try:\n    pass\nexcept ...:\n    pass",
        "try:\n    pass\nfinally:\n    pass",
        "try:\n    1 / 0\nexcept zero_division:\n    pass\nexcept ...:\n    pass",
        "try:\n    pass\nexcept ...:\n    pass\nelse:\n    pass",
        "try:\n    pass\nexcept ...:\n    pass\nelse:\n    pass\nfinally:\n    pass",
    ] {
        assert_continuation(source, InputContinuation::OpenBlock);
    }
}

#[test]
fn completed_try_statements_compile_and_a_terminal_blank_finalizes_them() {
    for source in [
        "try:\n    pass\nexcept ...:\n    pass\n",
        "try:\n    pass\nfinally:\n    pass\n",
        "try:\n    1 / 0\nexcept zero_division:\n    pass\nexcept ...:\n    pass\nelse:\n    pass\nfinally:\n    pass\n",
    ] {
        assert_compiles(source);
        assert_eq!(
            analyze(source).status,
            InputStatus::Complete,
            "source {source:?}"
        );
    }
}

#[test]
fn try_without_a_clause_is_invalid_when_an_actual_statement_follows() {
    for source in [
        "try:\n    pass\nvalue = 1",
        "try:\n    pass\nif True:\n    pass",
        "def f():\n    try:\n        pass\n    value = 1",
        "def f():\n    try:\n        pass\nvalue = 1",
        "while True:\n    try:\n        pass\n    value = 1",
    ] {
        assert_invalid(source);
    }
}

#[test]
fn permanent_block_and_decorator_errors_remain_invalid() {
    for source in [
        "def f():\npass",
        "def f(): value = 1",
        "def f():\n    if True:\npass",
        "schema Point:\nvalue = 1",
        "@decorator\nvalue = 1",
        "@decorator\nif True:\n    pass",
        "@decorator\n@other\nvalue = 1",
        "@decorator +",
        "def f():\n    @decorator\n    value = 1",
        "def f():\n    @decorator\nvalue = 1",
    ] {
        assert_invalid(source);
    }
}

#[test]
fn try_continuation_supports_lf_cr_and_crlf() {
    for newline in ["\n", "\r", "\r\n"] {
        let body = format!("try:{newline}    pass");
        assert_continuation(&body, InputContinuation::OpenBlock);
        let finally_header = format!("try:{newline}    pass{newline}finally:");
        assert_continuation(&finally_header, InputContinuation::BlockHeader);
        let except_body = format!("try:{newline}    pass{newline}except ...:{newline}    pass");
        assert_continuation(&except_body, InputContinuation::OpenBlock);
        let nested = format!("def f():{newline}    try:{newline}        pass");
        assert_continuation(&nested, InputContinuation::OpenBlock);
    }
}

#[test]
fn terminal_blank_still_submits_incomplete_constructs() {
    for source in [
        "try:\n    pass\n",
        "try:\n    pass\n   ",
        "try:\n    pass\nexcept ...:\n",
        "@decorator\n",
        "def f():\n",
    ] {
        assert_invalid(source);
    }
}

#[test]
fn input_analysis_marks_single_and_multiline_expressions() {
    for source in ["value + 2", "(1,\n 2)", "f'{1 + 2}'"] {
        let result = analyze(source);
        assert_eq!(result.status, InputStatus::Complete);
        assert!(result.expression, "source {source:?}");
    }
    for source in ["value = 1", "value += 1", "print('x'); value = 1"] {
        assert!(!analyze(source).expression, "source {source:?}");
    }
}

#[test]
fn whitespace_only_blank_line_finalizes_an_open_block() {
    let result = analyze("if True:\n    value = 1\n   ");
    assert_eq!(result.status, InputStatus::Complete);
}

#[test]
fn lossless_analysis_treats_cr_lf_and_crlf_as_single_newlines() {
    for newline in ["\n", "\r", "\r\n"] {
        let source = format!("first = 1{newline}second = 2{newline}third = 3");
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let analysis = kernel
            .analyze(root, &source, CompileLimits::default())
            .unwrap();
        for (name, line) in [("first", 1), ("second", 2), ("third", 3)] {
            let start = source.find(name).unwrap();
            let token = analysis
                .tokens
                .iter()
                .find(|token| token.kind == TokenKind::Name && token.start == start)
                .unwrap();
            assert_eq!(token.line, line, "source {source:?}");
        }
        let newline_starts = [
            "first = 1".len(),
            "first = 1".len() + newline.len() + "second = 2".len(),
        ];
        for (index, start) in newline_starts.into_iter().enumerate() {
            let token = analysis
                .tokens
                .iter()
                .find(|token| token.kind == TokenKind::Newline && token.start == start)
                .unwrap();
            assert_eq!(token.end, start + newline.len(), "source {source:?}");
            assert_eq!(token.line, index as u32 + 1, "source {source:?}");
            assert_eq!(source.get(token.start..token.end), Some(newline));
        }
        for token in &analysis.tokens {
            assert!(
                source.get(token.start..token.end).is_some(),
                "invalid token span in {source:?}: {token:?}"
            );
        }
        assert!(analysis.diagnostics.is_empty(), "source {source:?}");
        let nested = format!("values = (1,{newline}2){newline}");
        let nested_analysis = kernel
            .analyze(root, &nested, CompileLimits::default())
            .unwrap();
        let start = "values = (1,".len();
        let token = nested_analysis
            .tokens
            .iter()
            .find(|token| token.kind == TokenKind::PhysicalNewline && token.start == start)
            .unwrap();
        assert_eq!(token.end, start + newline.len(), "source {nested:?}");
        assert_eq!(token.line, 1, "source {nested:?}");
        assert_eq!(nested.get(token.start..token.end), Some(newline));
        assert!(nested_analysis.diagnostics.is_empty(), "source {nested:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn result_else_suites_use_structured_block_input_analysis() {
    for source in ["value = f() else:", "value = f() else g() else:"] {
        assert_continuation(source, InputContinuation::BlockHeader);
    }
    for source in [
        "value = f() else:\n    pass",
        "value = f() else g() else:\n    pass",
        "def f():\n    value = g() else:\n        pass",
    ] {
        assert_continuation(source, InputContinuation::OpenBlock);
    }
    for newline in ["\n", "\r", "\r\n"] {
        let source = format!("value = f() else:{newline}    pass{newline}");
        assert_compiles(&source);
        assert_eq!(analyze(&source).status, InputStatus::Complete);
        let whitespace = format!("value = f() else:{newline}    pass{newline}   ");
        assert_eq!(analyze(&whitespace).status, InputStatus::Complete);
    }
}

#[test]
fn result_else_default_expressions_and_invalid_suites_have_stable_input_status() {
    let result = analyze("f() else 42");
    assert_eq!(result.status, InputStatus::Complete);
    assert!(result.expression);
    let result = analyze("value = f() else 42");
    assert_eq!(result.status, InputStatus::Complete);
    assert!(!result.expression);
    for source in [
        "value = f() else:\n",
        "value = f() else 1 else:\n    pass\n",
        "first = second = f() else:\n    pass\n",
    ] {
        assert_invalid(source);
    }
}

#[test]
fn via_schemas_use_structured_block_input_analysis() {
    assert_continuation("schema Box via make_box:", InputContinuation::BlockHeader);
    assert_continuation(
        "schema Box via make_box:\n    value: int = 1",
        InputContinuation::OpenBlock,
    );
    let source = "schema Box via make_box:\n    value: int = 1\n";
    assert_compiles(source);
    assert_eq!(analyze(source).status, InputStatus::Complete);
    assert_eq!(analyze("via = 1").status, InputStatus::Complete);
}

#[test]
fn for_by_uses_existing_compound_input_analysis() {
    assert_continuation("for item by producer:", InputContinuation::BlockHeader);
    assert_continuation(
        "for item by producer:\n    pass",
        InputContinuation::OpenBlock,
    );
    for newline in ["\n", "\r", "\r\n"] {
        let source = format!("for item by producer:{newline}    pass{newline}");
        assert_compiles(&source);
        assert_eq!(analyze(&source).status, InputStatus::Complete);
    }
    assert_compiles("for by in [1]:\n    pass\n");
    assert_invalid("[item for item by producer]\n");
    assert_invalid("for item from producer:\n    pass\n");
}
