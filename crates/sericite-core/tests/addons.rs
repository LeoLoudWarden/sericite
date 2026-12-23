use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::session::{HostSession, SessionView};
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> Result<SessionView, Error> {
    execute_with_limits(source, ResourceLimits::default())
}

fn execute_with_limits(source: &str, limits: ResourceLimits) -> Result<SessionView, Error> {
    let mut session = HostSession::new(source, limits, CompileLimits::default(), false)?;
    let result = session.resume();
    match result {
        Ok(()) => session.view(),
        Err(error) => {
            let view = session.dispose()?;
            assert_eq!(
                view.live_heap_bytes,
                0,
                "{error:?}; stdout={:?}",
                String::from_utf8_lossy(&view.stdout)
            );
            Err(error)
        }
    }
}

#[test]
fn addon_retains_shared_definition_environment() {
    let view = execute(
        "count = 0\ndef increment():\n    global count\n    count += 1\n    return count\nvm = VM(\"from __addon__ import increment\\nprint(increment())\\nprint(increment())\", addons={'increment': increment})\nprint(vm.run(), end='')\nprint(count)\n",
    )
    .unwrap();
    assert_eq!(view.stdout, b"1\n2\n2\n");
}

#[test]
fn result_else_observes_vacuum_and_none_across_authorized_vm_calls() {
    let child = "from __addon__ import vacuum, none\ndef local():\n    return\nprint(vacuum() else 42)\nprint(none() else local())\nprint(local() else 9)\nvalue = 'keep'\nvalue = vacuum() else:\n    print('suite')\nprint(value)\n";
    let source = format!(
        "def vacuum():\n    return\ndef none():\n    return None\nvm = VM({child:?}, addons={{'vacuum': vacuum, 'none': none}})\nprint(vm.run(), end='')\n"
    );
    let view = execute(&source).unwrap();
    assert_eq!(view.stdout, b"42\nNone\n9\nsuite\nkeep\n");
}

#[test]
fn for_by_uses_authorized_function_with_its_original_home() {
    let child = "from __addon__ import producer\nfor item by producer:\n    print(item)\nelse:\n    print('done')\n";
    let source = format!(
        "base = 10\ndef make():\n    value = 0\n    def produce():\n        nonlocal value\n        if value == 2:\n            return\n        value += 1\n        if value == 2:\n            return None\n        return base + value\n    return produce\nproducer = make()\nvm = VM({child:?}, addons={{'producer': producer}})\nprint(vm.run(), end='')\n"
    );
    let view = execute(&source).unwrap();
    assert_eq!(view.stdout, b"11\nNone\ndone\n");
}

#[test]
fn closures_and_regranting_keep_original_home() {
    let direct = execute("base = 10\ndef make(x):\n    def add(y):\n        return base + x + y\n    return add\nf = make(5)\nprint(f(2))\n").unwrap();
    assert_eq!(direct.stdout, b"17\n");
    let child = "from __addon__ import make\nbase = 1000\nf = make(5)\nprint(f(2))\ngrandchild = VM(\"from __addon__ import f\\nprint(f(3))\", addons={'f': f})\nprint(grandchild.run())";
    let source = format!(
        "base = 10\ndef make(x):\n    def add(y):\n        return base + x + y\n    return add\nsub = VM({child:?}, addons={{'make': make}})\nprint(sub.run())"
    );
    let view = execute(&source).unwrap();
    assert_eq!(view.stdout, b"17\n18\n\n\n");
}

