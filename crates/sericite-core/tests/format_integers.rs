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
fn large_integer_format_has_an_exact_runtime_work_boundary() {
    let source =
        "value = 123456789012345678901234567890\nresult = f\"{value:#x}\"\nprint(result)\n";
    let mut baseline = session(source, None);
    baseline.resume().unwrap();
    let required = baseline.view().unwrap().work;
    assert_eq!(
        baseline.view().unwrap().stdout,
        b"0x18ee90ff6c373e0ee4e3f0ad2\n"
    );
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
fn integer_result_text_limit_has_an_exact_boundary() {
    let source = "result = f\"{255:#06x}\"\nprint(result)\n";
    let mut accepted = HostSession::new(
        source,
        ResourceLimits {
            max_text_codepoints: 6,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().stdout, b"0x00ff\n");
    accepted.dispose().unwrap();

    let mut denied = HostSession::new(
        source,
        ResourceLimits {
            max_text_codepoints: 5,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    let error = denied.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn character_format_rejects_surrogates_and_out_of_range_values() {
    for value in [55_296_u64, 0x11_0000, 4_294_967_296] {
        let source = format!("result = f\"{{{value}:c}}\"\n");
        let mut session = session(&source, None);
        let error = session.resume().unwrap_err();
        assert_eq!(error.kind, ErrorKind::ConversionError);
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }
}

#[test]
fn large_integer_state_survives_collection_between_instructions() {
    let source =
        "value = 123456789012345678901234567890\nresult = f\"pre{value:,d}post\"\nprint(result)\n";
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
        b"pre123,456,789,012,345,678,901,234,567,890post\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_integer_format_prefix_releases_live_state() {
    let source =
        "value = 123456789012345678901234567890\nresult = f\"pre{value:,d}post\"\nprint(result)\n";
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
