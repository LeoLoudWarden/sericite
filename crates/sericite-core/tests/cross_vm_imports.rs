use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::job::Progress;
use sericite_core::session::{HostSession, SessionView};
use sericite_core::vm::RegisterVm;

fn execute(source: &str, files: &[(&str, &str)]) -> Result<SessionView, Error> {
    let mut session = HostSession::new_with_files(
        Some(source),
        None,
        files,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )?;
    let result = session.resume();
    match result {
        Ok(()) => {
            let view = session.view()?;
            let closed = session.dispose()?;
            assert_eq!(closed.live_heap_bytes, 0);
            Ok(view)
        }
        Err(error) => match session.dispose() {
            Ok(view) => {
                assert_eq!(view.live_heap_bytes, 0, "{error:?}");
                Err(error)
            }
            Err(dispose_error) => {
                panic!("execution failed: {error:?}; disposal failed: {dispose_error:?}")
            }
        },
    }
}

#[test]
fn child_vm_does_not_inherit_parent_modules_or_files() {
    let missing = execute(
        "sub = VM('import util')\ntry:\n    sub.run()\nexcept import_error as e:\n    print(e.kind)\n",
        &[("/util.sericite", "value = 'parent'\n")],
    )
    .unwrap();
    assert_eq!(missing.stdout, b"import_error\n");

    let own = execute(
        "fs = VFS()\nfs.write_file('/util.sericite', \"value = 'child'\\n\")\nsub = VM('import util\\nprint(util.value)', fs=fs)\nprint(sub.run(), end='')\n",
        &[("/util.sericite", "value = 'parent'\n")],
    )
    .unwrap();
    assert_eq!(own.stdout, b"child\n");
}

