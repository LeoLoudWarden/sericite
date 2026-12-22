use crate::Kernel;
use crate::accounting::Meter;
use crate::compiler::CompileLimits;
use crate::engine::EngineRoots;
use crate::error::Error;
use crate::heap::Handle;
use crate::job::Progress;
use crate::module::ModuleLoadState;
use crate::value::Value;
use crate::vfs::mutation::{WorkspaceMutationJob, WorkspaceMutationKind};
use crate::vm::RegisterVm;

fn host_string(text: &str, meter: &mut Meter<'_>) -> Result<Handle, Error> {
    let output = meter.allocate_string(text.len())?;
    for &byte in text.as_bytes() {
        if let Err(error) = meter.write_render_byte(output, byte) {
            meter.release(output)?;
            return Err(error);
        }
    }
    Ok(output)
}

fn write_file(
    workspace: Handle,
    path: &str,
    text: &str,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    let path = host_string(path, meter)?;
    let text = match host_string(text, meter) {
        Ok(text) => text,
        Err(error) => {
            meter.release(path)?;
            return Err(error);
        }
    };
    let mut job = match WorkspaceMutationJob::new(
        WorkspaceMutationKind::WriteFile,
        path,
        Some(text),
        meter,
    ) {
        Ok(job) => job,
        Err(error) => {
            meter.release(path)?;
            meter.release(text)?;
            return Err(error);
        }
    };
    let result = (|| {
        loop {
            match job.step(workspace, meter)? {
                Progress::Continue => {}
                Progress::Done(Value::None) => return Ok(()),
                Progress::Done(_) => return Err(Error::internal("file write returned a value")),
            }
        }
    })();
    let aborted = if result.is_err() {
        job.abort(meter)
    } else {
        Ok(())
    };
    let path_result = meter.release(path);
    let text_result = meter.release(text);
    result.and(aborted).and(path_result).and(text_result)
}

fn write_source_file(vm: &RegisterVm, path: &str, text: &str, meter: &mut Meter<'_>) {
    let home = meter.heap.home(vm.home_handle().unwrap()).unwrap().state();
    let workspace = home.borrow().workspace.unwrap();
    write_file(workspace, path, text, meter).unwrap();
}

fn assert_no_loading(vm: &RegisterVm, name: &str, meter: &mut Meter<'_>) {
    let home = meter.heap.home(vm.home_handle().unwrap()).unwrap().state();
    let registered = home.borrow().module_named(name);
    assert!(
        registered.is_none(),
        "module still registered: {name} ({:?})",
        registered.map(|module| module.state.borrow().state())
    );
}

