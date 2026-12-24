use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn run(source: &str) -> String {
    let mut session = HostSession::new(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    let stdout = String::from_utf8(session.view().unwrap().stdout).unwrap();
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    stdout
}

#[test]
fn breakpoint_pauses_before_statement_and_resumes_once() {
    let stdout = run(
        "child = VM('x = 1\\nx += 1\\nprint(x)')\nchild.add_breakpoint(2)\nprint(child.run())\nprint(child.snapshot()['state'], child.snapshot()['locals']['x'], child.snapshot()['next_line'])\nprint(child.run(), child.snapshot()['state'])\n",
    );
    assert_eq!(stdout, "\npaused 1 2\n2\n done\n");
}

#[test]
fn semicolon_statements_hit_the_same_line_breakpoint_consecutively() {
    let stdout = run(
        "child = VM('x = 1; y = 2')\nchild.add_breakpoint(1)\nchild.run()\nprint(child.snapshot()['state'], child.snapshot()['locals'])\nchild.run()\nprint(child.snapshot()['state'], child.snapshot()['locals'])\nchild.run()\nprint(child.snapshot()['state'], child.snapshot()['locals'])\n",
    );
    assert_eq!(
        stdout,
        "paused {}\npaused {'x': 1}\ndone {'x': 1, 'y': 2}\n"
    );
}

#[test]
fn loop_breakpoint_hits_again_after_one_resume_exemption() {
    let stdout = run(
        "child = VM('i = 0\\nwhile i < 2:\\n    i += 1')\nchild.add_breakpoint(3)\nprint(child.run(), child.snapshot()['state'])\nprint(child.run(), child.snapshot()['state'])\nprint(child.run(), child.snapshot()['state'])\n",
    );
    assert_eq!(stdout, " paused\n paused\n done\n");
}

#[test]
fn via_declaration_breakpoint_pauses_once_before_public_commit() {
    let stdout = run(
        "child = VM('schema Box via make_box:\\n    value: int = 1\\nprint(make_box().value)')\nchild.add_breakpoint(1)\nprint(child.run(), child.snapshot()['state'], child.snapshot()['locals'], child.snapshot()['next_line'])\nprint(child.run(), child.snapshot()['state'], child.snapshot()['last_line'], child.stdout())\n",
    );
    assert_eq!(stdout, " paused {} 1\n1\n done 3 1\n\n");
}

#[test]
fn pass_has_no_statement_entry_to_hit() {
    let stdout = run(
        "child = VM('pass\\nx = 1')\nchild.add_breakpoint(1)\nprint(child.run(), child.snapshot()['state'])\n",
    );
    assert_eq!(stdout, " done\n");
}

#[test]
fn breakpoint_table_is_ordered_deduplicated_and_removable() {
    let stdout = run(
        "child = VM('x = 1')\nchild.add_breakpoint(2)\nchild.add_breakpoint(2)\nchild.add_breakpoint(3, '/module.sericite')\nprint(child.breakpoints())\nchild.remove_breakpoint(2)\nprint(child.breakpoints())\n",
    );
    assert_eq!(
        stdout,
        "[{'line': 2, 'path': None}, {'line': 3, 'path': '/module.sericite'}]\n[{'line': 3, 'path': '/module.sericite'}]\n"
    );
}

#[test]
fn exec_rebinds_main_source_breakpoint_and_compile_failure_preserves_it() {
    let stdout = run(
        "child = VM('x = 1')\nchild.add_breakpoint(2)\nchild.exec('y = 1\\ny += 1')\nprint(child.snapshot()['state'], child.snapshot()['next_line'])\nprint(child.run())\ntry:\n    child.exec('invalid = (')\nexcept syntax_error:\n    pass\nprint(child.breakpoints())\n",
    );
    assert_eq!(stdout, "paused 2\n\n[{'line': 2, 'path': None}]\n");
}

#[test]
fn host_exec_keeps_one_stable_debug_target_across_deliveries() {
    let mut session = HostSession::new(
        "a = 1\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.add_breakpoint(1, None).unwrap();
    let view = session.exec("a = 2\nprint(a)\n").unwrap();
    assert!(view.paused);
    assert_eq!(session.breakpoints().unwrap().len(), 1);
    session.resume().unwrap();
    assert!(session.view().unwrap().done);
    let view = session.exec("a = 3\nprint(a)\n").unwrap();
    assert!(view.paused);
    assert!(session.exec("invalid = (").is_err());
    assert_eq!(session.breakpoints().unwrap().len(), 1);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn foreign_granted_code_does_not_hit_target_breakpoint() {
    let stdout = run(
        "def outer():\n    value = 1\n    print('grant')\nchild = VM('from __addon__ import outer\\nouter()', addons={'outer': outer})\nchild.add_breakpoint(3)\nprint(child.run(), child.snapshot()['state'])\n",
    );
    assert_eq!(stdout, "grant\n done\n");
}

#[test]
fn explicit_module_path_hits_only_target_module_code() {
    let mut session = HostSession::new_with_files(
        Some("import util\n"),
        None,
        &[("/util.sericite", "x = 1\n")],
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.add_breakpoint(1, Some("/util.sericite")).unwrap();
    session.resume().unwrap();
    assert!(!session.view().unwrap().done);
    session.resume().unwrap();
    assert!(session.view().unwrap().done);
    session.dispose().unwrap();
}

#[test]
fn dispose_releases_debug_receipts() {
    let mut session = HostSession::new(
        "x = 1\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.add_breakpoint(1, None).unwrap();
    session.add_breakpoint(2, Some("/other.sericite")).unwrap();
    let view = session.dispose().unwrap();
    assert_eq!(view.live_heap_bytes, 0);
}

#[test]
fn paused_vm_can_be_terminated_without_running_finally() {
    let stdout = run(
        "child = VM('x = 1\\nx += 1')\nchild.add_breakpoint(2)\nchild.run()\nchild.terminate()\nprint(child.snapshot()['state'])\n",
    );
    assert_eq!(stdout, "terminated\n");
}

#[test]
fn script_path_arguments_survive_edits_disposal_and_collection() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "child = VM('x = 1')\npath = '/a/../module.sericite'\nchild.add_breakpoint(1, path)\nprint(path)\nchild.remove_breakpoint(1, path)\nprint(path, child.breakpoints())\nchild.dispose()\nprint(path)\n",
            CompileLimits::default(),
        )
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
    assert_eq!(
        vm.stdout().bytes(),
        b"/a/../module.sericite\n/a/../module.sericite []\n/a/../module.sericite\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn normalization_abort_does_not_release_the_borrowed_path() {
    let source =
        "child = VM('x = 1')\npath = '/a/very/long/borrowed/path'\nchild.add_breakpoint(1, path)\n";
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let work_before_edit = meter.account_work(root).unwrap();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    drop(meter);

    let mut kernel = Kernel::new(ResourceLimits {
        max_work: Some(work_before_edit + 8),
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let path = vm.register(&program, "path").unwrap();
    let Value::String(path) = path else {
        panic!("expected path string")
    };
    assert_eq!(
        meter.string(path).unwrap().as_bytes(),
        b"/a/very/long/borrowed/path"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposed_targets_reject_breakpoint_add_remove_and_list() {
    let stdout = run(
        "child = VM('x = 1')\nchild.dispose()\ntry:\n    child.add_breakpoint(1, '/module.sericite')\nexcept runtime_error:\n    print('add rejected')\ntry:\n    child.remove_breakpoint(1)\nexcept runtime_error:\n    print('remove rejected')\ntry:\n    child.breakpoints()\nexcept runtime_error:\n    print('list rejected')\n",
    );
    assert_eq!(stdout, "add rejected\nremove rejected\nlist rejected\n");
}

#[test]
fn trailing_pass_never_creates_a_breakpoint_entry() {
    let cases: &[(&str, &[u32])] = &[
        ("pass", &[1]),
        ("def f():\n    pass\nf()", &[2]),
        ("i = 0\nwhile i < 1:\n    i += 1\n    pass", &[4]),
        ("for value in [1]:\n    pass", &[2]),
        ("try:\n    pass\nfinally:\n    pass", &[2, 4]),
    ];
    for (body, lines) in cases {
        let edits = lines
            .iter()
            .map(|line| format!("child.add_breakpoint({line})\n"))
            .collect::<String>();
        let script =
            format!("child = VM({body:?})\n{edits}print(child.run(), child.snapshot()['state'])\n");
        assert_eq!(run(&script), " done\n", "source: {body}");
    }
}

#[test]
fn explicit_return_remains_a_breakpoint_entry() {
    let stdout = run(
        "child = VM('def f():\\n    return 7\\nresult = f()')\nchild.add_breakpoint(2)\nprint(child.run(), child.snapshot()['state'])\nprint(child.run(), child.snapshot()['state'], child.snapshot()['locals']['result'])\n",
    );
    assert_eq!(stdout, " paused\n done 7\n");
}
