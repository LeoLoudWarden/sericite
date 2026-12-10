use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    }
}

fn execute(source: &str) -> Result<String, Error> {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let route = kernel.route(&[root])?;
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    let result = vm.run(&program, &mut meter);
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    result.map(|()| stdout)
}

#[test]
fn blank_workspace_has_a_root_and_reports_missing_paths() {
    let stdout = execute(
        "for path in ['', '/', '.', '../..', '/missing', 'a/b']:\n    print(path_exists(path))\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nTrue\nTrue\nTrue\nFalse\nFalse\n");
}

#[test]
fn read_errors_and_argument_errors_use_sericite_kinds() {
    let stdout = execute(
        "try:\n    read_file('/missing')\nexcept file_not_found:\n    print('missing')\ntry:\n    read_file('/')\nexcept is_directory:\n    print('directory')\n",
    )
    .unwrap();
    assert_eq!(stdout, "missing\ndirectory\n");
    for source in [
        "read_file()\n",
        "read_file('/a', '/b')\n",
        "read_file(1)\n",
        "path_exists()\n",
        "path_exists('/a', '/b')\n",
        "path_exists(None)\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
}

#[test]
fn every_vm_has_a_distinct_workspace_before_first_run() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "vm = VM('')\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let child = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child_workspace = meter.vm(child).unwrap().workspace().unwrap();
    assert_ne!(vm.workspace(), child_workspace);
    assert!(meter.vm(child).unwrap().child_account().is_some());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
