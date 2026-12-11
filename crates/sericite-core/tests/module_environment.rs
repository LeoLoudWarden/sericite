use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::ErrorKind;
use sericite_core::job::Progress;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

#[test]
fn program_and_function_have_stable_home_identity() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "def answer():\n    return 42\nresult = answer()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let other = kernel
        .compile_root(root, "result = 1\n", CompileLimits::default())
        .unwrap();
    assert_ne!(program.identity(), other.identity());
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    assert_eq!(vm.run(&program, &mut meter), Ok(()));
    let function = vm
        .register(&program, "answer")
        .and_then(Value::as_function)
        .unwrap();
    assert_eq!(meter.function(function).unwrap().home(), program.identity());
    let result = vm.register(&program, "result").unwrap();
    assert_eq!(
        meter.bigint(result.as_bigint().unwrap()).unwrap().to_hex(),
        "2a"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    other.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn named_module_values_survive_done_collection_while_temporaries_are_reclaimed() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "result = [1]\nother = [2]\nother = None\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let mut temporary = None;
    while temporary.is_none() {
        vm.step(&program, &mut meter).unwrap();
        temporary = vm
            .register(&program, "other")
            .and_then(Value::as_sequence)
            .map(|(handle, _)| handle);
    }
    let temporary = temporary.unwrap();
    vm.run(&program, &mut meter).unwrap();
    let retained = vm
        .register(&program, "result")
        .and_then(Value::as_sequence)
        .unwrap()
        .0;
    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&program, &vm);
    kernel.run_collection(&roots).unwrap();
    assert!(kernel.object(retained).is_ok());
    assert!(kernel.object(temporary).is_err());
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn collection_after_done_has_a_finite_session() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "print(1)\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&program, &vm);
    kernel.run_collection(&roots).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn mismatched_frame_home_fails_closed_instead_of_using_other_program() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "result = 1\n", CompileLimits::default())
        .unwrap();
    let other = kernel
        .compile_root(root, "result = 2\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.step(&other, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InternalError);
    assert_eq!(vm.step(&program, &mut meter).unwrap(), Progress::Continue);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    other.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
