use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::{EngineError, EngineRoots};
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn session_roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

#[test]
fn cycles_and_shared_children_are_reachable_without_recursing_forever() {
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
    let items = vm.register(&program, "items").unwrap().as_handle().unwrap();
    drop(meter);
    let report = kernel.inspect_graph(&session_roots(&program, &vm)).unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert!(report.contains(items));
    assert!(report.reachable_objects() > 1);
    assert!(report.edges() >= report.reachable_objects() as u64);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn pending_sequence_output_is_traced_at_every_slice() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "value = [10, 20, 30]\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let mut saw_pending_sequence = false;
    loop {
        let report = {
            drop(meter);
            let report = kernel.inspect_graph(&session_roots(&program, &vm)).unwrap();
            meter = kernel.meter(kernel.route(&[root]).unwrap());
            report
        };
        if report.heap_objects() > 3 {
            saw_pending_sequence = true;
            assert_eq!(report.reachable_objects(), report.heap_objects());
        }
        if vm.step(&program, &mut meter).unwrap() == sericite_core::job::Progress::Done(()) {
            break;
        }
    }
    assert!(saw_pending_sequence);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn pending_float_conversion_keeps_all_temporary_handles_reachable() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "value = float('12345.678901234567890123')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let mut saw_conversion = false;
    loop {
        let report = {
            drop(meter);
            let report = kernel.inspect_graph(&session_roots(&program, &vm)).unwrap();
            meter = kernel.meter(kernel.route(&[root]).unwrap());
            report
        };
        if report.heap_objects() > 0 {
            saw_conversion = true;
            assert_eq!(report.reachable_objects(), report.heap_objects());
        }
        if vm.step(&program, &mut meter).unwrap() == sericite_core::job::Progress::Done(()) {
            break;
        }
    }
    assert!(saw_conversion);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn nested_vm_program_and_execution_are_traced_from_parent_roots() {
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
    loop {
        let report = {
            drop(meter);
            let report = kernel.inspect_graph(&session_roots(&program, &vm)).unwrap();
            meter = kernel.meter(kernel.route(&[root]).unwrap());
            report
        };
        if let Some(target) = vm.register(&program, "vm").and_then(Value::as_vm) {
            assert!(report.contains(target));
        }
        if vm.step(&program, &mut meter).unwrap() == sericite_core::job::Progress::Done(()) {
            break;
        }
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn external_values_are_roots_and_stale_handles_are_engine_errors() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let handle = kernel.parse_decimal(root, "42").unwrap();
    let mut roots = EngineRoots::default();
    roots.add_value(Value::BigInt(handle));
    let report = kernel.inspect_graph(&roots).unwrap();
    assert!(report.contains(handle));
    kernel.release(root, handle).unwrap();
    let error = kernel.inspect_graph(&roots).unwrap_err();
    assert!(matches!(error, EngineError::InvalidGraph(_)));
}

#[test]
fn engine_work_has_an_exact_boundary_without_charging_vm_work() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "value = [1]\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let vm_work = meter.account_work(root).unwrap();
    drop(meter);
    let report = kernel.inspect_graph(&session_roots(&program, &vm)).unwrap();
    let first = report.work();
    assert!(first > 0);
    let meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(meter.account_work(root).unwrap(), vm_work);
    drop(meter);

    let next = kernel.engine_work_used() + first;
    kernel.set_engine_work_limit(Some(next - 1));
    let error = kernel
        .inspect_graph(&session_roots(&program, &vm))
        .unwrap_err();
    assert_eq!(error, EngineError::WorkLimitExceeded);
    let meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(meter.account_work(root).unwrap(), vm_work);
    drop(meter);
    kernel.set_engine_work_limit(Some(kernel.engine_work_used() + first));
    let report = kernel.inspect_graph(&session_roots(&program, &vm)).unwrap();
    assert_eq!(report.work(), first);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
