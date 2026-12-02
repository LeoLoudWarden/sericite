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
        "print('\\x41')\n",
        "print('\\u0041')\n",
        "print('a\\')\n",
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
