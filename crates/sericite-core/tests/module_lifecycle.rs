use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::heap::VmState;
use sericite_core::session::{HostSession, SessionView};
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn execute_with_limits(
    source: &str,
    files: &[(&str, &str)],
    limits: ResourceLimits,
) -> Result<SessionView, Error> {
    let mut session = HostSession::new_with_files(
        Some(source),
        None,
        files,
        limits,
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

fn execute(source: &str, files: &[(&str, &str)]) -> Result<SessionView, Error> {
    execute_with_limits(source, files, ResourceLimits::default())
}

#[test]
fn direct_and_indirect_cycles_report_the_full_chain() {
    let direct = execute(
        "try:\n    import a\nexcept import_error as e:\n    print(e.message)\n",
        &[("/a.sericite", "import a\n")],
    )
    .unwrap();
    assert_eq!(direct.stdout, b"circular import: a -> a\n");

    let indirect = execute(
        "try:\n    import a\nexcept import_error as e:\n    print(e.message)\n",
        &[("/a.sericite", "import b\n"), ("/b.sericite", "import a\n")],
    )
    .unwrap();
    assert_eq!(indirect.stdout, b"circular import: a -> b -> a\n");
}

#[test]
fn package_cycle_reports_qualified_names() {
    let view = execute(
        "try:\n    import pkg.a\nexcept import_error as e:\n    print(e.message)\n",
        &[
            ("/pkg/__init__.sericite", ""),
            ("/pkg/a.sericite", "from . import b\n"),
            ("/pkg/b.sericite", "from . import a\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"circular import: pkg.a -> pkg.b -> pkg.a\n");
}

#[test]
fn repeated_and_diamond_imports_execute_each_module_once() {
    let view = execute(
        "import a\nimport b\nimport util\n",
        &[
            ("/util.sericite", "print('util')\n"),
            ("/a.sericite", "import util\nprint('a')\n"),
            ("/b.sericite", "import util\nprint('b')\n"),
        ],
    )
    .unwrap();
    assert_eq!(view.stdout, b"util\na\nb\n");
}

#[test]
fn conditional_and_caught_imports_are_lazy_and_have_stable_messages() {
    let view = execute(
        "if False:\n    import absent\ntry:\n    import missing\nexcept import_error as e:\n    print(e.kind, e.message)\ntry:\n    from util import missing\nexcept import_error as e:\n    print(e.kind, e.message)\n",
        &[("/util.sericite", "value = 1\n")],
    )
    .unwrap();
    assert_eq!(
        view.stdout,
        b"import_error module 'missing' not found\nimport_error cannot import name 'missing'\n"
    );
}

#[test]
fn successful_module_cache_survives_exec_and_source_changes() {
    let view = execute(
        "fs = VFS()\nfs.write_file('/util.sericite', \"print('load')\\nx = 1\\n\")\nsub = VM(\"import util\\nwrite_file('/util.sericite', \\\"print('new')\\\\nx = 2\\\\n\\\")\", fs=fs)\nprint(sub.run(), end='')\nprint(sub.exec('import util\\nprint(util.x)'), end='')\n",
        &[],
    )
    .unwrap();
    assert_eq!(view.stdout, b"load\n1\n");
}

#[test]
fn exec_discarding_waiting_module_clears_loading_and_allows_retry() {
    let view = execute(
        "fs = VFS()\nfs.write_file('/util.sericite', 'value = input()\\n')\nsub = VM('import util', fs=fs)\nprint(sub.run(), end='')\nprint(sub.exec(\"print('reset')\"), end='')\nsub.exec(\"write_file('/util.sericite', 'value = 6')\")\nprint(sub.exec('import util\\nprint(util.value)'), end='')\n",
        &[],
    )
    .unwrap();
    assert_eq!(view.stdout, b"reset\n6\n");
}

#[test]
fn output_writer_failure_cleans_its_module_frame_for_later_retry() {
    let view = execute(
        "def writer(text):\n    import util\nsub = VM(\"print('x')\", output_writer=writer)\ntry:\n    sub.run()\nexcept runtime_error:\n    print('caught')\nwrite_file('/util.sericite', 'value = 1\\n')\nimport util\nprint('retried')\n",
        &[("/util.sericite", "value = input()\n")],
    )
    .unwrap();
    assert_eq!(view.stdout, b"caught\nretried\n");
}

#[test]
fn import_root_frames_obey_the_frame_limit_without_leaking_loading_state() {
    let error = execute_with_limits(
        "import util\n",
        &[("/util.sericite", "value = 1\n")],
        ResourceLimits {
            max_frames: 1,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Frames));
}

#[test]
fn module_input_pauses_and_resumes_the_same_execution() {
    let mut session = HostSession::new_with_files(
        Some("import util\nprint(util.value)\n"),
        None,
        &[("/util.sericite", "value = input()\n")],
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert!(session.view().unwrap().waiting_input);
    assert_eq!(session.view().unwrap().stdout, b"");
    session.feed_input("ready").unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"ready\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn disposing_nested_pending_import_releases_program_and_descendant_account() {
    let module_source = "value = 1\n".repeat(200);
    let source = format!(
        "fs = VFS()\nfs.write_file('/util.sericite', {module_source:?})\nsub = VM('import util', fs=fs)\nsub.run()\n"
    );
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let target = loop {
        vm.step(&program, &mut meter).unwrap();
        if let Some(target) = vm.register(&program, "sub").and_then(Value::as_vm) {
            break target;
        }
    };
    while meter.vm(target).unwrap().state() != VmState::Running {
        vm.step(&program, &mut meter).unwrap();
    }
    for _ in 0..20 {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_eq!(meter.vm(target).unwrap().state(), VmState::Running);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}
