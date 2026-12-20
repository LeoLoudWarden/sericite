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
