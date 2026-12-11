use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::{CompileLimits, CompiledProgram};
use sericite_core::engine::EngineRoots;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::heap::Handle;
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::value::Value;
use sericite_core::vfs::WORKSPACE_OVERHEAD_BYTES;
use sericite_core::vm::RegisterVm;

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    }
}

fn detached_file(limits: ResourceLimits) -> (Kernel, CompiledProgram, RegisterVm, Handle) {
    let mut kernel = Kernel::new(limits);
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "fs = VFS()\nfs.write_file('/file.txt', 'abc')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let fs = vm.register(&program, "fs").and_then(Value::as_vfs).unwrap();
    (kernel, program, vm, fs)
}

#[test]
fn moving_a_workspace_charges_only_net_live_growth_and_real_allocation() {
    let (mut kernel, program, vm, fs) = detached_file(limits());
    let root = kernel.root();
    let root_before = kernel.account(root).unwrap().live_heap_bytes();
    let allocated_before = kernel.account(root).unwrap().allocation_bytes();
    let objects_before = kernel.account(root).unwrap().heap_objects();
    let child = kernel.create_child(root, limits()).unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let attached = meter.consume_workspace_for_vm(fs, child).unwrap();
    let child_live = meter.live_heap_bytes(child).unwrap();
    assert_eq!(
        meter.live_heap_bytes(root).unwrap(),
        root_before + WORKSPACE_OVERHEAD_BYTES
    );
    assert!(child_live > WORKSPACE_OVERHEAD_BYTES);
    drop(meter);
    assert_eq!(
        kernel.account(root).unwrap().allocation_bytes(),
        allocated_before + WORKSPACE_OVERHEAD_BYTES
    );
    assert_eq!(
        kernel.account(root).unwrap().heap_objects(),
        objects_before + 1
    );
    assert_eq!(
        kernel.account(child).unwrap().allocation_bytes(),
        WORKSPACE_OVERHEAD_BYTES
    );
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    assert_eq!(
        meter.require_detached_workspace(fs).unwrap_err().kind,
        ErrorKind::RuntimeError
    );
    meter.release(attached).unwrap();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn target_rejection_preserves_the_detached_handle_and_file_tree() {
    let (mut kernel, program, vm, fs) = detached_file(limits());
    let root = kernel.root();
    let before = kernel.account(root).unwrap().live_heap_bytes();
    let child = kernel
        .create_child(
            root,
            ResourceLimits {
                max_live_heap_bytes: 0,
                ..limits()
            },
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let error = meter.consume_workspace_for_vm(fs, child).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
    assert_eq!(meter.live_heap_bytes(root).unwrap(), before);
    meter.require_detached_workspace(fs).unwrap();
    assert_eq!(meter.workspace(fs).unwrap().file_count(), 1);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn returned_workspace_survives_vm_disposal_and_final_session_cleanup() {
    let mut session = HostSession::new(
        "fs = VFS()\nfs.write_file('/value.txt', 'kept')\nvm = VM('x = 1', fs=fs)\nvm.run()\nreturned = vm.take_fs()\nvm.dispose()\nprint(returned.read_file('/value.txt'))\n",
        limits(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"kept\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn collection_between_every_transfer_slice_preserves_handles_and_files() {
    let source = "fs = VFS()\nfs.write_file('/main.sericite', \"write_file('/result.txt', 'done')\")\nvm = VM(entry_file='/main.sericite', fs=fs)\nvm.run()\nreturned = vm.take_fs()\nvm.dispose()\nprint(returned.read_file('/result.txt'))\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), "done\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
