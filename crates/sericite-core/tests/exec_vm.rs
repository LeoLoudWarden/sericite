use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::heap::VmState;
use sericite_core::job::Progress;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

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
    assert_eq!(kernel.account(root)?.live_descendants(), 0);
    result.map(|()| (stdout, work))
}

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .map(|(stdout, _)| stdout)
}

#[test]
fn exec_reuses_module_bindings_and_returns_only_new_stdout() {
    let stdout = execute(
        "vm = VM('value = 40')\nvm.run()\nprint(vm.exec('value += 2\\nprint(value)'), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "42\n");
}

#[test]
fn exec_before_first_run_retains_names_missing_from_intermediate_deliveries() {
    let stdout = execute(
        "vm = VM('not_run = 99')\nfirst = vm.exec('value = 40')\nsecond = vm.exec('other = 2')\nthird = vm.exec('print(value + other)')\nretained = vm.run()\nprint(first == '', second == '', third == retained)\nprint(retained, end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "True True True\n42\n");
}

#[test]
fn exec_preserves_retained_stdout_while_run_still_returns_the_whole_buffer() {
    let stdout = execute(
        "vm = VM(\"print('old')\")\nprint(vm.run(), end='')\nprint(vm.exec(\"print('new')\"), end='')\nprint(vm.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "old\nnew\nold\nnew\n");
}

#[test]
fn exec_preserves_queued_input_workspace_and_child_account() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM(\"write_file('/state', 'initial')\")\nvm.run()\nvm.feed_input('queued')\nprint(vm.exec(\"value = input()\\nwrite_file('/state', value)\\nprint(read_file('/state'))\"), end='')\nreturned = vm.take_fs()\nprint(returned.read_file('/state'))\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    assert_eq!(meter.vm(target).unwrap().state(), VmState::Done);
    assert_eq!(meter.account_live_descendants(root).unwrap(), 1);
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "queued\nqueued\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn old_constants_owned_objects_and_code_history_survive_collection() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('number = 40\\nitems = [2]')\nvm.run()\nvm.exec('other = 1')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&program, &vm);
    kernel.run_collection(&roots).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let number = meter
        .vm_register(target, "number")
        .unwrap()
        .and_then(Value::as_bigint)
        .unwrap();
    assert_eq!(meter.bigint(number).unwrap().to_hex(), "28");
    let items = meter
        .vm_register(target, "items")
        .unwrap()
        .and_then(Value::as_sequence)
        .unwrap()
        .0;
    assert_eq!(meter.sequence(items).unwrap().elements().len(), 1);
    assert!(meter.vm_register(target, "not_run").unwrap().is_none());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn exec_can_be_collected_at_every_native_slice() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('value = 40')\nvm.run()\nvm.exec(\"print('绢🙂' * 40)\")\nvm.exec('other = value + 2\\nprint(other)')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let progress = vm.step(&program, &mut meter).unwrap();
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if progress == Progress::Done(()) {
            break;
        }
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn exec_has_an_exact_work_boundary_and_closed_arguments() {
    let source = "vm = VM('value = 40')\nvm.run()\noutput = vm.exec('value += 2\\nprint(value)')\n";
    let unlimited = ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    };
    let (_, required) = execute_with_limits(source, unlimited).unwrap();
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..unlimited
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let (_, actual) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..unlimited
        },
    )
    .unwrap();
    assert_eq!(actual, required);

    assert_eq!(
        execute("vm = VM('')\nvm.exec()\n").unwrap_err().kind,
        ErrorKind::TypeError
    );
    assert_eq!(
        execute("vm = VM('')\nvm.exec(1)\n").unwrap_err().kind,
        ErrorKind::TypeError
    );
}

#[test]
fn failed_exec_compilation_preserves_completed_module_and_charges_no_child_work() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('value = 40')\nvm.run()\nmarker = True\ntry:\n    vm.exec('(')\nexcept syntax_error:\n    caught = True\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    while vm.register(&program, "marker").is_none() {
        vm.step(&program, &mut meter).unwrap();
    }
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    let child_work = meter.account_work(child).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(meter.account_work(child).unwrap(), child_work);
    assert_eq!(meter.vm(target).unwrap().state(), VmState::Done);
    assert_eq!(
        meter
            .vm_register(target, "value")
            .unwrap()
            .and_then(Value::as_bigint)
            .map(|handle| meter.bigint(handle).unwrap().to_hex()),
        Some("28".to_owned())
    );
    assert!(vm.register(&program, "caught").is_some());
    assert!(meter.account_work(root).unwrap() > child_work);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn old_functions_read_and_write_current_module_bindings() {
    let stdout = execute(
        "vm = VM(\"later = 0\\nstored = 0\\ndef get():\\n    return later\\ndef set_value(value):\\n    global stored\\n    stored = value\")\nvm.run()\nprint(vm.exec('later = 7\\nprint(get())'), end='')\nprint(vm.exec('set_value(9)'), end='')\nprint(vm.exec('print(stored)'), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "7\n9\n");
}

#[test]
fn old_closures_keep_captures_across_deliveries() {
    let stdout = execute(
        "vm = VM(\"def outer(x):\\n    def inner(y):\\n        return x + y\\n    return inner\")\nvm.run()\nvm.exec('add = outer(40)')\nprint(vm.exec('print(add(2))'), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "42\n");
}

#[test]
fn old_recursive_functions_resolve_their_original_home() {
    let stdout = execute(
        "vm = VM(\"def fact(n):\\n    if n == 0:\\n        return 1\\n    return n * fact(n - 1)\")\nvm.run()\nprint(vm.exec('print(fact(5))'), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "120\n");
}

#[test]
fn exec_recovers_runtime_error_with_latest_committed_bindings() {
    let stdout = execute(
        "vm = VM('x = 5')\nvm.run()\ntry:\n    vm.exec(\"x = 6\\nprint('before')\\nraise 'boom'\")\nexcept raise_error:\n    print('caught')\nprint(vm.exec('print(x)'), end='')\nprint(vm.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "caught\n6\nbefore\n6\n");
}

#[test]
fn exec_replaces_waiting_function_and_preserves_root_bindings_without_finally() {
    let stdout = execute(
        "vm = VM(\"x = 5\\ndef wait():\\n    global x\\n    x = 6\\n    try:\\n        input()\\n    finally:\\n        print('wrong finally')\\nwait()\")\nprint(vm.run(), end='')\nprint(vm.exec(\"print(x)\\nprint('replacement')\"), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "6\nreplacement\n");
}

#[test]
fn exec_replaces_paused_scene() {
    let stdout = execute(
        "vm = VM(\"x = 1\\nprint('old')\\nx = 2\")\nvm.add_breakpoint(2)\nvm.run()\nprint(vm.exec(\"print('new')\"), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "new\n");
}

#[test]
fn compile_failure_preserves_paused_scene() {
    let stdout = execute(
        "vm = VM(\"x = 1\\nprint('old')\\nx = 2\")\nvm.add_breakpoint(2)\nvm.run()\ntry:\n    vm.exec('(')\nexcept syntax_error:\n    print('syntax')\nprint(vm.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "syntax\nold\n");
}

#[test]
fn compile_failure_preserves_waiting_scene_and_input_resume() {
    let stdout = execute(
        "vm = VM(\"x = 5\\nvalue = input()\\nx = 6\")\nvm.run()\ntry:\n    vm.exec('(')\nexcept syntax_error:\n    print('syntax')\nvm.feed_input('ok')\nvm.run()\nprint(vm.exec('print(x)'), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "syntax\n6\n");
}

#[test]
fn exec_recovers_target_resource_exhaustion() {
    let stdout = execute_with_limits(
        "vm = VM(\"x = 5\\ndef f():\\n    return 1\\nf()\")\ntry:\n    vm.run()\nexcept resource_exhausted:\n    print('exhausted')\nprint(vm.exec('print(x)'), end='')\n",
        ResourceLimits {
            max_work: None,
            max_frames: 1,
            ..ResourceLimits::default()
        },
    )
    .unwrap()
    .0;
    assert_eq!(stdout, "exhausted\n5\n");
}

#[test]
fn exec_rejects_terminated_disposed_and_detached_vms_without_leaks() {
    let stdout = execute(
        "vm = VM('')\nvm.terminate()\ntry:\n    vm.exec('print(1)')\nexcept runtime_error:\n    print('terminated')\nvm.dispose()\ntry:\n    vm.exec('print(2)')\nexcept runtime_error:\n    print('disposed')\nfs = VFS()\nfs.write_file('/alive', 'yes')\nother = VM('', fs=fs)\nother.run()\nreturned = other.take_fs()\ntry:\n    other.exec('print(3)')\nexcept runtime_error:\n    print('detached')\nprint(returned.read_file('/alive'))\n",
    )
    .unwrap();
    assert_eq!(stdout, "terminated\ndisposed\ndetached\nyes\n");
}

#[test]
fn old_and_new_functions_can_call_each_other_and_keep_contracts() {
    let stdout = execute(
        "vm = VM(\"def helper():\\n    return 1\\ndef old():\\n    return helper()\\ndef identity(value: int) -> int:\\n    return value\\ndef bad() -> int:\\n    return 'wrong'\")\nvm.run()\nvm.exec(\"def helper():\\n    return 2\")\nprint(vm.exec('print(old(), identity(3))'), end='')\nfor source in [\"identity('bad')\", 'bad()']:\n    try:\n        vm.exec(source)\n    except contract_error:\n        print('contract')\n",
    )
    .unwrap();
    assert_eq!(stdout, "2 3\ncontract\ncontract\n");
}

#[test]
fn long_code_history_survives_collection_at_every_slice() {
    let mut source =
        "vm = VM(\"def fact(n):\\n    if n == 0:\\n        return 1\\n    return n * fact(n - 1)\")\nvm.run()\n".to_owned();
    for value in 0..20 {
        source.push_str(&format!("vm.exec('value = {value}')\n"));
    }
    source.push_str("print(vm.exec('print(fact(5))'), end='')\n");
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let progress = vm.step(&program, &mut meter).unwrap();
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if progress == Progress::Done(()) {
            break;
        }
    }
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), "120\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposal_during_complex_exec_releases_prepared_and_committed_histories() {
    let source = "vm = VM(\"x = 5\\ndef wait():\\n    global x\\n    x = 6\\n    input()\\nwait()\")\nvm.run()\nvm.exec(\"def old():\\n    return x\")\nvm.exec('print(old())')\n";
    for steps in [10, 40, 80, 120, 180, 260] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        for _ in 0..steps {
            if vm.is_done() {
                break;
            }
            vm.step(&program, &mut meter).unwrap();
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps {steps}");
    }
}

#[test]
fn exec_precommit_heap_failures_preserve_waiting_scene() {
    let source = "vm = VM(\"x = 5\\nvalue = input()\")\nvm.run()\nmarker = True\nvm.exec('replacement = 1')\n";
    let mut baseline_kernel = Kernel::default();
    let baseline_root = baseline_kernel.root();
    let baseline_program = baseline_kernel
        .compile_root(baseline_root, source, CompileLimits::default())
        .unwrap();
    let route = baseline_kernel.route(&[baseline_root]).unwrap();
    let mut baseline_meter = baseline_kernel.meter(route);
    let mut baseline_vm = RegisterVm::new(&baseline_program, &mut baseline_meter).unwrap();
    while baseline_vm.register(&baseline_program, "marker").is_none() {
        baseline_vm
            .step(&baseline_program, &mut baseline_meter)
            .unwrap();
    }
    let baseline = baseline_meter.live_heap_bytes(baseline_root).unwrap();
    baseline_vm.dispose(&mut baseline_meter).unwrap();
    baseline_program.dispose(&mut baseline_meter).unwrap();

    let mut saw_failure = false;
    for additional in [0, 64, 256, 1024, 4096, 16384] {
        let mut kernel = Kernel::new(ResourceLimits {
            max_work: None,
            max_live_heap_bytes: baseline + additional,
            ..ResourceLimits::default()
        });
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        let mut reached_exec = true;
        while vm.register(&program, "marker").is_none() {
            if vm.step(&program, &mut meter).is_err() {
                reached_exec = false;
                break;
            }
        }
        if !reached_exec {
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
            continue;
        }
        let result = vm.run(&program, &mut meter);
        let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
        if let Err(error) = result {
            assert_eq!(error.kind, ErrorKind::ResourceExhausted);
            assert_eq!(meter.vm(target).unwrap().state(), VmState::WaitingInput);
            assert!(meter.vm_register(target, "replacement").unwrap().is_none());
            saw_failure = true;
        } else {
            assert_eq!(meter.vm(target).unwrap().state(), VmState::Done);
            assert!(meter.vm_register(target, "replacement").unwrap().is_some());
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(
            meter.live_heap_bytes(root).unwrap(),
            0,
            "additional {additional}"
        );
    }
    assert!(saw_failure);
}
