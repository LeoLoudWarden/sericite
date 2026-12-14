use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::vm::RegisterVm;

fn session(source: &str, work: Option<u64>) -> HostSession {
    HostSession::new(
        source,
        ResourceLimits {
            max_work: work,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap()
}

fn execute(source: &str) -> String {
    let mut session = session(source, None);
    session.resume().unwrap();
    let output = String::from_utf8(session.view().unwrap().stdout).unwrap();
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    output
}

#[test]
fn dynamic_string_format_has_an_exact_runtime_work_boundary() {
    let source = "width = 10\nvalue = 'x'\nresult = f\"pre{value:{width}}post\"\nprint(result)\n";
    let mut baseline = session(source, None);
    baseline.resume().unwrap();
    let required = baseline.view().unwrap().work;
    assert_eq!(baseline.view().unwrap().stdout, b"prex         post\n");
    baseline.dispose().unwrap();

    let mut denied = session(source, Some(required - 1));
    let error = denied.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);

    let mut accepted = session(source, Some(required));
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().work, required);
    assert_eq!(accepted.view().unwrap().stdout, b"prex         post\n");
    assert_eq!(accepted.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn width_precision_and_final_text_limits_are_enforced() {
    for source in [
        "result = f\"{1:999999999999999999999999d}\"\n",
        "result = f\"{1.0:.999999999999999999999999f}\"\n",
    ] {
        let result = HostSession::new(
            source,
            ResourceLimits {
                max_text_codepoints: 5,
                ..ResourceLimits::default()
            },
            CompileLimits::default(),
            false,
        );
        let error = match result {
            Err(error) => error,
            Ok(mut session) => {
                let error = session.resume().unwrap_err();
                assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
                error
            }
        };
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    }

    let source = "width = 6\nresult = f\"pre{'x':{width}}post\"\nprint(result)\n";
    let mut denied = HostSession::new(
        source,
        ResourceLimits {
            max_text_codepoints: 12,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    let error = denied.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);

    let mut accepted = HostSession::new(
        source,
        ResourceLimits {
            max_text_codepoints: 13,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().stdout, b"prex     post\n");
    accepted.dispose().unwrap();
}

#[test]
fn format_work_scales_with_actual_padding_width() {
    let mut work = Vec::new();
    for width in [10, 1000] {
        let source = format!("value = 'x'\nresult = f\"{{value:{width}}}\"\nprint(result)\n");
        let mut session = session(&source, None);
        session.resume().unwrap();
        assert_eq!(session.view().unwrap().stdout.len(), width + 1);
        work.push(session.view().unwrap().work);
        session.dispose().unwrap();
    }
    assert!(work[1] > work[0]);
}

#[test]
fn dynamic_format_state_survives_collection_between_instructions() {
    let source = "width = 8\nvalue = {'key': 'é'}\nresult = f\"pre{value!r:{f'>{width}'}}post\"\nprint(result)\n";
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
    assert_eq!(vm.stdout().bytes(), "pre{'key': 'é'}post\n".as_bytes());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_dynamic_format_prefix_releases_live_state() {
    let source = "width = 8\nvalue = {'key': 'é'}\nresult = f\"pre{value!r:{f'>{width}'}}post\"\nprint(result)\n";
    for slices in 0..512 {
        let mut session = session(source, None);
        for _ in 0..slices {
            if session.step().unwrap() == Progress::Done(()) {
                break;
            }
        }
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }
}

#[test]
fn nested_format_uses_the_child_text_limit() {
    let child_source = "result = f\"{'cdef':>6}\"";
    let source = format!(
        "child = VM({child_source:?}, max_text_codepoints=4)\ntry:\n    child.run()\nexcept resource_exhausted:\n    print('caught')\n"
    );
    assert_eq!(execute(&source), "caught\n");
}
