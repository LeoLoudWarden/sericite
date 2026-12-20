use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> String {
    let mut session = HostSession::new(
        source,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    let view = session.view().unwrap();
    assert!(view.done);
    let output = String::from_utf8(view.stdout).unwrap();
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    output
}

fn syntax_error(source: &str) -> Error {
    let error = match HostSession::new(
        source,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    ) {
        Ok(_) => panic!("invalid f-string was accepted: {source:?}"),
        Err(error) => error,
    };
    assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
    error
}

#[test]
fn embedded_expression_errors_use_root_source_locations() {
    let cases = [
        (
            "x = 1\n\ny = 2\n\ndef f():\n    return f\"{x.__class__}\"\n",
            6,
            17,
        ),
        ("result = f'{x.__class__}'\n", 1, 15),
        ("value = f\"\"\"{\n  x.__class__\n}\"\"\"\n", 2, 5),
        ("result = f\"outer {f'inner {x.__class__}'}\"\n", 1, 30),
        ("result = f\"{value:{x.__class__}}\"\n", 1, 22),
        ("result = f\"{x.__class__=}\"\n", 1, 15),
        ("result = f\"{value=:{x.__class__}}\"\n", 1, 23),
        ("é = 1\r\nresult = f\"{x.__class__}\"\r\n", 2, 15),
        ("result = f\"{1e+}\"\n", 1, 13),
        ("result = f\"{value value}\"\n", 1, 19),
    ];
    for (source, line, column) in cases {
        let error = syntax_error(source);
        assert_eq!(error.line(), Some(line), "source {source:?}");
        assert_eq!(error.column(), Some(column), "source {source:?}");
    }
}

#[test]
fn nested_delimiters_and_same_quote_strings_are_scanned_structurally() {
    let source = "value = 2\nresult = f\"{ {'left': [value, 3]}['left'][0] }|{'same'}|{f'inner {value}' }\"\nprint(result)\n";
    assert_eq!(execute(source), "2|same|inner 2\n");
}

#[test]
fn invalid_fstring_delimiters_are_compile_errors() {
    for source in [
        "value = f\"{1\"\n",
        "value = f\"}\"\n",
        "value = f\"{[1}\"\n",
        "value = f\"{'unterminated}\"\n",
    ] {
        let error = match HostSession::new(
            source,
            ResourceLimits::default(),
            CompileLimits::default(),
            false,
        ) {
            Ok(_) => panic!("invalid f-string was accepted: {source:?}"),
            Err(error) => error,
        };
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
    }
}

#[test]
fn invalid_format_spec_is_reported_before_invalid_conversion() {
    let error = match HostSession::new(
        "value = f\"{0!q:'}'}\"\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    ) {
        Ok(_) => panic!("invalid f-string was accepted"),
        Err(error) => error,
    };
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    assert_eq!(error.message, "unmatched '}' in format spec");
}

#[test]
fn nested_fstrings_obey_the_compile_nesting_limit() {
    let mut expression = "0".to_owned();
    for _ in 0..4 {
        expression = format!("f\"{{{expression}}}\"");
    }
    let source = format!("result = {expression}\n");
    let accepted = HostSession::new(
        &source,
        ResourceLimits::default(),
        CompileLimits {
            max_syntax_nesting: 8,
            ..CompileLimits::default()
        },
        false,
    );
    assert!(accepted.is_ok());
    let error = match HostSession::new(
        &source,
        ResourceLimits::default(),
        CompileLimits {
            max_syntax_nesting: 2,
            ..CompileLimits::default()
        },
        false,
    ) {
        Ok(_) => panic!("over-limit nested f-string was accepted"),
        Err(error) => error,
    };
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::SyntaxNesting));
}

#[test]
fn fstring_compile_and_runtime_work_have_exact_boundaries() {
    let source = "value = 123456789\ntext = f\"pre{value}post\"\nprint(text)\n";
    let mut baseline = Kernel::default();
    let root = baseline.root();
    let program = baseline
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let compile_required = program.compile_work();
    let route = baseline.route(&[root]).unwrap();
    let mut meter = baseline.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let runtime_required = meter.account_work(root).unwrap();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();

    let mut denied = Kernel::default();
    let error = denied
        .compile_root(
            root,
            source,
            CompileLimits {
                max_compile_work: compile_required - 1,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut denied = Kernel::new(ResourceLimits {
        max_work: Some(runtime_required - 1),
        ..ResourceLimits::default()
    });
    let program = denied
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = denied.route(&[root]).unwrap();
    let mut meter = denied.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: Some(runtime_required),
        ..ResourceLimits::default()
    });
    let program = accepted
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = accepted.route(&[root]).unwrap();
    let mut meter = accepted.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"pre123456789post\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn final_fstring_size_includes_literal_and_interpolated_text() {
    let source = "result = f\"ab{'xyz'}cd\"\nprint(result)\n";
    assert_eq!(execute(source), "abxyzcd\n");
    let mut session = HostSession::new(
        source,
        ResourceLimits {
            max_text_codepoints: 6,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    let error = session.resume().unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn ascii_conversion_counts_expanded_text_and_has_an_exact_work_boundary() {
    let source = "text = 'hé你好😀'\nprint(f\"{text!a}\")\n";
    let expected = "'h\\xe9\\u4f60\\u597d\\U0001f600'\n";
    let mut baseline = HostSession::new(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    baseline.resume().unwrap();
    let required = baseline.view().unwrap().work;
    assert_eq!(baseline.view().unwrap().stdout, expected.as_bytes());
    baseline.dispose().unwrap();

    let mut denied = HostSession::new(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    let error = denied.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);

    let mut accepted = HostSession::new(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().stdout, expected.as_bytes());
    assert_eq!(accepted.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn ascii_conversion_covers_field_names_and_current_shared_reference_rules() {
    let source = "schema Bag:\n    变量\nitems = [1]\nprint(f\"{[items, items]!r}\")\nprint(f\"{Bag('é')!a}\")\n";
    assert_eq!(
        execute(source),
        "[[1], [1]]\nrecord(\\u53d8\\u91cf='\\xe9')\n"
    );
}

#[test]
fn ascii_result_limit_includes_escape_expansion() {
    let source = "result = f\"{'é'!a}\"\nprint(result)\n";
    assert_eq!(execute(source), "'\\xe9'\n");
    let mut session = HostSession::new(
        source,
        ResourceLimits {
            max_text_codepoints: 5,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    let error = session.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn pending_fstring_values_survive_collection_between_instructions() {
    let source = "items = [{'key': 'hé'}]\ntext = f\"pre{items!a}post\"\nprint(text)\n";
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        assert_eq!(kernel.engine_scratch_used(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(vm.stdout().bytes(), b"pre[{'key': 'h\\xe9'}]post\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_fstring_prefix_releases_all_live_state() {
    let source = "items = ['hé', {'key': '你好'}]\ntext = f\"pre{items!a}post\"\nprint(text)\n";
    for slices in 0..256 {
        let mut session = HostSession::new(
            source,
            ResourceLimits::default(),
            CompileLimits::default(),
            false,
        )
        .unwrap();
        for _ in 0..slices {
            if session.step().unwrap() == Progress::Done(()) {
                break;
            }
        }
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }
}
