use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::{EngineError, EngineRoots};
use sericite_core::gc::CollectionPolicy;
use sericite_core::job::Progress;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

#[test]
fn unreachable_cycle_releases_live_but_not_cumulative_accounting() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "temporary = [0]\ntemporary[0] = temporary\ntemporary = 0\nvalue = 1\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let live_before = meter.live_heap_bytes(root).unwrap();
    let work_before = meter.account_work(root).unwrap();
    drop(meter);
    let allocated_before = kernel.account(root).unwrap().allocation_bytes();
    let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
    assert_eq!(report.reclaimed(), 1);
    assert!(report.reclaimed_bytes() > 0);
    let meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(
        meter.live_heap_bytes(root).unwrap(),
        live_before - report.reclaimed_bytes()
    );
    assert_eq!(meter.account_work(root).unwrap(), work_before);
    drop(meter);
    assert_eq!(
        kernel.account(root).unwrap().allocation_bytes(),
        allocated_before
    );
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn reachable_cycles_and_shared_objects_survive_collection() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "shared = [1]\nitems = [shared, shared]\nitems[0] = items\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
    assert_eq!(report.reclaimed(), 0);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn collection_at_a_pending_safe_point_preserves_execution() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "value = float('12345.678901234567890123')\nprint(value)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    for _ in 0..8 {
        vm.step(&program, &mut meter).unwrap();
    }
    drop(meter);
    let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
    assert_eq!(report.reclaimed(), 0);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "12345.678901234567\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn reachable_vm_objects_survive_collection() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('items = [1, 2]')\noutput = vm.run()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    kernel.run_collection(&roots(&program, &vm)).unwrap();
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    assert!(kernel.object(target).is_ok());
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 1);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn collection_is_incremental_and_resumes_after_engine_budget_exhaustion() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "a = [1, 2, 3]\nb = [4, 5, 6]\na = 0\nb = 0\nvalue = 1\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    let roots = roots(&program, &vm);
    let mut job = kernel.begin_collection(&roots);
    kernel.set_engine_work_limit(Some(kernel.engine_work_used() + 3));
    let denied = loop {
        let before = kernel.engine_work_used();
        match job.step(&mut kernel) {
            Ok(Progress::Continue) => {
                assert!(kernel.engine_work_used() - before <= 1);
            }
            Ok(Progress::Done(_)) => panic!("collection should exhaust its test budget"),
            Err(EngineError::WorkLimitExceeded) => break true,
            Err(error) => panic!("unexpected collection error: {error:?}"),
        }
    };
    assert!(denied);
    kernel.set_engine_work_limit(None);
    let report = loop {
        let before = kernel.engine_work_used();
        match job.step(&mut kernel).unwrap() {
            Progress::Continue => assert!(kernel.engine_work_used() - before <= 1),
            Progress::Done(report) => break report,
        }
    };
    assert_eq!(report.reclaimed(), 2);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn collecting_between_every_instruction_preserves_live_temporaries() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "value = [1, 2]\nprint(*[value, '绢'], sep='..', end='!')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
        assert!(report.reclaimed() <= 1);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "[1, 2]..绢!"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn unreachable_vm_tree_is_collected_and_descendant_slots_are_released() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "parent = VM(\"child = VM('x = 1')\")\noutput = parent.run()\nparent = 0\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 2);
    let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
    assert!(report.reclaimed() >= 2);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn unreachable_cycle_containing_vm_handles_is_collected() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "a = VM('x = 1')\nb = VM('x = 1')\ncycle = [a, b]\ncycle[0] = cycle\na = 0\nb = 0\ncycle = 0\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 2);
    let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
    assert!(report.reclaimed() >= 3);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn externally_rooted_descendant_retains_unreachable_named_ancestors() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "parent = VM(\"child = VM('x = 1')\")\noutput = parent.run()\nparent = 0\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let (parent, child) = loop {
        vm.step(&program, &mut meter).unwrap();
        if let Some(parent) = vm.register(&program, "parent")
            && let Some(parent_handle) = parent.as_vm()
            && let Some(child) = meter.vm_register(parent_handle, "child").unwrap()
        {
            break (parent, child);
        }
    };
    vm.run(&program, &mut meter).unwrap();
    assert!(
        vm.register(&program, "parent")
            .unwrap()
            .as_bigint()
            .is_some()
    );
    drop(meter);
    let mut roots = roots(&program, &vm);
    roots.add_value(child);
    kernel.run_collection(&roots).unwrap();
    assert!(kernel.object(parent.as_vm().unwrap()).is_ok());
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 2);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert!(parent.as_vm().is_some());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn allocation_threshold_policy_is_host_driven_and_does_not_change_vm_work() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "value = [1]\nvalue = 0\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let work = meter.account_work(root).unwrap();
    drop(meter);
    assert!(!kernel.should_collect());
    kernel.set_collection_policy(CollectionPolicy {
        min_allocation_bytes: Some(0),
    });
    assert!(kernel.should_collect());
    let report = kernel.maybe_collect(&roots(&program, &vm)).unwrap();
    assert_eq!(report.unwrap().reclaimed(), 1);
    assert!(!kernel.should_collect());
    assert!(
        kernel
            .maybe_collect(&roots(&program, &vm))
            .unwrap()
            .is_none()
    );
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(meter.account_work(root).unwrap(), work);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn foreign_terminal_session_homes_survive_full_and_incremental_collection() {
    for incremental in [false, true] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "write_file('/parent', 'parent')\ndef spin():\n    while True:\n        pass\nchild = VM(\"write_file('/child', 'child')\\nprint('child output')\\nfrom __addon__ import spin\\nspin()\", addons={'spin': spin}, max_work=80)\ntry:\n    child.run()\nexcept resource_exhausted:\n    pass\ncollected = True\nsnapshot = child.snapshot()\nprint(snapshot['stdout'], end='')\nprint(child.stdout(), end='')\nreturned = child.take_fs()\nprint(returned.read_file('/child'))\nprint(read_file('/parent'))\nchild.dispose()\n",
                CompileLimits::default(),
            )
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        while vm.register(&program, "collected").is_none() {
            vm.step(&program, &mut meter).unwrap();
        }
        let target = vm
            .register(&program, "child")
            .and_then(Value::as_vm)
            .unwrap();
        let parent_home = vm.home_handle().unwrap();
        let child_home = meter.vm(target).unwrap().home_handle().unwrap();
        drop(meter);
        let roots = roots(&program, &vm);
        if incremental {
            let mut job = kernel.begin_collection(&roots);
            kernel.set_engine_work_limit(Some(kernel.engine_work_used() + 3));
            loop {
                match job.step(&mut kernel) {
                    Ok(Progress::Continue) => {}
                    Ok(Progress::Done(_)) => {
                        panic!("incremental collection unexpectedly completed within its budget")
                    }
                    Err(EngineError::WorkLimitExceeded) => break,
                    Err(error) => panic!("unexpected collection error: {error:?}"),
                }
            }
            kernel.set_engine_work_limit(None);
            loop {
                if let Progress::Done(_) = job.step(&mut kernel).unwrap() {
                    break;
                }
            }
        } else {
            kernel.run_collection(&roots).unwrap();
        }
        assert!(
            kernel.object(parent_home).is_ok(),
            "incremental={incremental}"
        );
        assert!(
            kernel.object(child_home).is_ok(),
            "incremental={incremental}"
        );
        assert!(kernel.object(target).is_ok(), "incremental={incremental}");
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        vm.run(&program, &mut meter).unwrap();
        assert_eq!(
            String::from_utf8(vm.stdout().bytes()).unwrap(),
            "child output\nchild output\nchild\nparent\n",
            "incremental={incremental}"
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
        assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
    }
}

#[test]
fn bound_native_receiver_survives_collection_between_every_slice() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "fs = VFS()\nfs.write_file('/answer.txt', '42')\nread = fs.read_file\nprint(read('/answer.txt'))\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        kernel.run_collection(&roots(&program, &vm)).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), "42\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn unused_bound_method_releases_function_cell_and_receiver() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "fs = VFS()\nread = fs.read_file\nfs = 0\nread = 0\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
    assert!(report.reclaimed() >= 3);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn direct_vm_methods_survive_collection_between_every_slice() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM(\"print('ok')\")\nrun = vm.run\nrun()\nread = vm.stdout\nprint(read(), end='')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        kernel.run_collection(&roots(&program, &vm)).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), "ok\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
