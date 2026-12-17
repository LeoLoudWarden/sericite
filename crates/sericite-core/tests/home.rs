use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::heap::Object;
use sericite_core::job::Progress;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

#[test]
fn home_identity_survives_exec_and_old_module_receipts_are_released() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('value = 40')\nvm.run()\nbefore_exec = True\nvm.exec('value += 2')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    while vm.register(&program, "before_exec").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let before = meter.vm(target).unwrap().home_handle().unwrap();
    vm.run(&program, &mut meter).unwrap();
    let after = meter.vm(target).unwrap().home_handle().unwrap();
    assert_eq!(before, after);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn collection_preserves_home_and_its_session_resources() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "value = [40]\nwrite_file('/value', '42')\nprint(value[0] + 2)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let home = vm.home_handle();
    loop {
        let progress = vm.step(&program, &mut meter).unwrap();
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        assert!(matches!(kernel.object(home).unwrap(), Object::Home(_)));
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if progress == Progress::Done(()) {
            break;
        }
    }
    assert_eq!(vm.stdout().bytes(), b"42\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
