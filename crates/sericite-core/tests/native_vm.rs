use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::heap::VmState;
use sericite_core::isa::NativeFunction;
use sericite_core::job::Progress;
use sericite_core::native::NativeCallJob;
use sericite_core::value::{ReturnPayload, Value};
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .map(|(stdout, _)| stdout)
}

fn execute_with_limits(source: &str, limits: ResourceLimits) -> Result<(String, u64), Error> {
    let mut kernel = Kernel::new(limits);
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let route = kernel.route(&[root])?;
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    let result = vm.run(&program, &mut meter);
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    let work = meter.account_work(root)?;
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    result.map(|()| (stdout, work))
}

#[test]
fn vm_handle_owns_an_independent_source_copy() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM(\"value = 'ab\" + '绢🙂' + \"'\")\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let handle = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let object = meter.vm(handle).unwrap();
    assert_eq!(object.state(), VmState::Ready);
    let expected = "value = 'ab绢🙂'";
    assert_eq!(object.source().as_bytes(), expected.as_bytes());
    assert_eq!(object.source().len(), expected.chars().count() as u64);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn dispose_is_idempotent_and_preserves_a_tombstone_until_parent_cleanup() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('x = 1')\nvm.dispose()\nvm.dispose()\nprint('ok')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"ok\n");
    let handle = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let object = meter.vm(handle).unwrap();
    assert_eq!(object.state(), VmState::Disposed);
    assert!(object.source().is_empty());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
}

#[test]
fn vm_aliases_compare_by_identity_and_handles_are_truthy() {
    let stdout = execute(
        "vm = VM('x = 1')\nalias = vm\nother = VM('x = 1')\nprint(vm == alias)\nprint(vm == other)\nprint(not vm)\nprint(vm)\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nFalse\nFalse\n<VM>\n");
}

#[test]
fn native_calls_validate_arity_and_operand_types() {
    for source in [
        "vm = VM()\n",
        "vm = VM(1)\n",
        "vm = VM('a', 'b')\n",
        "vm = VM('x = 1')\nvm.dispose(1)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
    for source in ["value = 1.dispose()\n", "value = 'x'.dispose()\n"] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::AttributeError, "source {source:?}");
    }
}

#[test]
fn native_vm_construction_has_an_exact_work_boundary() {
    let source = "vm = VM('x = 42')\n";
    let (_, required) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let (_, actual) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(actual, required);
}

#[test]
fn native_vm_copy_slices_are_bounded_and_abort_releases_the_handle() {
    for abort_after in [None, Some(1), Some(4), Some(5)] {
        let mut kernel = Kernel::new(ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        });
        let root = kernel.root();
        let program = kernel
            .compile_root(root, "source = 'x=1'\n", CompileLimits::default())
            .unwrap();
        let source = program
            .code
            .constants
            .iter()
            .find_map(|value| value.as_string())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let registers = [Some(Value::String(source))];
        let arguments = [0_u32];
        let mut job = NativeCallJob::call(
            NativeFunction::Vm,
            None,
            &arguments,
            &registers,
            true,
            &mut meter,
        )
        .unwrap();
        let mut steps = 0;
        let output = loop {
            let before = meter.account_work(root).unwrap();
            let progress = job
                .step_with(&program, &mut Default::default(), source, &mut meter)
                .unwrap();
            steps += 1;
            let charged = meter.account_work(root).unwrap() - before;
            if steps <= 3 {
                assert!(charged <= 1);
            }
            if abort_after == Some(steps) {
                job.abort(&mut meter).unwrap();
                break None;
            }
            if let Progress::Done(ReturnPayload::Value(value)) = progress {
                break Some(value.as_vm().unwrap());
            }
        };
        if let Some(handle) = output {
            let before = meter.live_heap_bytes(root).unwrap();
            let allocated = meter.account_work(root).unwrap();
            let source_bytes = meter.vm(handle).unwrap().source().as_bytes().len() as u64;
            let child = meter.vm(handle).unwrap().child_account().unwrap();
            let child_live = meter.live_heap_bytes(child).unwrap();
            assert!(child_live > 0);
            meter.dispose_vm(handle).unwrap();
            assert_eq!(
                before - meter.live_heap_bytes(root).unwrap(),
                source_bytes + child_live
            );
            assert_eq!(meter.live_heap_bytes(child).unwrap(), 0);
            assert_eq!(meter.account_work(root).unwrap(), allocated);
            meter.release(handle).unwrap();
        }
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
