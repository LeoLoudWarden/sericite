use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::vm::RegisterVm;

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    }
}

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(source, limits()).map(|(stdout, _)| stdout)
}

fn execute_with_limits(source: &str, limits: ResourceLimits) -> Result<(String, u64), Error> {
    let mut kernel = Kernel::new(limits);
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let route = kernel.route(&[root])?;
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    let result = vm.run(&program, &mut meter);
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    let work = meter.account_work(root)?;
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    result.map(|()| (stdout, work))
}

#[test]
fn catches_errors_and_constructs_safe_exception_records() {
    let stdout = execute(
        "try:\n    int('wrong')\nexcept conversion_error as error:\n    print(error.kind)\n    error.kind = 'changed'\n    print(error.kind)\ntry:\n    raise '绢🙂'\nexcept ... as error:\n    print(error.message)\n",
    )
    .unwrap();
    assert_eq!(stdout, "conversion_error\nchanged\n绢🙂\n");
}

#[test]
fn static_filters_groups_and_source_order_select_handlers() {
    let stdout = execute(
        "try:\n    value = {}\n    value['missing']\nexcept index_error:\n    print('wrong')\nexcept lookup_error as error:\n    print(error.kind)\ntry:\n    raise 'x'\nexcept (zero_division, raise_error):\n    print('second')\nexcept ...:\n    print('wrong')\n",
    )
    .unwrap();
    assert_eq!(stdout, "key_error\nsecond\n");
}

