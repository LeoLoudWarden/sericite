use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::session::HostSession;

fn execute(source: &str) -> Result<String, Error> {
    let mut session = HostSession::new(
        source,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )?;
    session.resume()?;
    Ok(String::from_utf8(session.view()?.stdout).unwrap())
}

#[test]
fn direct_and_saved_vm_methods_share_the_same_function_call_path() {
    let output = execute(
        "vm = VM(\"print('ok')\")\nrun = vm.run\nrun()\nread = vm.stdout\nprint(read(), end='')\n",
    )
    .unwrap();
    assert_eq!(output, "ok\n");
}

#[test]
fn bound_vfs_methods_retain_the_receiver_and_accept_keywords() {
    let output = execute(
        "fs = VFS()\nwrite = fs.write_file\nwrite(path='/answer.txt', text='42')\nread = fs.read_file\nprint(read(path='/answer.txt'))\n",
    )
    .unwrap();
    assert_eq!(output, "42\n");
}

#[test]
fn bound_vfs_method_rejects_a_consumed_receiver_as_runtime_error() {
    let output = execute(
        "fs = VFS()\nfs.write_file('/secret.txt', 'target secret')\nread = fs.read_file\nvm = VM('', fs=fs)\nvm.run()\nreturned = vm.take_fs()\ntry:\n    read('/secret.txt')\nexcept runtime_error as error:\n    print(error.kind)\nprint(returned.read_file('/secret.txt'))\n",
    )
    .unwrap();
    assert_eq!(output, "runtime_error\ntarget secret\n");
}

#[test]
fn bound_exec_preserves_the_target_session() {
    let output = execute(
        "vm = VM('value = 1')\nvm.run()\ndeliver = vm.exec\ndeliver(source='value += 1\\nprint(value)')\nread = vm.stdout\nprint(read(), end='')\n",
    )
    .unwrap();
    assert_eq!(output, "2\n");
}

#[test]
fn bound_native_function_can_escape_through_an_addon_closure() {
    let output = execute(
        "target = VM(\"print('inside')\")\ntarget.run()\nread = target.stdout\ndef leak():\n    return read\nsub = VM(\"from __addon__ import leak\\nread = leak()\\nprint(read(), end='')\", addons={'leak': leak})\nprint(sub.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(output, "inside\n");
}

#[test]
fn native_method_lookup_is_closed_by_receiver_type() {
    let error = execute("items = [1]\nitems.run()\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::AttributeError, "{error:?}");
    let error = execute("fs = VFS()\nfs.run()\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::AttributeError, "{error:?}");
}

#[test]
fn bound_native_call_has_an_exact_work_boundary() {
    let source =
        "vm = VM(\"print('ok')\")\nrun = vm.run\nrun()\nread = vm.stdout\nprint(read(), end='')\n";
    let mut baseline = HostSession::new(
        source,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    baseline.resume().unwrap();
    let required = baseline.view().unwrap().work;
    baseline.dispose().unwrap();

    let mut denied = HostSession::new(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    let error = denied.resume().unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(denied.view().unwrap().work, required - 1);
    denied.dispose().unwrap();

    let mut accepted = HostSession::new(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().work, required);
    accepted.dispose().unwrap();
}
