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
    assert_eq!(String::from_utf8(view.stdout).unwrap(), "2\n");
    assert!(session.exec("print(missing)\n").is_err());
    assert!(session.view().unwrap().failed);
    let view = session.exec("print(value)\n").unwrap();
    assert!(!view.failed);
    assert_eq!(String::from_utf8(view.stdout).unwrap(), "42\n");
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
    session.dispose().unwrap();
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
    session.dispose().unwrap();
}