#[test]
fn syntax_failure_is_not_cached_and_can_be_retried() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = "try:\n    import util\nexcept syntax_error:\n    pass\nbefore = True\nimport util\nprint(util.value)\n";
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(&vm, "/util.sericite", "def broken(:\n", &mut meter);
    while vm.register(&program, "before").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_no_loading(&vm, "util", &mut meter);
    write_source_file(&vm, "/util.sericite", "value = 9\n", &mut meter);
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"9\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn runtime_failure_is_not_cached_and_can_be_retried() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = "try:\n    import util\nexcept raise_error:\n    pass\nbefore = True\nimport util\nprint(util.value)\n";
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(&vm, "/util.sericite", "raise 'bad'\n", &mut meter);
    while vm.register(&program, "before").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_no_loading(&vm, "util", &mut meter);
    write_source_file(&vm, "/util.sericite", "value = 8\n", &mut meter);
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"8\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn circular_import_is_catchable_and_does_not_leave_loading_state() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = "try:\n    import a\nexcept import_error:\n    pass\nbefore = True\nimport a\nprint(a.value)\n";
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(&vm, "/a.sericite", "import a\n", &mut meter);
    while vm.register(&program, "before").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_no_loading(&vm, "a", &mut meter);
    write_source_file(&vm, "/a.sericite", "value = 7\n", &mut meter);
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"7\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn module_and_its_environment_survive_collection_at_every_slice() {
    let source = "import util\nimport util\nprint(util.answer)\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(
        &vm,
        "/util.sericite",
        "print('load')\nanswer = 42\n",
        &mut meter,
    );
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
    assert_eq!(vm.stdout().bytes(), b"load\n42\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn loading_module_is_visible_until_successful_return_only() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = "import util\nprint(util.answer)\n";
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(&vm, "/util.sericite", "answer = 42\n", &mut meter);
    while !vm.is_done() {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_eq!(vm.stdout().bytes(), b"42\n");
    let home = meter.heap.home(vm.home_handle().unwrap()).unwrap().state();
    assert_eq!(
        home.borrow()
            .module_named("util")
            .map(|module| module.state.borrow().state()),
        Some(ModuleLoadState::Loaded)
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn failed_from_package_submodule_is_not_cached_and_can_be_retried() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = "try:\n    from pkg import child\nexcept raise_error:\n    pass\nbefore = True\nfrom pkg import child\nimport pkg.child\nprint(child.value, pkg.child == child)\n";
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(&vm, "/pkg/__init__.sericite", "", &mut meter);
    write_source_file(&vm, "/pkg/child.sericite", "raise 'bad'\n", &mut meter);
    while vm.register(&program, "before").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_no_loading(&vm, "pkg.child", &mut meter);
    write_source_file(&vm, "/pkg/child.sericite", "value = 20\n", &mut meter);
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"20 True\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn package_parent_child_and_dynamic_attributes_survive_collection_at_every_slice() {
    let source = "from pkg import child, answer\nimport pkg.child\nprint(child.value, answer, pkg.child == child)\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(&vm, "/pkg/__init__.sericite", "answer = 42\n", &mut meter);
    write_source_file(&vm, "/pkg/child.sericite", "value = 7\n", &mut meter);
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
    assert_eq!(vm.stdout().bytes(), b"7 42 True\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn failed_relative_child_and_parent_can_be_retried() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = "try:\n    import pkg\nexcept raise_error:\n    pass\nbefore = True\nimport pkg.child\nprint(pkg.child.value)\n";
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(
        &vm,
        "/pkg/__init__.sericite",
        "from . import child\n",
        &mut meter,
    );
    write_source_file(&vm, "/pkg/child.sericite", "raise 'bad'\n", &mut meter);
    while vm.frame_depth() != 1 || vm.register(&program, "before").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_no_loading(&vm, "pkg.child", &mut meter);
    assert_no_loading(&vm, "pkg", &mut meter);
    write_source_file(&vm, "/pkg/child.sericite", "value = 25\n", &mut meter);
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"25\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn parent_failure_after_child_success_does_not_leave_stale_parent() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = "try:\n    import pkg\nexcept raise_error:\n    pass\nbefore = True\nimport pkg.child\nprint(pkg.child.value)\n";
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(
        &vm,
        "/pkg/__init__.sericite",
        "from . import child\nraise 'bad'\n",
        &mut meter,
    );
    write_source_file(&vm, "/pkg/child.sericite", "value = 26\n", &mut meter);
    while vm.frame_depth() != 1 || vm.register(&program, "before").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_no_loading(&vm, "pkg", &mut meter);
    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&program, &vm);
    kernel.run_collection(&roots).unwrap();
    meter = kernel.meter(kernel.route(&[root]).unwrap());
    write_source_file(&vm, "/pkg/__init__.sericite", "", &mut meter);
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"26\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn loading_package_and_comma_children_survive_collection_at_every_slice() {
    let source = "import pkg\nprint(pkg.child.value, pkg.other.value, pkg.answer)\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    write_source_file(
        &vm,
        "/pkg/__init__.sericite",
        "answer = 42\nfrom . import child, other, answer\n",
        &mut meter,
    );
    write_source_file(&vm, "/pkg/child.sericite", "value = 9\n", &mut meter);
    write_source_file(&vm, "/pkg/other.sericite", "value = 10\n", &mut meter);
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
    assert_eq!(vm.stdout().bytes(), b"9 10 42\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
