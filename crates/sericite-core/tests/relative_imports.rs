use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::session::{HostSession, SessionView};

fn execute(
    source: Option<&str>,
    entry_file: Option<&str>,
    files: &[(&str, &str)],
) -> Result<SessionView, Error> {
    let mut session = HostSession::new_with_files(
        source,
        entry_file,
        files,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )?;
    let result = session.resume();
    match result {
        Ok(()) => session.view(),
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

fn execute_source(source: &str, files: &[(&str, &str)]) -> Result<SessionView, Error> {
    execute(Some(source), None, files)
}

#[test]
fn relative_imports_load_siblings_and_current_package_exports() {
    let view = execute_source(
        "from pkg.mod import result\nprint(result)\n",
        &[
            ("/pkg/__init__.sericite", ""),
            ("/pkg/util.sericite", "value = 21\n"),
            ("/pkg/other.sericite", "value = 4\n"),
            (
                "/pkg/mod.sericite",
                "from .util import value\nfrom . import other\nresult = value + other.value\n",
            ),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"25\n");
}

#[test]
fn relative_imports_can_use_parent_packages() {
    let view = execute_source(
        "from pkg.sub.mod import result\nprint(result)\n",
        &[
            ("/pkg/__init__.sericite", ""),
            ("/pkg/util.sericite", "value = 23\n"),
            ("/pkg/other.sericite", "value = 5\n"),
            ("/pkg/sub/__init__.sericite", ""),
            (
                "/pkg/sub/mod.sericite",
                "from ..util import value\nfrom .. import other\nresult = value + other.value\n",
            ),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"28\n");
}

#[test]
fn package_init_loads_comma_children_while_current_package_is_loading() {
    let view = execute_source(
        "import pkg\nprint(pkg.child.value, pkg.other.value, pkg.answer)\n",
        &[
            (
                "/pkg/__init__.sericite",
                "answer = 42\nfrom . import child, other, answer\n",
            ),
            ("/pkg/child.sericite", "value = 9\n"),
            ("/pkg/other.sericite", "value = 10\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"9 10 42\n");
}

#[test]
fn relative_and_absolute_imports_share_cache_and_function_bindings_resume() {
    let view = execute_source(
        "import pkg\nfrom pkg.mod import load\nimport pkg.util\nprint(load())\n",
        &[
            ("/pkg/__init__.sericite", "from . import util\n"),
            ("/pkg/util.sericite", "print('util')\nvalue = 24\n"),
            (
                "/pkg/mod.sericite",
                "def load():\n    from .util import value\n    from . import util\n    return value + util.value\n",
            ),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"util\n48\n");
}

#[test]
fn relative_import_outside_package_and_above_root_are_import_errors() {
    let outside = execute_source("from . import util\n", &[]).unwrap_err();
    assert_eq!(outside.kind, ErrorKind::ImportError);
    assert_eq!(outside.text(), "relative import outside a package");

    let above_root = execute_source(
        "from pkg.mod import value\n",
        &[
            ("/pkg/__init__.sericite", ""),
            ("/pkg/mod.sericite", "from ..util import value\n"),
        ],
    )
    .unwrap_err();
    assert_eq!(above_root.kind, ErrorKind::ImportError);
    assert_eq!(
        above_root.text(),
        "relative import escapes the package root"
    );
}

#[test]
fn entry_file_scopes_imports_without_rerooting_file_access() {
    let view = execute(
        None,
        Some("/project/main.sericite"),
        &[
            ("/util.sericite", "value = 'workspace'\n"),
            ("/project/util.sericite", "value = 'project'\n"),
            ("/project/pkg/__init__.sericite", ""),
            ("/project/pkg/util.sericite", "value = 'project'\n"),
            ("/project/pkg/mod.sericite", "from .util import value\n"),
            (
                "/project/main.sericite",
                "import util\nfrom pkg.mod import value\nwrite_file('/result.txt', util.value)\nprint(util.value, value)",
            ),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"project project\n");
}

#[test]
fn normalized_entry_root_survives_exec_but_not_transfer_to_a_new_vm() {
    let view = execute_source(
        "fs = VFS()\nfs.write_file('/util.sericite', \"value = 'workspace'\\n\")\nfs.write_file('/project/util.sericite', \"value = 'project'\\n\")\nfs.write_file('/project/main.sericite', 'import util\\nprint(util.value)\\n')\nsub = VM(entry_file='/scratch/../project/./main.sericite', fs=fs)\nprint(sub.run(), end='')\nprint(sub.exec('print(util.value)'), end='')\nfs = sub.take_fs()\nsub = VM('import util\\nprint(util.value)', fs=fs)\nprint(sub.run(), end='')\n",
        &[],
    )
    .unwrap();
    assert_eq!(view.stdout, b"project\nproject\nworkspace\n");
}

#[test]
fn granted_function_relative_import_uses_definition_home_and_package() {
    let view = execute_source(
        "from pkg.mod import load\nfs = VFS()\nfs.write_file('/pkg/__init__.sericite', '')\nfs.write_file('/pkg/util.sericite', \"value = 'caller'\\n\")\nsub = VM('from __addon__ import load\\nprint(load())', addons={'load': load}, fs=fs)\nprint(sub.run(), end='')\n",
        &[
            ("/pkg/__init__.sericite", ""),
            ("/pkg/util.sericite", "value = 'home'\n"),
            (
                "/pkg/mod.sericite",
                "def load():\n    from .util import value\n    return value\n",
            ),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"home\n");
}
