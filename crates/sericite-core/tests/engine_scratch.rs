use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::disposal::DisposalJob;
use sericite_core::engine::{EngineError, EngineRoots};
use sericite_core::heap::VmState;
use sericite_core::job::Progress;
use sericite_core::vm::RegisterVm;

fn roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

fn simple_program() -> (Kernel, sericite_core::compiler::CompiledProgram, RegisterVm) {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "value = [1]\nvalue = 0\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    (kernel, program, vm)
}

#[test]
fn graph_and_collection_receipts_return_scratch_when_dropped() {
    let (mut kernel, program, vm) = simple_program();
    assert_eq!(kernel.engine_scratch_used(), 0);
    let graph = kernel.inspect_graph(&roots(&program, &vm)).unwrap();
    assert!(graph.scratch_bytes() > 0);
    assert_eq!(kernel.engine_scratch_used(), 0);

    let roots = roots(&program, &vm);
    let mut job = kernel.begin_collection(&roots);
    job.step(&mut kernel).unwrap();
    assert!(kernel.engine_scratch_used() > 0);
    drop(job);
    assert_eq!(kernel.engine_scratch_used(), 0);
}

#[test]
fn first_collection_allocation_has_an_exact_scratch_boundary() {
    let (mut kernel, program, vm) = simple_program();
    let roots = roots(&program, &vm);
    let mut job = kernel.begin_collection(&roots);
    kernel.set_engine_scratch_limit(Some(0));
    assert_eq!(
        job.step(&mut kernel).unwrap_err(),
        EngineError::ScratchLimitExceeded
    );
    drop(job);
    assert_eq!(kernel.engine_scratch_used(), 0);

    kernel.set_engine_scratch_limit(None);
    let mut job = kernel.begin_collection(&roots);
    job.step(&mut kernel).unwrap();
    let required = kernel.engine_scratch_used();
    drop(job);
    assert_eq!(kernel.engine_scratch_used(), 0);

    let mut denied = kernel.begin_collection(&roots);
    kernel.set_engine_scratch_limit(Some(required - 1));
    assert_eq!(
        denied.step(&mut kernel).unwrap_err(),
        EngineError::ScratchLimitExceeded
    );
    drop(denied);
    let mut accepted = kernel.begin_collection(&roots);
    kernel.set_engine_scratch_limit(Some(required));
    accepted.step(&mut kernel).unwrap();
    assert_eq!(kernel.engine_scratch_used(), required);
}

#[test]
fn disposal_scratch_rejection_happens_before_vm_mutation_and_can_resume() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "child = VM('value = [1]')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let child = vm.register(&program, "child").unwrap().as_vm().unwrap();
    drop(meter);

    let mut disposal = DisposalJob::new(child, false);
    kernel.set_engine_scratch_limit(Some(0));
    assert_eq!(
        disposal.step_engine(&mut kernel).unwrap_err(),
        EngineError::ScratchLimitExceeded
    );
    let meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(meter.vm(child).unwrap().state(), VmState::Ready);
    drop(meter);

    kernel.set_engine_scratch_limit(None);
    let report = loop {
        match disposal.step_engine(&mut kernel).unwrap() {
            Progress::Continue => {}
            Progress::Done(report) => break report,
        }
    };
    assert!(report.objects >= 2);
    assert!(kernel.engine_scratch_used() > 0);
    drop(disposal);
    assert_eq!(kernel.engine_scratch_used(), 0);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
