use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::snapshot::SnapshotState;

fn session(source: &str, debug_result: bool) -> HostSession {
    HostSession::new(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        debug_result,
    )
    .unwrap()
}

fn assert_resource_failure(session: &mut HostSession) {
    let view = session.view().unwrap();
    assert!(view.failed);
    assert_eq!(view.failure_kind, Some(ErrorKind::ResourceExhausted));
    let snapshot = session.snapshot().unwrap();
    assert_eq!(snapshot.state, SnapshotState::ResourceExhausted);
    let error = snapshot.error.unwrap();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.message, "work limit exceeded");
}

#[test]
fn repeated_resume_preserves_stdout_and_does_not_recompile_or_charge_done_work() {
    let mut session = session("value = 40\nprint(value)\n", false);
    let opened = session.view().unwrap();
    assert!(opened.compile_work > 0);
    session.resume().unwrap();
    let mut completed = session.view().unwrap();
    assert!(completed.done);
    assert_eq!(completed.stdout, b"40\n");
    assert_eq!(completed.compile_work, opened.compile_work);
    assert_eq!(completed.events.len(), 2);
    completed.events.clear();
    session.resume().unwrap();
    let repeated = session.view().unwrap();
    assert_eq!(repeated, completed);
    let closed = session.dispose().unwrap();
    assert_eq!(closed.live_heap_bytes, 0);
    assert_eq!(closed.work, completed.work);
}

#[test]
fn terminated_session_cannot_resume_or_debug_step() {
    enum Drive {
        Resume,
        Step,
        Statement,
        Instruction,
    }

    for drive in [
        Drive::Resume,
        Drive::Step,
        Drive::Statement,
        Drive::Instruction,
    ] {
        let mut session = session("print('unexpected')\n", false);
        session.terminate().unwrap();
        let mut before = session.view().unwrap();
        before.events.clear();
        match drive {
            Drive::Resume => session.resume().unwrap(),
            Drive::Step => assert_eq!(session.step().unwrap(), Progress::Done(())),
            Drive::Statement => {
                let snapshot = session.step_statement_debug().unwrap();
                assert_eq!(snapshot.state, SnapshotState::Terminated);
                assert_eq!(snapshot.stdout, "");
            }
            Drive::Instruction => {
                let snapshot = session.step_instruction_debug().unwrap();
                assert_eq!(snapshot.state, SnapshotState::Terminated);
                assert_eq!(snapshot.stdout, "");
            }
        }
        let after = session.view().unwrap();
        assert_eq!(after, before);
        assert!(after.terminated);
        assert!(!after.done);
        assert_eq!(after.stdout, b"");
        assert_eq!(after.retired, 0);
        session.dispose().unwrap();
    }
}

#[test]
fn single_slices_preserve_pending_bigint_work_and_debug_result() {
    let source = format!(
        "left = {}\nprint(left)\nresult = left + 2\n",
        "9".repeat(200)
    );
    let mut session = session(&source, true);
    let compile_work = session.view().unwrap().compile_work;
    let mut slices = 0;
    while !session.view().unwrap().done {
        session.step().unwrap();
        slices += 1;
        assert_eq!(session.view().unwrap().compile_work, compile_work);
    }
    assert!(slices > 200);
    let view = session.view().unwrap();
    assert_eq!(view.stdout, format!("{}\n", "9".repeat(200)).as_bytes());
    let (hex, bits) = session.debug_result().unwrap().unwrap();
    assert_eq!(bits, 665);
    assert_eq!(hex.len(), 167);
    assert!(view.retired > 0);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn persistent_session_retains_suspended_function_frames() {
    let source = "def descend(n):\n    if n == 0:\n        return 0\n    return descend(n - 1) + 1\nresult = descend(20)\nprint(result)\n";
    let mut session = session(source, true);
    let mut max_depth = 0;
    while !session.view().unwrap().done {
        session.step().unwrap();
        max_depth = max_depth.max(session.view().unwrap().frame_depth);
    }
    assert!(max_depth > 2);
    assert_eq!(session.view().unwrap().stdout, b"20\n");
    assert_eq!(session.debug_result().unwrap().unwrap().0, "14");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn failed_session_retains_observable_work_until_cleanup() {
    let mut session = HostSession::new(
        "result = 42\n",
        ResourceLimits {
            max_work: Some(1),
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        true,
    )
    .unwrap();
    assert_resource_failure(&mut session);
    let error = session.resume().unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(session.view().unwrap().work, 1);
    assert_resource_failure(&mut session);
    let second = session.resume().unwrap_err();
    assert_eq!(second.kind, ErrorKind::RuntimeError);
    assert_resource_failure(&mut session);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn runtime_failure_does_not_replay_or_destroy_the_session_before_close() {
    let mut session = session("print('before')\nresult = 1 // 0\n", true);
    let error = session.resume().unwrap_err();
    assert_eq!(error.kind, ErrorKind::ZeroDivision);
    let failed = session.view().unwrap();
    assert_eq!(failed.stdout, b"before\n");
    assert!(failed.failed);
    assert!(failed.live_heap_bytes > 0);
    let second = session.resume().unwrap_err();
    assert_eq!(second.kind, ErrorKind::RuntimeError);
    assert_eq!(session.view().unwrap().stdout, failed.stdout);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_files_use_workspace_paths_and_do_not_leak_into_children() {
    let mut session = HostSession::new_with_files(
        Some(
            "print(read_file('../../config.txt'))\nvm = VM(\"print(path_exists('/config.txt'))\")\nprint(vm.run(), end='')\n",
        ),
        None,
        &[("notes/../config.txt", "绢🙂")],
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    assert!(session.view().unwrap().work > 0);
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, "绢🙂\nFalse\n".as_bytes());
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn entry_file_is_read_from_the_prepared_workspace_before_compilation() {
    let mut session = HostSession::new_with_files(
        None,
        Some("/app/../main.sericite"),
        &[
            ("/main.sericite", "print(read_file('/input.txt'))\n"),
            ("/input.txt", "from workspace"),
        ],
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"from workspace\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_preparation_preserves_file_errors_and_work_limits() {
    let missing = HostSession::new_with_files(
        None,
        Some("/missing.sericite"),
        &[],
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap_err();
    assert_eq!(missing.kind, ErrorKind::FileNotFound);

    let conflict = HostSession::new_with_files(
        Some(""),
        None,
        &[("/parent", "file"), ("/parent/child", "invalid")],
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap_err();
    assert_eq!(conflict.kind, ErrorKind::NotDirectory);

    let denied = HostSession::new_with_files(
        Some(""),
        None,
        &[("/file", "contents")],
        ResourceLimits {
            max_work: Some(1),
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap_err();
    assert_eq!(denied.kind, ErrorKind::ResourceExhausted);
    assert_eq!(denied.resource, Some(ResourceKind::Work));
}