#[test]
fn else_and_finally_follow_normal_caught_and_unmatched_paths() {
    let stdout = execute(
        "try:\n    x = 1\nexcept ...:\n    print('wrong')\nelse:\n    print('else')\nfinally:\n    print('finally')\ntry:\n    raise 'x'\nexcept raise_error:\n    print('caught')\nelse:\n    print('wrong')\nfinally:\n    print('cleanup')\n",
    )
    .unwrap();
    assert_eq!(stdout, "else\nfinally\ncaught\ncleanup\n");
    let error = execute(
        "try:\n    raise 'x'\nexcept zero_division:\n    print('wrong')\nfinally:\n    print('outer')\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::RaiseError);
    assert_eq!(error.text(), "x");
}

#[test]
fn nested_finally_runs_once_and_preserves_original_error() {
    let error = execute(
        "try:\n    try:\n        raise 'x'\n    finally:\n        print('inner')\nfinally:\n    print('outer')\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::RaiseError);
    assert_eq!(error.frames.len(), 1);
}

#[test]
fn finally_covers_return_break_and_continue_without_copies() {
    let stdout = execute(
        "def f(flag):\n    try:\n        try:\n            if flag:\n                return 1\n            return 2\n        finally:\n            print('inner')\n    finally:\n        print('outer')\nprint(f(True))\nprint(f(False))\nfor i in [0, 1, 2, 3]:\n    try:\n        if i == 1:\n            continue\n        if i == 3:\n            break\n    finally:\n        print(i)\n",
    )
    .unwrap();
    assert_eq!(stdout, "inner\nouter\n1\ninner\nouter\n2\n0\n1\n2\n3\n");
}

#[test]
fn new_errors_in_finally_replace_the_exit_and_bypass_the_same_handler() {
    for source in [
        "def f():\n    try:\n        return 1\n    finally:\n        print('cleanup')\n        x = 1 / 0\ntry:\n    f()\nexcept zero_division:\n    print('caught')\n",
        "try:\n    while True:\n        try:\n            break\n        finally:\n            print('cleanup')\n            x = 1 / 0\nexcept zero_division:\n    print('caught')\n",
        "try:\n    for i in [1]:\n        try:\n            continue\n        finally:\n            print('cleanup')\n            x = 1 / 0\nexcept zero_division:\n    print('caught')\n",
    ] {
        assert_eq!(execute(source).unwrap(), "cleanup\ncaught\n");
    }
    let stdout = execute(
        "def f():\n    try:\n        try:\n            return 1\n        finally:\n            print('inner')\n            x = 1 / 0\n    finally:\n        print('outer')\ntry:\n    f()\nexcept zero_division:\n    print('caught')\n",
    )
    .unwrap();
    assert_eq!(stdout, "inner\nouter\ncaught\n");
}

#[test]
fn bare_raise_restores_lexical_outer_errors_and_preserves_frames() {
    let stdout = execute(
        "try:\n    try:\n        raise 'outer'\n    except raise_error:\n        try:\n            raise 'inner'\n        except raise_error:\n            pass\n        finally:\n            raise\nexcept raise_error as error:\n    print(error.message)\n    print(error.frames[0].line)\n",
    )
    .unwrap();
    assert_eq!(stdout, "outer\n3\n");
    let error = execute("raise\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::RaiseError);
    let error = execute("raise 42\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
}

#[test]
fn errors_cross_frames_with_stable_function_names_and_lines() {
    let error = execute(
        "def inner():\n    raise 'bad'\ndef outer():\n    inner()\ntry:\n    outer()\nexcept ...:\n    raise\n",
    )
    .unwrap_err();
    assert_eq!(
        error
            .frames
            .iter()
            .map(|frame| (frame.function.as_str(), frame.line))
            .collect::<Vec<_>>(),
        [
            ("<module>", Some(6)),
            ("outer", Some(4)),
            ("inner", Some(2))
        ]
    );
    let stdout = execute(
        "def inner():\n    return 1 / 0\ndef outer():\n    return inner()\ntry:\n    outer()\nexcept zero_division as error:\n    print(error.frames[0].function)\n    print(error.frames[0].line)\n    print(error.frames[1].function)\n    print(error.frames[1].line)\n    print(error.frames[2].function)\n    print(error.frames[2].line)\n",
    )
    .unwrap();
    assert_eq!(stdout, "<module>\n6\nouter\n4\ninner\n2\n");
}

#[test]
fn exception_bindings_obey_closure_and_global_storage() {
    let stdout = execute(
        "error = None\ndef f():\n    global error\n    try:\n        raise 'global'\n    except raise_error as error:\n        pass\ndef outer():\n    try:\n        raise 'cell'\n    except raise_error as caught:\n        def read():\n            return caught.message\n        return read\nf()\nprint(error.message)\nprint(outer()())\n",
    )
    .unwrap();
    assert_eq!(stdout, "global\ncell\n");
}

#[test]
fn child_errors_are_catchable_without_exposing_child_frames() {
    let stdout = execute(
        "sub = VM(\"raise 'child'\")\ntry:\n    sub.run()\nexcept raise_error as error:\n    print(error.message)\n    print(len(error.frames))\n    print(error.frames[0].function)\n    print(error.frames[0].line)\n",
    )
    .unwrap();
    assert_eq!(stdout, "child\n1\n<module>\n3\n");
}

#[test]
fn host_trace_and_current_vm_trace_remain_separate_across_vms() {
    let error = execute("sub = VM(\"def inner():\\n    raise 'child'\\ninner()\")\nsub.run()\n")
        .unwrap_err();
    assert_eq!(
        error
            .frames
            .iter()
            .map(|frame| (frame.function.as_str(), frame.line))
            .collect::<Vec<_>>(),
        [("<module>", Some(2))]
    );
    assert_eq!(
        error
            .host_frames()
            .iter()
            .map(|frame| (frame.function.as_str(), frame.line))
            .collect::<Vec<_>>(),
        [("<module>", Some(3)), ("inner", Some(2))]
    );
}

#[test]
fn own_resource_and_internal_errors_cannot_be_caught() {
    let error = execute_with_limits(
        "try:\n    while True:\n        pass\nexcept ...:\n    print('wrong')\n",
        ResourceLimits {
            max_work: Some(100),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
}

#[test]
fn invalid_exception_syntax_is_rejected_without_leaks() {
    for source in [
        "try:\n    pass\n",
        "try:\n    pass\nelse:\n    pass\n",
        "try:\n    pass\nexcept ():\n    pass\n",
        "try:\n    pass\nexcept unknown_error:\n    pass\n",
        "try:\n    pass\nexcept internal_error:\n    pass\n",
        "try:\n    pass\nexcept value:\n    pass\n",
        "try:\n    pass\nexcept ... as 1:\n    pass\n",
    ] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "{source:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn exception_execution_has_an_exact_work_boundary() {
    let source = "try:\n    raise 'problem'\nexcept raise_error as error:\n    print(error.kind)\n    print(error.message)\nfinally:\n    print('done')\n";
    let (_, required) = execute_with_limits(source, limits()).unwrap();
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let (_, actual) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(actual, required);
}

#[test]
fn every_exception_record_and_raise_slice_charges_at_most_one_work() {
    let source = "def f():\n    raise '绢🙂'\ntry:\n    f()\nexcept raise_error as error:\n    print(error.message)\nfinally:\n    print('done')\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let resumed = vm.has_pending();
        let before = meter.account_work(root).unwrap();
        if vm.step(&program, &mut meter).unwrap() == Progress::Done(()) {
            break;
        }
        let charged = meter.account_work(root).unwrap() - before;
        if resumed {
            assert!(charged <= 1, "resumed slice charged {charged}");
        }
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn exception_records_are_snapshots_not_mutable_internal_errors() {
    let stdout = execute(
        "try:\n    try:\n        raise 'original'\n    except raise_error as error:\n        error.kind = 'changed'\n        error.message = 'changed'\n        error.frames = []\n        raise\nexcept raise_error as error:\n    print(error.kind)\n    print(error.message)\n    print(error.frames[0].line)\n",
    )
    .unwrap();
    assert_eq!(stdout, "raise_error\noriginal\n3\n");
}

#[test]
fn nested_compile_and_dynamic_contract_diagnostics_remain_catchable() {
    let stdout = execute(
        "try:\n    VM('a = = 1')\nexcept syntax_error as error:\n    print(error.kind)\nschema Payload:\n    value: int\ndef invalid() -> Payload:\n    return 1\ntry:\n    invalid()\nexcept contract_error as error:\n    print(error.message)\n",
    )
    .unwrap();
    assert!(
        stdout == "syntax_error\nreturn value of invalid: expected Payload {value: int}, got int\n",
        "{stdout:?}"
    );
}

#[test]
fn collection_between_every_exception_slice_preserves_all_pending_state() {
    let source = "def inner(value):\n    try:\n        raise 'bad'\n    finally:\n        print('inner')\ndef outer(value):\n    return inner(value)\nvalue = ['keep']\ntry:\n    outer(value)\nexcept raise_error as error:\n    print(error.message)\n    print(value)\nfinally:\n    print('outer')\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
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
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "inner\nbad\n['keep']\nouter\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_during_capture_unwind_record_and_finally_releases_everything() {
    let source = "def inner(value):\n    try:\n        raise 'bad'\n    finally:\n        print('inner')\ndef outer(value):\n    return inner(value)\nvalue = ['keep']\ntry:\n    outer(value)\nexcept raise_error as error:\n    print(error.message)\n    print(value)\nfinally:\n    print('outer')\n";
    for steps in [1, 5, 10, 20, 40, 80, 120, 180, 260, 400] {
        let mut kernel = Kernel::new(limits());
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        for _ in 0..steps {
            if vm.step(&program, &mut meter).unwrap() == Progress::Done(()) {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps={steps}");
    }
}

#[test]
fn child_contract_labels_are_sanitized_but_raise_messages_survive() {
    let stdout = execute(
        "sub = VM(\"schema Secret via make_secret:\\n    value: int\\nmake_secret('bad')\")\ntry:\n    sub.run()\nexcept contract_error as error:\n    print(error.message)\nother = VM(\"raise 'public message'\")\ntry:\n    other.run()\nexcept raise_error as error:\n    print(error.message)\n",
    )
    .unwrap();
    assert_eq!(stdout, "contract requirement failed\npublic message\n");
}

#[test]
fn bare_raise_never_uses_a_stale_sibling_exception_slot() {
    let stdout = execute(
        "try:\n    try:\n        raise 'outer'\n    except raise_error:\n        try:\n            raise 'sibling'\n        except raise_error:\n            pass\n        try:\n            pass\n        finally:\n            raise\nexcept raise_error as error:\n    print(error.message)\n",
    )
    .unwrap();
    assert_eq!(stdout, "outer\n");
}
