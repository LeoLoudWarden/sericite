use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{ErrorKind, ResourceKind};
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
fn conversions_debug_forms_and_specs_fail_closed_until_their_milestones() {
    for source in [
        "value = f\"{1!s}\"\n",
        "value = f\"{1!r}\"\n",
        "value = f\"{1!a}\"\n",
        "value = f\"{1:d}\"\n",
        "value = f\"{1=}\"\n",
    ] {
        let error = match HostSession::new(
            source,
            ResourceLimits::default(),
            CompileLimits::default(),
            false,
        ) {
            Ok(_) => panic!("unfinished f-string feature was accepted: {source:?}"),
            Err(error) => error,
        };
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
    }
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
fn pending_fstring_values_survive_collection_between_instructions() {
    let source = "items = [12345678901234567890, {'key': 'value'}]\ntext = f\"pre{items}post\"\nprint(text)\n";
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
    assert_eq!(
        vm.stdout().bytes(),
        b"pre[12345678901234567890, {'key': 'value'}]post\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_fstring_prefix_releases_all_live_state() {
    let source = "items = [12345678901234567890, {'key': 'value'}]\ntext = f\"pre{items}post\"\nprint(text)\n";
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
