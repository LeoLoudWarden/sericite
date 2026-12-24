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
        ("é = 1\nresult = f\"{  x.__class__}\"\n", 2, 17),
        ("é = 1\rresult = f\"{  x.__class__}\"\r", 2, 17),
        ("é = 1\r\nresult = f\"{  x.__class__}\"\r\n", 2, 17),
        ("é = 1\r\nresult = f\"{x.__class__}\"\r\n", 2, 15),
        ("result = f\"{\u{a0}\u{3000}x.__class__}\"\n", 1, 17),
        ("value = f\"\"\"{\r  x.__class__\r}\"\"\"\r", 2, 5),
        ("value = f\"\"\"{\r\n  x.__class__\r\n}\"\"\"\r\n", 2, 5),
        ("value = f\"\"\"{(1 +\n  x.__class__)}\"\"\"\n", 2, 5),
        ("value = f\"\"\"{(1 +\r  x.__class__)}\"\"\"\r", 2, 5),
        ("value = f\"\"\"{(1 +\r\n  x.__class__)}\"\"\"\r\n", 2, 5),
        ("result = f\"{1e+}\"\n", 1, 13),
        ("result = f\"{value value}\"\n", 1, 19),
    ];
    for (source, line, column) in cases {
        let error = syntax_error(source);
        assert_eq!(error.line(), Some(line), "source {source:?}");
        assert_eq!(error.column(), Some(column), "source {source:?}");
    }
}

fn field_source(field: &str, multiline: bool) -> String {
    let quote = if multiline { "\"\"\"" } else { "\"" };
    let mut source = String::from("result = f");
    source.push_str(quote);
    source.push_str(field);
    source.push_str(quote);
    source.push('\n');
    source
}

#[test]
fn empty_and_whitespace_only_fields_are_syntax_errors_without_panicking() {
    let whitespace = [
        ("", false),
        (" ", false),
        ("\t", false),
        ("\n", true),
        ("\r", true),
        ("\r\n", true),
        ("\u{a0}", false),
        ("\u{3000}", false),
    ];
    let suffixes = [
        ("", "f-string requires an expression"),
        (":", "f-string requires an expression"),
        ("!r", "f-string conversion requires an expression"),
        ("=", "debug f-string requires an expression"),
    ];
    for (whitespace, multiline) in whitespace {
        for (suffix, message) in suffixes {
            let field = format!("{{{whitespace}{suffix}}}");
            let source = field_source(&field, multiline);
            let error = syntax_error(&source);
            assert_eq!(error.message, message, "source {source:?}");
        }
    }
}

#[test]
fn whitespace_only_nested_dynamic_specs_are_syntax_errors_without_panicking() {
    let whitespace = [
        ("", false),
        (" ", false),
        ("\t", false),
        ("\n", true),
        ("\r", true),
        ("\r\n", true),
        ("\u{a0}", false),
        ("\u{3000}", false),
    ];
    for (whitespace, multiline) in whitespace {
        for (suffix, message) in [
            ("", "f-string requires an expression"),
            (":", "f-string requires an expression"),
            ("!r", "f-string conversion requires an expression"),
            ("=", "debug f-string requires an expression"),
        ] {
            let field = format!("{{0:{{{whitespace}{suffix}}}}}");
            let source = field_source(&field, multiline);
            let error = syntax_error(&source);
            assert_eq!(error.message, message, "source {source:?}");
        }
    }
}

#[test]
fn expression_comments_do_not_supply_field_suffixes() {
    for marker in [":", "=", "!r !q", ": = !r !q"] {
        let source = format!("value = 'ok'\nprint(f\"\"\"{{value # {marker}\n}}\"\"\")\n");
        assert_eq!(execute(&source), "ok\n", "source {source:?}");
    }

    let conversion = "value = 'ok'\nprint(f\"\"\"{value # : = !q\n!r}\"\"\")\n";
    assert_eq!(execute(conversion), "'ok'\n");
    let debug = "value = 'ok'\nprint(f\"\"\"{value= # :\n!s}\"\"\")\n";
    assert_eq!(execute(debug), "value= # :\nok\n");
    let dynamic_spec = "width = 4\nprint(f\"\"\"{3:{width # : = !r !q\n}}\"\"\")\n";
    assert_eq!(execute(dynamic_spec), "   3\n");
}

#[test]
fn field_suffixes_do_not_capture_expression_operators_or_nested_colons() {
    let source = "def identity(value):\n    return value\nitems = [0, 1, 2, 3]\nvalue = 'ok'\nprint(f\"{value=}|{1 == 1}|{1 != 2}|{1 <= 2}|{2 >= 1}|{identity(value=3)}\")\nprint(f\"{ {'left': value}['left'] }|{items[1:3]}\")\n";
    assert_eq!(
        execute(source),
        "value='ok'|True|True|True|True|3\nok|[1, 2]\n"
    );
}

#[test]
fn debug_and_conversion_suffixes_accept_only_comments_or_the_field_end() {
    for source in [
        "value = 1\nprint(f\"{value=(2)}\")\n",
        "value = 1\nprint(f\"{value='text'}\")\n",
        "value = 1\nprint(f\"{value=[2]}\")\n",
    ] {
        let error = syntax_error(source);
        assert_eq!(
            error.message, "expected a conversion or the end after debug '='",
            "source {source:?}"
        );
    }
    let source = "value = 'ok'\nprint(f\"\"\"{value!r # suffix comment\n}\"\"\")\n";
    assert_eq!(execute(source), "'ok'\n");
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
fn numeric_format_contract_runs_through_fstring_fields() {
    let source = concat!(
        "print(f\"{1234:08,}|{0:05_}|{1234.5:012,.2f}\")\n",
        "print(f\"{1234.0:10_.2f}|{1.5:.0}|{1e100:#}\")\n",
        "print(f\"{0.005:.0%}|{-0.00001:z.2%}|{10 ** 1000:.2e}\")\n",
    );
    assert_eq!(
        execute(source),
        concat!(
            "0,001,234|0_000|0,001,234.50\n",
            "  1_234.00|2|1.e+100\n",
            "1%|0.00%|1.00e+1000\n",
        )
    );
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
    let source = "schema Bag via make_bag:\n    变量\nitems = [1]\nprint(f\"{[items, items]!r}\")\nprint(f\"{make_bag('é')!a}\")\n";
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
