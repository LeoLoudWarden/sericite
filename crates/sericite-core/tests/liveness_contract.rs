use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::vm::RegisterVm;

fn large_source() -> String {
    let mut source = String::new();
    for index in 0..80 {
        source.push_str(&format!("v{index} = {index}\n"));
    }
    source.push_str("value = [");
    for index in 0..80 {
        if index != 0 {
            source.push_str(", ");
        }
        source.push_str(&format!("v{index}"));
    }
    source.push_str("]\ni = 0\nwhile i < 2:\n    value[i] = i\n    i = i + 1\nprint(value)\n");
    source
}

fn roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

#[test]
fn multiword_liveness_has_an_exact_compile_budget_and_cleans_on_failure() {
    let source = large_source();
    let mut baseline = Kernel::default();
    let root = baseline.root();
    let program = baseline
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let required = program.compile_work();
    assert!(program.code.live_words >= 2);
    let route = baseline.route(&[root]).unwrap();
    let mut meter = baseline.meter(route);
    let vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();

    let mut denied = Kernel::default();
    let error = denied
        .compile_root(
            root,
            &source,
            CompileLimits {
                max_compile_work: required - 1,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.account(root).unwrap().work_used(), 0);
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut accepted = Kernel::default();
    let program = accepted
        .compile_root(
            root,
            &source,
            CompileLimits {
                max_compile_work: required,
                ..CompileLimits::default()
            },
        )
        .unwrap();
    assert_eq!(program.compile_work(), required);
    let route = accepted.route(&[root]).unwrap();
    let mut meter = accepted.meter(route);
    let vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn collecting_between_instructions_preserves_multiword_live_temporaries() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &large_source(), CompileLimits::default())
        .unwrap();
    assert!(program.code.live_words >= 2);
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
        assert_eq!(report.reclaimed(), 0);
        assert_eq!(kernel.engine_scratch_used(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    assert!(stdout.starts_with("[0, 1, 2, 3"));
    assert!(stdout.ends_with("]\n"));
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn empty_program_has_a_valid_zero_word_liveness_view() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "", CompileLimits::default())
        .unwrap();
    assert_eq!(program.code.live_words, 0);
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    kernel.run_collection(&roots(&program, &vm)).unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
