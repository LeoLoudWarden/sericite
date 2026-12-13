use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::session::{HostSession, SessionView};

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
        Ok(()) => session.view(),
        Err(error) => {
            let view = session.dispose()?;
            assert_eq!(view.live_heap_bytes, 0, "{error:?}");
            Err(error)
        }
    }
}

#[test]
fn dotted_imports_bind_root_and_alias_and_from_loads_exports() {
    let view = execute(
        "import lib.math\nimport lib.math as m\nfrom lib.math import double\nfrom lib.math import double as twice\nprint(lib.math.double(2), m.double(3), double(4), twice(5))\nprint(lib.math == m)\n",
        &[
            ("/lib/__init__.sericite", "print('lib')\n"),
            (
                "/lib/math.sericite",
                "print('math')\ndef double(x):\n    return x * 2\n",
            ),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"lib\nmath\n4 6 8 10\nTrue\n");
}

#[test]
fn nested_packages_and_final_package_are_loaded_once() {
    let nested = execute(
        "import root.branch.leaf\nimport root.branch.leaf as leaf\nprint(root.branch.leaf.value, leaf.value)\n",
        &[
            ("/root/__init__.sericite", "print('root')\n"),
            ("/root/branch/__init__.sericite", "print('branch')\n"),
            ("/root/branch/leaf.sericite", "print('leaf')\nvalue = 17\n"),
        ],
    )
    .unwrap();
    assert_eq!(nested.stdout, b"root\nbranch\nleaf\n17 17\n");

    let final_package = execute(
        "import lib.math\nprint(lib.math.value)\n",
        &[
            ("/lib/__init__.sericite", ""),
            ("/lib/math/__init__.sericite", "value = 18\n"),
        ],
    )
    .unwrap();
    assert_eq!(final_package.stdout, b"18\n");
}

#[test]
fn from_package_prefers_existing_export_over_submodule() {
    let view = execute(
        "from pkg import child\nprint(child)\n",
        &[
            ("/pkg/__init__.sericite", "child = 'export'\n"),
            ("/pkg/child.sericite", "print('should not load')\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"export\n");
}

#[test]
fn from_package_submodule_is_attached_and_shares_cache() {
    let view = execute(
        "from pkg import child\nimport pkg.child\nprint(child.value, pkg.child == child)\n",
        &[
            ("/pkg/__init__.sericite", ""),
            ("/pkg/child.sericite", "print('child')\nvalue = 19\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"child\n19 True\n");
}

#[test]
fn comma_from_imports_resume_in_source_order_in_root_and_function() {
    let view = execute(
        "from pkg import child, other, answer\nprint(child.value, other.value, answer)\ndef load():\n    from pkg import child as c, other as o, answer as a\n    return c.value + o.value + a\nprint(load())\n",
        &[
            ("/pkg/__init__.sericite", "answer = 42\n"),
            ("/pkg/child.sericite", "value = 7\n"),
            ("/pkg/other.sericite", "value = 8\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"7 8 42\n57\n");
}

#[test]
fn package_resolution_rejects_conflicts_namespaces_and_file_parents() {
    let conflict = execute(
        "import ambiguous\n",
        &[
            ("/ambiguous.sericite", "answer = 1\n"),
            ("/ambiguous/__init__.sericite", "answer = 2\n"),
        ],
    )
    .unwrap_err();
    assert_eq!(conflict.kind, ErrorKind::ImportError);
    assert_eq!(
        conflict.text(),
        "module 'ambiguous' is both a file and a package"
    );

    let namespace = execute(
        "import lib.math\n",
        &[("/lib/math.sericite", "value = 1\n")],
    )
    .unwrap_err();
    assert_eq!(namespace.kind, ErrorKind::ImportError);
    assert_eq!(namespace.text(), "module 'lib' not found");

    let file_parent = execute(
        "import lib.math\n",
        &[("/lib.sericite", ""), ("/lib/math.sericite", "value = 1\n")],
    )
    .unwrap_err();
    assert_eq!(file_parent.kind, ErrorKind::ImportError);
    assert_eq!(file_parent.text(), "module 'lib' is not a package");
}

#[test]
fn missing_from_export_is_an_import_error() {
    let error = execute(
        "from util import missing\n",
        &[("/util.sericite", "value = 1\n")],
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ImportError);
    assert_eq!(error.text(), "cannot import name 'missing'");
}

#[test]
fn dotted_imports_inside_functions_bind_cells_for_root_and_alias() {
    let view = execute(
        "def root_value():\n    import lib.math\n    return lib.math.value\ndef aliased_value():\n    import lib.math as m\n    return m.value\nprint(root_value(), aliased_value())\n",
        &[
            ("/lib/__init__.sericite", ""),
            ("/lib/math.sericite", "value = 16\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"16 16\n");
}

#[test]
fn dotted_alias_may_have_the_same_name_as_the_root() {
    let view = execute(
        "import lib.math as lib\nprint(lib.value)\n",
        &[
            ("/lib/__init__.sericite", ""),
            ("/lib/math.sericite", "value = 23\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"23\n");
}