#[test]
fn granted_module_function_keeps_home_for_nested_import() {
    let view = execute(
        "from util import read_other\nfs = VFS()\nfs.write_file('/other.sericite', \"value = 'caller'\\n\")\nsub = VM('from __addon__ import read_other\\nprint(read_other())', addons={'read_other': read_other}, fs=fs)\nprint(sub.run(), end='')\n",
        &[
            (
                "/util.sericite",
                "def read_other():\n    import other\n    return other.value\n",
            ),
            ("/other.sericite", "value = 'home'\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"home\n");
}

#[test]
fn module_can_be_explicitly_returned_to_another_vm() {
    let view = execute(
        "import util\ndef get_module():\n    return util\nsub = VM('from __addon__ import get_module\\nm = get_module()\\nprint(m.value)\\nprint(m)', addons={'get_module': get_module})\nprint(sub.run(), end='')\n",
        &[("/util.sericite", "value = 12\n")],
    )
    .unwrap();
    assert_eq!(view.stdout, b"12\n<module>\n");
}

#[test]
fn foreign_import_failure_does_not_expose_home_module_name() {
    let view = execute(
        "def load():\n    import private_helper\nsub = VM('from __addon__ import load\\nload()', addons={'load': load})\ntry:\n    sub.run()\nexcept import_error as e:\n    print(e.message)\n",
        &[],
    )
    .unwrap();
    assert_eq!(view.stdout, b"module import failed\n");
    assert!(!String::from_utf8_lossy(&view.stdout).contains("private_helper"));
}

#[test]
fn foreign_missing_export_does_not_expose_home_name() {
    for import_statement in [
        "from __addon__ import secret_internal_helper",
        "from util import secret_internal_helper",
    ] {
        let source = format!(
            "def load():\n    {import_statement}\nsub = VM('from __addon__ import load\\ntry:\\n    load()\\nexcept import_error as e:\\n    print(e.message)', addons={{'load': load}})\nprint(sub.run(), end='')\n"
        );
        let view = execute(&source, &[("/util.sericite", "")]).unwrap();
        assert_eq!(view.stdout, b"module import failed\n");
        assert!(!String::from_utf8_lossy(&view.stdout).contains("secret_internal_helper"));
    }
}

#[test]
fn addon_import_is_per_module_and_vfs_cannot_shadow_it() {
    let child = "from __addon__ import double\nprint(double(2))\nimport util_fixed\nprint(util_fixed.apply(4))\n";
    let source = format!(
        "def double(x):\n    return x * 2\nfs = VFS()\nfs.write_file('/__addon__.sericite', \"def double(x):\\n    return 'file'\\n\")\nfs.write_file('/util.sericite', 'def apply(x):\\n    return double(x)\\n')\nfs.write_file('/util_fixed.sericite', 'from __addon__ import double\\ndef apply(x):\\n    return double(x)\\n')\nsub = VM({child:?}, fs=fs, addons={{'double': double}})\nprint(sub.run(), end='')\n"
    );
    let view = execute(&source, &[]).unwrap();
    assert_eq!(view.stdout, b"4\n8\n");
}

fn sibling_source(limit: &str, include_second: bool) -> String {
    let second = if include_second {
        "b = VM(\"from __addon__ import load\\ntry:\\n    print(load())\\nexcept resource_exhausted as e:\\n    print(e.kind)\", addons={'load': box[0]})\nprint(b.run(), end='')\n"
    } else {
        ""
    };
    format!(
        "box = [None]\ndef capture(value):\n    box[0] = value\na = VM(\"from __addon__ import capture\\ndef load():\\n    import util\\n    return util.value\\ncapture(load)\\nwrite_file('/util.sericite', 'value = 99\\\\n')\", addons={{'capture': capture}}, {limit})\na.run()\nwarm = VM('pass', addons={{'load': box[0]}})\nbefore_b = True\n{second}"
    )
}

#[test]
fn sibling_vm_import_charges_definition_home_account() {
    let source = sibling_source("max_allocation_bytes=-1", true).replace(
        "try:\\n    print(load())\\nexcept resource_exhausted as e:\\n    print(e.kind)",
        "print(load())",
    );
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    while vm.register(&program, "before_b").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    drop(meter);
    let before = kernel.account(1).unwrap().allocation_bytes();
    meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"99\n");
    drop(meter);
    assert!(kernel.account(1).unwrap().allocation_bytes() > before);
    meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn sibling_vm_import_cannot_bypass_exhausted_home_quota() {
    let setup = sibling_source("max_allocation_bytes=-1", false);
    let mut session = HostSession::new(
        &setup,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &setup, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    let required = kernel.account(1).unwrap().allocation_bytes();
    meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    drop(meter);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);

    let source = sibling_source(&format!("max_allocation_bytes={required}"), true);
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(
        error.resource,
        Some(sericite_core::error::ResourceKind::AllocationBytes)
    );
    assert_eq!(error.account, Some(1));
    drop(meter);
    assert_eq!(kernel.account(1).unwrap().allocation_bytes(), required);
    meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn foreign_import_error_has_stable_kind() {
    let error = execute(
        "def load():\n    import absent\nsub = VM('from __addon__ import load\\nload()', addons={'load': load})\nsub.run()\n",
        &[],
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ImportError);
}

#[test]
fn entry_file_root_follows_granted_function_home() {
    let view = execute(
        "box = [None]\ndef capture(value):\n    box[0] = value\nhome_fs = VFS()\nhome_fs.write_file('/home/util.sericite', \"value = 'home'\\n\")\nhome_fs.write_file('/home/main.sericite', 'from __addon__ import capture\\ndef load():\\n    import util\\n    return util.value\\ncapture(load)\\n')\na = VM(entry_file='/home/main.sericite', fs=home_fs, addons={'capture': capture})\na.run()\ncaller_fs = VFS()\ncaller_fs.write_file('/caller/main.sericite', 'from __addon__ import load\\nprint(load())\\n')\nb = VM(entry_file='/caller/main.sericite', fs=caller_fs, addons={'load': box[0]})\nprint(b.run(), end='')\n",
        &[],
    )
    .unwrap();
    assert_eq!(view.stdout, b"home\n");
}

#[test]
fn cross_home_module_frames_survive_collection_at_every_slice() {
    let source = sibling_source("max_allocation_bytes=-1", true).replace(
        "try:\\n    print(load())\\nexcept resource_exhausted as e:\\n    print(e.kind)",
        "print(load())",
    );
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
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
    assert_eq!(vm.stdout().bytes(), b"99\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
