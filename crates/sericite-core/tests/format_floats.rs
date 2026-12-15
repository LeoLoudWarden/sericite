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

#[test]
fn float_format_has_an_exact_runtime_work_boundary() {
    let source = "value = 3.14159\nwidth = 10\nresult = f\"{value:{width}.2f}\"\nprint(result)\n";
    let mut baseline = session(source, None);
    baseline.resume().unwrap();
    let required = baseline.view().unwrap().work;
    assert_eq!(baseline.view().unwrap().stdout, b"      3.14\n");
    baseline.dispose().unwrap();

    let mut denied = session(source, Some(required - 1));
    let error = denied.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);

    let mut accepted = session(source, Some(required));
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().work, required);
    assert_eq!(accepted.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn common_float_formats_fit_exact_result_limits() {
    let cases = [
        ("result = f\"{1.0:f}\"\nprint(result)\n", "1.000000\n"),
        ("result = f\"{1.0:e}\"\nprint(result)\n", "1.000000e+00\n"),
        ("result = f\"{1.25:.2}\"\nprint(result)\n", "1.2\n"),
        ("result = f\"{0.00123:.0g}\"\nprint(result)\n", "0.001\n"),
    ];
    for (source, expected) in cases {
        let text_limit = expected.len() as u64 - 1;
        let mut accepted = HostSession::new(
            source,
            ResourceLimits {
                max_text_codepoints: text_limit,
                ..ResourceLimits::default()
            },
            CompileLimits::default(),
            false,
        )
        .unwrap();
        accepted.resume().unwrap();
        assert_eq!(accepted.view().unwrap().stdout, expected.as_bytes());
        accepted.dispose().unwrap();

        let mut denied = HostSession::new(
            source,
            ResourceLimits {
                max_text_codepoints: text_limit - 1,
                ..ResourceLimits::default()
            },
            CompileLimits::default(),
            false,
        )
        .unwrap();
        let error = denied.resume().unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
        assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);
    }
}

#[test]
fn float_format_work_scales_with_actual_padding_width() {
    let mut work = Vec::new();
    for width in [10, 1000] {
        let source = format!("value = 1.25\nresult = f\"{{value:{width}.2f}}\"\nprint(result)\n");
        let mut session = session(&source, None);
        session.resume().unwrap();
        assert_eq!(session.view().unwrap().stdout.len(), width + 1);
        work.push(session.view().unwrap().work);
        session.dispose().unwrap();
    }
    assert!(work[1] > work[0]);
}

#[test]
fn second_rounding_carry_survives_collection_between_instructions() {
    let source =
        "value = 99.9\nwidth = 8\nresult = f\"pre{value:{width}.2g}post\"\nprint(result)\n";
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
    assert_eq!(vm.stdout().bytes(), b"pre   1e+02post\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_float_format_prefix_releases_live_state() {
    let source =
        "value = 99.9\nwidth = 8\nresult = f\"pre{value:{width}.2g}post\"\nprint(result)\n";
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
fn integer_float_presentations_do_not_narrow_through_binary64() {
    let source = "print(f\"{10 ** 30:.0f}\")\nprint(f\"{2 ** 80 + 1:.0f}\")\nprint(f\"{-(10 ** 30):.0f}\")\n";
    let mut session = session(source, None);
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        b"1000000000000000000000000000000\n1208925819614629174706177\n-1000000000000000000000000000000\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}
