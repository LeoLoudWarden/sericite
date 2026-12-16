use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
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
    let view = session.exec("print(value)\n").unwrap();
    assert_eq!(String::from_utf8(view.stdout).unwrap(), "42\n");
}
