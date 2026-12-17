use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compare::CompareJob;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::isa::CompareOp;
use sericite_core::job::{Job, Progress};
use sericite_core::text::StringConcatJob;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .map(|(stdout, _)| stdout)
}

fn execute_with_limits(source: &str, limits: ResourceLimits) -> Result<(String, u64), Error> {
    let mut kernel = Kernel::new(limits);
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let route = kernel.route(&[root])?;
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    let result = vm.run(&program, &mut meter);
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    let work = meter.account_work(root)?;
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    result.map(|()| (stdout, work))
}

#[test]
fn string_literals_support_unicode_and_basic_escapes() {
    let stdout = execute(
        "text = 'A绢🙂'\nprint(text)\nprint('a\\nb')\nprint(\"quote: \\\" slash: \\\\ tab: \\t\")\n",
    )
    .unwrap();
    assert_eq!(stdout, "A绢🙂\na\nb\nquote: \" slash: \\ tab: \t\n");
}

#[test]
fn string_len_and_truthiness_use_codepoints_not_utf8_bytes() {
    let stdout = execute(
        "print(len(''))\nprint(len('A绢🙂'))\nprint(len('a\\n'))\nprint(not '')\nprint(not 'x')\nprint('' or 'fallback')\nprint('x' and 'y')\n",
    )
    .unwrap();
    assert_eq!(stdout, "0\n3\n2\nTrue\nFalse\nfallback\ny\n");
}

#[test]
fn string_concat_creates_the_expected_text() {
    let stdout = execute(
        "left = 'ab'\nright = '绢🙂'\nprint(left + right)\nprint('' + right)\nprint(left + '')\n",
    )
    .unwrap();
    assert_eq!(stdout, "ab绢🙂\n绢🙂\nab\n");
}

#[test]
fn string_comparison_uses_codepoint_order_and_prefix_rules() {
    let stdout = execute(
        "print('a' < 'b')\nprint('a' < 'aa')\nprint('aa' > 'a')\nprint('绢' > 'A')\nprint('🙂' > '绢')\nprint('a' == 'a')\nprint('a' != 'b')\nprint('a' == 1)\nprint('' == '')\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "True\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nFalse\nTrue\n"
    );
}

#[test]
fn invalid_text_operations_are_type_errors() {
    for source in [
        "print('a' + 1)\n",
        "print(1 + 'a')\n",
        "print(len(1))\n",
        "print('a' < 1)\n",
        "print(True < 'a')\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
}

#[test]
fn invalid_literals_are_syntax_errors_without_leaks() {
    for source in [
        "print('unterminated)\n",
        "print('two\nlines')\n",
        "print('\\x4')\n",
        "print('\\xGG')\n",
        "print('\\u12')\n",
        "print('\\U00110000')\n",
        "print('\\uD800')\n",
        "print('\\N{LATIN CAPITAL LETTER A}')\n",
        "print('\\q')\n",
        "print('a\\')\n",
        "value = \"\"\"unterminated\n",
        "value = '''\n",
        "print('\\U0000DFFF')\n",
    ] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn literal_text_limit_is_a_compile_resource_error() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_text_codepoints: 2,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let error = kernel
        .compile_root(root, "value = '绢🙂x'\n", CompileLimits::default())
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn concat_text_limit_is_a_runtime_resource_error_without_leaks() {
    let error = execute_with_limits(
        "value = 'ab' + 'cd'\n",
        ResourceLimits {
            max_work: None,
            max_text_codepoints: 3,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
}

#[test]
fn every_string_concat_slice_charges_at_most_one_work() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "left = 'ab绢'\nright = '🙂x'\n",
            CompileLimits::default(),
        )
        .unwrap();
    let handles: Vec<_> = program
        .code
        .constants
        .iter()
        .filter_map(|value| value.as_string())
        .collect();
    assert_eq!(handles.len(), 2);
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = StringConcatJob::new(handles[0], handles[1], &mut meter).unwrap();
    let output = loop {
        let before = meter.account_work(root).unwrap();
        let progress = job.step(&mut meter).unwrap();
        assert!(meter.account_work(root).unwrap() - before <= 1);
        if let Progress::Done(handle) = progress {
            break handle;
        }
    };
    assert_eq!(
        meter.string(output).unwrap().as_bytes(),
        "ab绢🙂x".as_bytes()
    );
    assert_eq!(meter.string(output).unwrap().len(), 5);
    meter.release(output).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn every_string_comparison_slice_charges_at_most_one_work() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "left = 'ab绢'\nright = 'ab🙂'\n",
            CompileLimits::default(),
        )
        .unwrap();
    let handles: Vec<_> = program
        .code
        .constants
        .iter()
        .filter_map(|value| value.as_string())
        .collect();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = CompareJob::new(
        Value::String(handles[0]),
        Value::String(handles[1]),
        CompareOp::Less,
        &mut meter,
    )
    .unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = job.step(&mut meter).unwrap();
        assert!(meter.account_work(root).unwrap() - before <= 1);
        if let Progress::Done(result) = progress {
            assert!(result);
            break;
        }
    }
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn string_concat_work_has_an_exact_boundary() {
    let source = "value = 'ab绢' + '🙂x'\nprint(value)\n";
    let (_, required) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let (stdout, actual) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "ab绢🙂x\n");
    assert_eq!(actual, required);
}

