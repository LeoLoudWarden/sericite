use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::session::HostSession;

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
