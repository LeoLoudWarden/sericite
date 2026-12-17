use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::Error;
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
fn absolute_import_executes_once_and_returns_cached_module() {
    let mut session = HostSession::new_with_files(
        Some("import util\nimport util\nprint(util.answer)\n"),
        None,
        &[("/util.sericite", "print('load')\nanswer = 42\n")],
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    for _ in 0..10000 {
        session.step().unwrap();
        if session.view().unwrap().done {
            break;
        }
    }
    let view = session.view().unwrap();
    assert!(view.done, "{view:?}");
    assert_eq!(view.stdout, b"load\n42\n");
}

#[test]
fn aliases_share_identity_and_module_globals_stay_independent() {
    let view = execute(
        "import util as u\nimport util as other\nx = 99\nprint(u == other)\nprint(u.get(), x)\nprint(other.get())\n",
        &[(
            "/util.sericite",
            "x = 10\ndef get():\n    return x\n",
        )],
    )
    .unwrap();
    assert_eq!(view.stdout, b"True\n10 99\n10\n");
}

#[test]
fn missing_module_uses_import_error() {
    let error = execute("import missing\n", &[]).unwrap_err();
    assert_eq!(error.kind, sericite_core::error::ErrorKind::ImportError);
}
