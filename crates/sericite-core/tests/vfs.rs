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
    if result.is_err() {
        eprintln!("stdout before error: {stdout:?}");
    }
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

#[test]
fn explicit_directories_persist_and_list_direct_children_in_order() {
    let stdout = execute(
        "make_dir('/a/empty/nested')\nprint(list_dir('/a'))\nprint(list_dir('/a/empty'))\nprint(list_dir('/a/empty/nested'))\nwrite_file('/a/empty/file.txt', 'x')\ndelete_file('/a/empty/file.txt')\nprint(path_exists('/a/empty'))\nprint(path_exists('/a/empty/nested'))\nwrite_file('/a/b/c.txt', 'c')\ntry:\n    make_dir('/a/b')\nexcept file_exists:\n    print('implicit exists')\ntry:\n    make_dir('/a/empty')\nexcept file_exists:\n    print('explicit exists')\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "['empty']\n['nested']\n[]\nTrue\nTrue\nimplicit exists\nexplicit exists\n"
    );
}

#[test]
fn list_dir_sorts_files_and_directories_and_checks_target_type() {
    let stdout = execute(
        "write_file('/root/z.txt', 'z')\nwrite_file('/root/a.txt', 'a')\nwrite_file('/root/绢.txt', 'u')\nwrite_file('/root/nested/one.txt', '1')\nwrite_file('/root/nested/two.txt', '2')\nmake_dir('/root/empty')\nprint(list_dir('/root'))\nprint(list_dir('/'))\ntry:\n    list_dir('/missing')\nexcept file_not_found:\n    print('missing')\ntry:\n    list_dir('/root/a.txt')\nexcept not_directory:\n    print('file')\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "['a.txt', 'empty', 'nested', 'z.txt', '绢.txt']\n['root']\nmissing\nfile\n"
    );
}

#[test]
fn rename_moves_without_copying_and_copy_preserves_source() {
    let stdout = execute(
        "write_file('/old/nested/file.txt', 'payload')\nrename_file('/old/nested/file.txt', '/new/renamed.txt')\nprint(path_exists('/old'))\nprint(read_file('/new/renamed.txt'))\nprint(list_dir('/new'))\ncopy_file('/new/renamed.txt', '/copy/deep/file.txt')\nprint(read_file('/new/renamed.txt'))\nprint(read_file('/copy/deep/file.txt'))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "False\npayload\n['renamed.txt']\npayload\npayload\n"
    );
}

#[test]
fn transfer_rejects_overwrite_directories_missing_sources_and_parent_files() {
    let stdout = execute(
        "write_file('/source.txt', 'source')\nwrite_file('/destination.txt', 'destination')\nmake_dir('/directory')\nwrite_file('/parent', 'file')\nfor operation in ['same rename', 'same copy']:\n    try:\n        if operation == 'same rename':\n            rename_file('/source.txt', '/source.txt')\n        else:\n            copy_file('/source.txt', '/source.txt')\n    except file_exists:\n        print(operation)\ntry:\n    rename_file('/source.txt', '/destination.txt')\nexcept file_exists:\n    print('existing')\ntry:\n    copy_file('/source.txt', '/directory')\nexcept is_directory:\n    print('directory')\ntry:\n    rename_file('/missing', '/new')\nexcept file_not_found:\n    print('missing')\ntry:\n    copy_file('/directory', '/new')\nexcept is_directory:\n    print('source dir')\ntry:\n    copy_file('/source.txt', '/parent/child')\nexcept not_directory:\n    print('parent')\nprint(read_file('/source.txt'))\nprint(read_file('/destination.txt'))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "same rename\nsame copy\nexisting\ndirectory\nmissing\nsource dir\nparent\nsource\ndestination\n"
    );
}

#[test]
fn directory_storage_limit_does_not_leave_partial_parents() {
    let stdout = execute_with_limits(
        "try:\n    make_dir('/a/b')\nexcept file_limit_error:\n    print('limited')\nprint(path_exists('/a'))\nprint(path_exists('/a/b'))\n",
        ResourceLimits {
            max_workspace_octets: 65,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "limited\nFalse\nFalse\n");
}

#[test]
fn rename_uses_source_release_in_storage_projection_and_copy_adds_storage() {
    let source = "write_file('/a', 'x')\nrename_file('/a', '/b')\nprint(read_file('/b'))\ntry:\n    rename_file('/b', '/longer')\nexcept file_limit_error:\n    print('limited')\nprint(read_file('/b'))\ntry:\n    copy_file('/b', '/c')\nexcept file_limit_error:\n    print('copy limited')\nprint(path_exists('/c'))\n";
    let stdout = execute_with_limits(
        source,
        ResourceLimits {
            max_workspace_octets: 67,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "x\nlimited\nx\ncopy limited\nFalse\n");
}

#[test]
fn list_dir_enforces_sequence_limit_after_deduplication() {
    let stdout = execute_with_limits(
        "write_file('/root/a', 'a')\nwrite_file('/root/nested/one', '1')\nwrite_file('/root/nested/two', '2')\nmake_dir('/root/empty')\nprint(list_dir('/root'))\n",
        ResourceLimits {
            max_sequence_length: 3,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "['a', 'empty', 'nested']\n");
    let error = execute_with_limits(
        "write_file('/root/a', 'a')\nwrite_file('/root/nested/one', '1')\nwrite_file('/root/nested/two', '2')\nmake_dir('/root/empty')\nprint(list_dir('/root'))\n",
        ResourceLimits {
            max_sequence_length: 2,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
}

#[test]
fn directory_operations_validate_arity_and_path_types() {
    for source in [
        "make_dir()\n",
        "make_dir('/a', '/b')\n",
        "make_dir(1)\n",
        "list_dir()\n",
        "list_dir('/a', '/b')\n",
        "list_dir(None)\n",
        "rename_file('/a')\n",
        "rename_file('/a', '/b', '/c')\n",
        "rename_file(1, '/b')\n",
        "copy_file('/a')\n",
        "copy_file('/a', '/b', '/c')\n",
        "copy_file('/a', None)\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
}
