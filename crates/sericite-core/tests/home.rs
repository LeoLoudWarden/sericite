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
fn captured_child_values_survive_dispose_and_outer_collection() {
    let mut kernel = Kernel::default();
    kernel.enable_rooted_disposal();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            concat!(
                "held = []\n",
                "def capture(value):\n",
                "    held.append(value)\n",
                "    return 1\n",
                "child = VM('from __addon__ import capture\\ncapture([1, 2, 3])', addons={'capture': capture})\n",
                "child.run()\n",
                "child.dispose()\n"
            ),
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let held = vm.register(&program, "held").unwrap().as_handle().unwrap();
    assert_eq!(meter.sequence(held).unwrap().elements().len(), 1);
    let captured = meter.sequence(held).unwrap().elements()[0]
        .as_handle()
        .unwrap();
    assert_eq!(meter.sequence(captured).unwrap().elements().len(), 3);
    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&program, &vm);
    kernel.run_collection(&roots).unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(meter.sequence(captured).unwrap().elements().len(), 3);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    drop(meter);
    kernel.run_collection(&EngineRoots::default()).unwrap();
    let meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn running_vm_dispose_stops_without_stale_execution_edges() {
    let mut kernel = Kernel::default();
    kernel.enable_rooted_disposal();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            concat!(
                "target = None\n",
                "def kill():\n",
                "    target.dispose()\n",
                "    return 1\n",
                "target = VM('from __addon__ import kill\\nprint(\"before\")\\nx = kill()\\nprint(\"after\", x)', addons={'kill': kill})\n",
                "result = target.run()\n"
            ),
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let result = vm
        .register(&program, "result")
        .unwrap()
        .as_string()
        .unwrap();
    assert_eq!(meter.string(result).unwrap().as_bytes(), b"before\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    drop(meter);
    kernel.run_collection(&EngineRoots::default()).unwrap();
    let meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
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
    let home = vm.home_handle().unwrap();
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
