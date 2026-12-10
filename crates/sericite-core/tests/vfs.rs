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
    execute_with_limits(source, limits())
}

fn execute_with_limits(source: &str, limits: ResourceLimits) -> Result<String, Error> {
    let mut kernel = Kernel::new(limits);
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

#[test]
fn write_overwrite_read_and_delete_normalize_paths_and_prune_directories() {
    let stdout = execute(
        "write_file('notes/./draft.txt', 'first')\nprint(read_file('../../notes/draft.txt'))\nprint(path_exists('/notes'))\nwrite_file('/notes/draft.txt', '绢🙂')\nprint(read_file('/notes/draft.txt'))\nprint(write_file('/other/a.txt', 'x'))\ndelete_file('/notes/./draft.txt')\nprint(path_exists('/notes/draft.txt'))\nprint(path_exists('/notes'))\nprint(path_exists('/'))\ntry:\n    delete_file('/notes/draft.txt')\nexcept file_not_found:\n    print('already deleted')\nprint(read_file('/other/a.txt'))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "first\nTrue\n绢🙂\nNone\nFalse\nFalse\nTrue\nalready deleted\nx\n"
    );
}

#[test]
fn file_mutation_conflicts_and_argument_errors_have_stable_kinds() {
    let stdout = execute(
        "write_file('/a', 'file')\nwrite_file('/dir/child', 'child')\ntry:\n    write_file('/a/b', 'invalid')\nexcept not_directory:\n    print('parent')\ntry:\n    write_file('/dir', 'invalid')\nexcept is_directory:\n    print('write dir')\ntry:\n    write_file('/', 'invalid')\nexcept is_directory:\n    print('write root')\ntry:\n    delete_file('/dir')\nexcept is_directory:\n    print('delete dir')\ntry:\n    delete_file('/missing')\nexcept file_not_found:\n    print('missing')\nprint(read_file('/a'))\nprint(read_file('/dir/child'))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "parent\nwrite dir\nwrite root\ndelete dir\nmissing\nfile\nchild\n"
    );
    for source in [
        "write_file('/a')\n",
        "write_file('/a', 'x', 'extra')\n",
        "write_file(1, 'x')\n",
        "write_file('/a', 1)\n",
        "delete_file()\n",
        "delete_file('/a', '/b')\n",
        "delete_file(None)\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
}

#[test]
fn file_count_size_and_storage_limits_leave_the_previous_files_unchanged() {
    let source = "write_file('/a', '1234')\ntry:\n    write_file('/b', 'x')\nexcept file_limit_error:\n    print('rejected')\nprint(path_exists('/b'))\nprint(read_file('/a'))\n";
    let stdout = execute_with_limits(
        source,
        ResourceLimits {
            max_workspace_files: 1,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "rejected\nFalse\n1234\n");

    let stdout = execute_with_limits(
        "write_file('/a', '1234')\ntry:\n    write_file('/a', '12345')\nexcept file_limit_error:\n    print('rejected')\nprint(read_file('/a'))\nwrite_file('/a', 'x')\nprint(read_file('/a'))\n",
        ResourceLimits {
            max_workspace_file_octets: 4,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "rejected\n1234\nx\n");

    let stdout = execute_with_limits(
        "write_file('/a', '1234')\ntry:\n    write_file('/b', 'x')\nexcept file_limit_error:\n    print('rejected')\nprint(read_file('/a'))\ndelete_file('/a')\nwrite_file('/b', 'x')\nprint(read_file('/b'))\n",
        ResourceLimits {
            max_workspace_octets: 70,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "rejected\n1234\nx\n");
}

#[test]
fn child_writes_do_not_mutate_the_parent_workspace() {
    let stdout = execute(
        "write_file('/before.txt', 'parent')\nvm = VM(\"print(path_exists('/before.txt'))\\nwrite_file('/child.txt', 'child')\")\nprint(vm.run(), end='')\nprint(path_exists('/child.txt'))\nprint(read_file('/before.txt'))\n",
    )
    .unwrap();
    assert_eq!(stdout, "False\nFalse\nparent\n");
}