#[test]
fn len_runtime_work_is_independent_of_string_length() {
    let short = "value = len('a')\n";
    let long = format!("value = len('{}')\n", "a".repeat(1000));
    let (short_stdout, short_work) = execute_with_limits(
        short,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    let (long_stdout, long_work) = execute_with_limits(
        &long,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(short_stdout, "");
    assert_eq!(long_stdout, "");
    assert_eq!(short_work, long_work);
}

#[test]
fn string_output_quota_counts_utf8_bytes_exactly() {
    let source = "print('绢🙂')\n";
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            max_output_octets: Some(7),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
    let (stdout, _) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            max_output_octets: Some(8),
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "绢🙂\n");
}

#[test]
fn aborting_string_concat_releases_the_partial_result() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "left = 'ab绢'\nright = '🙂x'\n",
            CompileLimits::default(),
        )
        .unwrap();
    let handles: Vec<_> = program
        .code
        .constants
        .iter()
        .filter_map(|value| value.as_string())
        .collect();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = StringConcatJob::new(handles[0], handles[1], &mut meter).unwrap();
    job.step(&mut meter).unwrap();
    job.abort(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
}

#[test]
fn unicode_identifiers_work_in_bindings_functions_and_scopes_without_normalization() {
    let stdout = execute(
        "变量 = 40\nπ = 2\ndef 计算(参数):\n    局部 = 参数 + 变量\n    return 局部\nprint(计算(π))\n",
    )
    .unwrap();
    assert_eq!(stdout, "42\n");

    let stdout = execute("a\u{301} = 1\ná = 2\nprint(a\u{301}, á)\n").unwrap();
    assert_eq!(stdout, "1 2\n");

    let stdout = execute(
        "def 回应(值):\n    return 值 + 1\nchild = VM(\"from __addon__ import 计算\\nprint(计算(41))\", addons={'计算': 回应})\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "42\n");
}

#[test]
fn invalid_unicode_identifier_starts_are_syntax_errors_without_leaks() {
    for source in ["🙂 = 1\n", "́a = 1\n", "·a = 1\n"] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn triple_quoted_strings_support_multiline_text_quotes_and_newline_normalization() {
    let stdout = execute(
        "text = \"\"\"first\r\nsecond\rthird\"\"\"\nprint(text)\nprint('''a'b''c''')\nprint(\"\"\"a\"b\"\"c\"\"\")\nprint(len(\"\"\"\"\"\"), len(''''''))\n",
    )
    .unwrap();
    assert_eq!(stdout, "first\nsecond\nthird\na'b''c\na\"b\"\"c\n0 0\n");

    let stdout = execute(r##"print("""a\"""b""")"##).unwrap();
    assert_eq!(stdout, "a\"\"\"b\n");

    let stdout =
        execute("child = VM(\"\"\"变量 = '值'\nprint(变量)\"\"\")\nprint(child.run(), end='')\n")
            .unwrap();
    assert_eq!(stdout, "值\n");
}

#[test]
fn multiline_strings_preserve_following_source_line_numbers() {
    let error = execute("value = \"\"\"a\nb\"\"\"\nprint(1 / 0)\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ZeroDivision);
    assert_eq!(error.frames.last().and_then(|frame| frame.line), Some(3));
}

#[test]
fn string_escapes_cover_controls_hex_unicode_octal_and_continuation() {
    let stdout = execute("print('\\a\\b\\f\\v\\n\\r\\t\\\\\\\'\\\"')\n").unwrap();
    assert_eq!(stdout, "\x07\x08\x0c\x0b\n\r\t\\'\"\n");

    let stdout = execute("print('\\x41\\x85\\u4f60\\U0001f600')\n").unwrap();
    assert_eq!(stdout, "A\u{85}你😀\n");

    let stdout = execute("print('\\0\\101\\377')\n").unwrap();
    assert_eq!(stdout, "\0A\u{ff}\n");

    let stdout =
        execute("first = 'ab\\\ncd'\nsecond = \"\"\"ab\\\ncd\"\"\"\nprint(first)\nprint(second)\n")
            .unwrap();
    assert_eq!(stdout, "abcd\nabcd\n");
}

#[test]
fn lexical_extensions_have_exact_compile_work_boundaries() {
    for source in [
        "变量 = '值'\nprint(变量)\n",
        "value = \"\"\"a\n\\u4f60\\x21\"\"\"\nprint(value)\n",
    ] {
        let mut baseline = Kernel::default();
        let root = baseline.root();
        let program = baseline
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let required = program.compile_work();
        let mut meter = baseline.meter(baseline.route(&[root]).unwrap());
        program.dispose(&mut meter).unwrap();

        let mut denied = Kernel::default();
        let error = denied
            .compile_root(
                root,
                source,
                CompileLimits {
                    max_compile_work: required - 1,
                    ..CompileLimits::default()
                },
            )
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
        assert_eq!(error.resource, Some(ResourceKind::Work));
        assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

        let mut accepted = Kernel::default();
        let program = accepted
            .compile_root(
                root,
                source,
                CompileLimits {
                    max_compile_work: required,
                    ..CompileLimits::default()
                },
            )
            .unwrap();
        assert_eq!(program.compile_work(), required);
        let mut meter = accepted.meter(accepted.route(&[root]).unwrap());
        program.dispose(&mut meter).unwrap();
    }
}
