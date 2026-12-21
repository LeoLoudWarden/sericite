use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::ErrorKind;
use sericite_core::session::HostSession;

#[test]
fn host_exec_preserves_environment_and_recovers_from_errors() {
    let mut session = HostSession::new(
        "value = 40\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session
        .install_argv(&["program".to_owned(), "arg".to_owned()])
        .unwrap();
    session.resume().unwrap();
    let view = session.exec("value += 2\nprint(value, argv)\n").unwrap();
    assert_eq!(
        String::from_utf8(view.stdout).unwrap(),
        "42 ['program', 'arg']\n"
    );
    let view = session.exec("print(len(argv))\n").unwrap();
    assert_eq!(
        String::from_utf8(view.stdout).unwrap(),
        "42 ['program', 'arg']\n2\n"
    );
    assert!(session.exec("print(missing)\n").is_err());
    assert!(session.view().unwrap().failed);
    let view = session.exec("print(value)\n").unwrap();
    assert!(!view.failed);
    assert_eq!(
        String::from_utf8(view.stdout).unwrap(),
        "42 ['program', 'arg']\n2\n42\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_session_view_stdout_is_cumulative_across_exec() {
    let mut session = HostSession::new(
        "print('a')\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    let view = session.exec("print('绢🙂')\n").unwrap();
    assert_eq!(view.stdout, "a\n绢🙂\n".as_bytes());
    let view = session.exec("print('c')\n").unwrap();
    assert_eq!(view.stdout, "a\n绢🙂\nc\n".as_bytes());
    assert_eq!(session.view().unwrap().stdout, view.stdout);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_exec_replaces_paused_execution() {
    let mut session = HostSession::new(
        "x = 1\nprint('old')\nx = 2\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.add_breakpoint(2, None).unwrap();
    session.resume().unwrap();
    assert!(session.view().unwrap().paused);

    let error = session.exec("x =").unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    let paused = session.view().unwrap();
    assert!(paused.paused);
    assert!(!paused.failed);

    let view = session.exec("print('new')\n").unwrap();
    assert_eq!(view.stdout, b"new\n");
    assert!(view.done);
    assert!(!view.paused);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_failed_exec_compilation_preserves_waiting_execution() {
    let mut session = HostSession::new(
        "x = 5\nvalue = input()\nx = 6\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert!(session.view().unwrap().waiting_input);

    let error = session.exec("x =").unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    let view = session.view().unwrap();
    assert!(!view.failed);
    assert!(view.waiting_input);
    session.feed_input("ok").unwrap();
    session.resume().unwrap();
    let view = session.exec("print(x)\n").unwrap();
    assert_eq!(view.stdout, b"6\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn repeated_host_exec_releases_every_discarded_completion_value() {
    for count in 0..=3 {
        let mut session = HostSession::new(
            "a = 0\n",
            ResourceLimits::default(),
            CompileLimits::default(),
            false,
        )
        .unwrap();
        for index in 0..count {
            let view = session.exec(&format!("a = {index}\n")).unwrap();
            assert!(view.stdout.is_empty());
        }
        let view = session.dispose().unwrap();
        assert_eq!(view.live_heap_bytes, 0, "exec count: {count}");
    }
}

#[test]
fn host_exec_releases_ascii_multiline_unicode_and_unbuffered_output_values() {
    for (source, expected) in [
        ("print('ascii')\n", "ascii\n"),
        ("print('first')\nprint('second')\n", "first\nsecond\n"),
        ("print('绢🙂')\n", "绢🙂\n"),
    ] {
        let mut session = HostSession::new(
            "",
            ResourceLimits::default(),
            CompileLimits::default(),
            false,
        )
        .unwrap();
        let view = session.exec(source).unwrap();
        assert_eq!(view.stdout, expected.as_bytes());
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }

    let mut session = HostSession::new(
        "",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.set_buffer_output(false);
    let view = session.exec("print('unbuffered')\n").unwrap();
    assert!(view.stdout.is_empty());
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_exec_releases_output_when_execution_waits_for_input() {
    for resume in [false, true] {
        let mut session = HostSession::new(
            "",
            ResourceLimits::default(),
            CompileLimits::default(),
            false,
        )
        .unwrap();
        let view = session
            .exec("print('before')\nvalue = input()\nprint(value)\n")
            .unwrap();
        assert!(view.waiting_input);
        assert_eq!(view.stdout, b"before\n");
        if resume {
            session.feed_input("绢🙂").unwrap();
            session.resume().unwrap();
            assert_eq!(session.view().unwrap().stdout, "before\n绢🙂\n".as_bytes());
        }
        assert_eq!(
            session.dispose().unwrap().live_heap_bytes,
            0,
            "resume: {resume}"
        );
    }
}