#[test]
fn missing_export_and_invalid_addon_tables_fail_without_leaks() {
    let error = execute("vm = VM('from __addon__ import missing')\nvm.run()\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ImportError);
    for source in [
        "vm = VM('', addons=1)\n",
        "def f():\n    return 1\nvm = VM('', addons={'bad-name': f})\n",
        "vm = VM('', addons={'value': 1})\n",
        "def f():\n    return 1\nvm = VM(1, addons={'f': f})\n",
        "def f():\n    return 1\nvm = VM(addons={'f': f})\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError);
    }
}

#[test]
fn builtin_named_script_addon_uses_alias_and_preserves_builtin_binding_rule() {
    let view = execute(
        "def measure(value):\n    return 3\nchild = VM(\"from __addon__ import len as host_len\\nprint(host_len([1, 2, 3]))\", addons={'len': measure})\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(view.stdout, b"3\n");

    let error = execute(
        "def measure(value):\n    return 3\nchild = VM('from __addon__ import len', addons={'len': measure})\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
}

fn capture_program(max_work: Option<u64>) -> Result<SessionView, Error> {
    let source = "box = [None]\ndef capture(value):\n    box[0] = value\na = VM(\"from __addon__ import capture\\ndef f():\\n    return 1\\ncapture(f)\", addons={'capture': capture}, max_work=-1)\na.run()\nbefore_b = True\nb = VM(\"from __addon__ import f\\nprint(f())\", addons={'f': box[0]})\nprint(b.run(), end='')\n";
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let route = kernel.route(&[root])?;
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    while vm.register(&program, "before_b").is_none() {
        vm.step(&program, &mut meter)?;
    }
    let required = meter.account_work(1)?;
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    drop(meter);
    if max_work.is_none() {
        let source = source.replace("before_b = True\n", "");
        let mut session = HostSession::new(
            &source,
            ResourceLimits {
                max_work: None,
                ..ResourceLimits::default()
            },
            CompileLimits::default(),
            false,
        )?;
        session.resume()?;
        return session.view();
    }
    let source = source.replace("max_work=-1", &format!("max_work={required}"));
    execute_with_limits(&source, ResourceLimits::default())
}

#[test]
fn sibling_home_and_caller_limits_are_independent() {
    let view = capture_program(None).unwrap();
    assert_eq!(view.stdout, b"1\n");
    let error = capture_program(Some(0)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted, "{error:?}");
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(error.account, Some(1));
}

#[test]
fn escaped_function_remains_valid_after_home_dispose() {
    let source = "box = [None]\ndef capture(value):\n    box[0] = value\na = VM(\"from __addon__ import capture\\ndef f():\\n    return 1\\ncapture(f)\", addons={'capture': capture})\na.run()\na.dispose()\n";
    let mut session = HostSession::new(
        source,
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn disposed_home_is_rejected_cleanly() {
    let source = "box = [None]\ndef capture(value):\n    box[0] = value\na = VM(\"from __addon__ import capture\\ndef f():\\n    return 1\\ncapture(f)\", addons={'capture': capture})\na.run()\na.dispose()\nb = VM(\"from __addon__ import f\\nf()\", addons={'f': box[0]})\nb.run()\n";
    let error = execute(source).unwrap_err();
    assert_eq!(error.kind, ErrorKind::RuntimeError, "{error:?}");
}

#[test]
fn detached_home_file_access_is_catchable_without_blocking_pure_functions() {
    let view = execute(
        "box = [None]\ndef capture(value):\n    box[0] = value\ntarget = VM(\"def pure():\\n    return 42\\ndef operate(choice):\\n    if choice == 0:\\n        return read_file('/secret')\\n    if choice == 1:\\n        return path_exists('/secret')\\n    if choice == 2:\\n        return write_file('/new', 'x')\\n    if choice == 3:\\n        return delete_file('/secret')\\n    if choice == 4:\\n        return rename_file('/secret', '/other')\\n    if choice == 5:\\n        return copy_file('/secret', '/copy')\\n    if choice == 6:\\n        return make_dir('/dir')\\n    if choice == 7:\\n        return list_dir('/')\\n    if choice == 8:\\n        return delete_dir('/dir')\\n    if choice == 9:\\n        return rename_dir('/dir', '/other')\\n    if choice == 10:\\n        return copy_dir('/dir', '/copy')\\n    if choice == 11:\\n        import missing\\nfrom __addon__ import capture\\ncapture([pure, operate])\", addons={'capture': capture})\ntarget.run()\ntarget.take_fs()\nconsumer = VM(\"from __addon__ import pure, operate\\nprint(pure())\\nfor choice in range(12):\\n    try:\\n        operate(choice)\\n    except runtime_error as error:\\n        print(error.kind)\", addons={'pure': box[0][0], 'operate': box[0][1]})\nprint(consumer.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(view.stdout).unwrap(),
        format!("42\n{}", "runtime_error\n".repeat(12))
    );
}

#[test]
fn foreign_frames_use_grant_name_and_hide_definition_lines() {
    let view = execute(
        "def fail():\n    global definition_only_name\n    return definition_only_name\nvm = VM(\"from __addon__ import fail as public\\ntry:\\n    public()\\nexcept name_error as error:\\n    for frame in error.frames:\\n        print(frame.function, frame.line)\", addons={'fail': fail})\nprint(vm.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(view.stdout, b"<module> 3\nfail None\n");
}

#[test]
fn foreign_contract_diagnostics_use_grant_name_and_structure_only() {
    let view = execute(
        "schema SecretSchema:\n    secret_field: int\ndef SecretFn(secret_param: SecretSchema):\n    return secret_param\ndef SecretResult() -> SecretSchema:\n    return {}\ndef SecretAttribute(secret_param: SecretSchema):\n    return secret_param.missing\ndef SecretAssignment():\n    value: SecretSchema = {}\n    return value\nchild = VM(\"from __addon__ import PubFn, PubResult, PubAttribute, PubAssignment\\nschema OtherSchema:\\n    other_field: int\\nschema PublicSchema:\\n    secret_field: int\\ntry:\\n    PubFn(OtherSchema(1))\\nexcept contract_error as error:\\n    print(error.message)\\ntry:\\n    PubResult()\\nexcept contract_error as error:\\n    print(error.message)\\ntry:\\n    PubAttribute(PublicSchema(1))\\nexcept attribute_error as error:\\n    print(error.message)\\ntry:\\n    PubAssignment()\\nexcept contract_error as error:\\n    print(error.message)\", addons={'PubFn': SecretFn, 'PubResult': SecretResult, 'PubAttribute': SecretAttribute, 'PubAssignment': SecretAssignment})\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(
        view.stdout,
        b"argument of PubFn: expected {secret_field: int}, got record\nreturn value of PubResult: expected {secret_field: int}, got dict\nrecord {secret_field: int} has no field 'missing'\nannotated assignment: expected {secret_field: int}, got dict\n"
    );
}

#[test]
fn local_contract_diagnostics_keep_scoped_labels() {
    let view = execute(
        "schema SecretSchema:\n    secret_field: int\ndef SecretFn(secret_param: SecretSchema):\n    return secret_param\ndef SecretResult() -> SecretSchema:\n    return {}\ntry:\n    SecretFn({})\nexcept contract_error as error:\n    print(error.message)\ntry:\n    SecretResult()\nexcept contract_error as error:\n    print(error.message)\n",
    )
    .unwrap();
    assert_eq!(
        view.stdout,
        b"argument secret_param of SecretFn: expected SecretSchema {secret_field: int}, got dict\nreturn value of SecretResult: expected SecretSchema {secret_field: int}, got dict\n"
    );
}

#[test]
fn addon_table_and_shared_globals_survive_exec() {
    let view = execute(
        "count = 0\ndef increment():\n    global count\n    count += 1\n    return count\nvm = VM('from __addon__ import increment', addons={'increment': increment})\nvm.run()\nprint(vm.exec('print(increment())'), end='')\nprint(vm.exec('print(increment())'), end='')\nprint(count)\n",
    )
    .unwrap();
    assert_eq!(view.stdout, b"1\n2\n2\n");
}

#[test]
fn addon_frames_and_programs_survive_collection_at_every_slice() {
    let source = "base = 10\ndef make(x):\n    def add(y):\n        return base + x + y\n    return add\nvm = VM(\"from __addon__ import make\\nf = make(5)\\nprint(f(2))\", addons={'make': make})\nprint(vm.run(), end='')\nprint(vm.exec('print(f(2))'), end='')\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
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
    assert_eq!(vm.stdout().bytes(), b"17\n17\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_during_addon_vm_creation_releases_every_wrapper() {
    let source = "def f():\n    return 1\nvm = VM('pass', addons={'f': f})\n";
    for slices in 0..64 {
        let mut session = HostSession::new(
            source,
            ResourceLimits::default(),
            CompileLimits::default(),
            false,
        )
        .unwrap();
        for _ in 0..slices {
            if session.view().unwrap().done {
                break;
            }
            session.step().unwrap();
        }
        assert_eq!(
            session.dispose().unwrap().live_heap_bytes,
            0,
            "slice {slices}"
        );
    }
}
