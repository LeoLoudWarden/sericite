use sericite_core::Kernel;
use sericite_core::compiler::{CompileLimits, InputAnalysis, InputContinuation, InputStatus};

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
