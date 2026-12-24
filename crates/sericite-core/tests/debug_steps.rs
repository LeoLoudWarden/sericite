use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::job::Progress;
use sericite_core::snapshot::SnapshotState;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn dispose(kernel: &mut Kernel, vm: RegisterVm, program: sericite_core::compiler::CompiledProgram) {
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn instruction_step_retires_exactly_one_long_instruction() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "result = 4294967295 + 1\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    for expected in 1..=program.code.instructions.len() as u64 {
        assert_eq!(
            vm.step_instruction_debug_with_context(&program, None, &mut meter)
                .unwrap(),
            Progress::Done(())
        );
        assert_eq!(vm.instructions_retired(), expected);
    }
    let snapshot = vm.snapshot(&program, &mut meter).unwrap();
    assert_eq!(snapshot.state, SnapshotState::Done);
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn statement_step_returns_safe_locals_and_stdout_at_each_boundary() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "x = 10\nx += 5\nprint(x)\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let first = vm.snapshot(&program, &mut meter).unwrap();
    let Value::BigInt(handle) = first.locals[0].1 else {
        panic!("expected integer")
    };
    assert_eq!(meter.bigint(handle).unwrap().to_hex(), "a");
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let second = vm.snapshot(&program, &mut meter).unwrap();
    let Value::BigInt(handle) = second.locals[0].1 else {
        panic!("expected integer")
    };
    assert_eq!(meter.bigint(handle).unwrap().to_hex(), "f");
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let third = vm.snapshot(&program, &mut meter).unwrap();
    assert_eq!(third.state, SnapshotState::Done);
    assert_eq!(third.stdout, "15\n");
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn statement_step_crosses_function_inner_statements() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "def value():\n    x = 1\n    return x\nresult = value()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    assert_eq!(vm.instructions_retired(), 2);
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let snapshot = vm.snapshot(&program, &mut meter).unwrap();
    assert!(snapshot.locals.iter().any(|(name, _)| name == "result"));
    assert_eq!(snapshot.state, SnapshotState::Done);
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn via_factory_has_one_public_statement_and_no_synthetic_debug_entries() {
    let source = "schema Box via make_box:\n    value: int = 1\nprint(make_box().value)\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let starts: Vec<u32> = program
        .code
        .instructions
        .iter()
        .enumerate()
        .filter(|(pc, _)| program.code.is_statement_start(*pc))
        .filter_map(|(pc, _)| program.code.statement_line(pc))
        .collect();
    assert_eq!(starts, [1, 3]);
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let snapshot = vm.snapshot(&program, &mut meter).unwrap();
    assert_eq!(snapshot.last_line, Some(1));
    assert_eq!(snapshot.next_line, Some(3));
    let names: Vec<&str> = snapshot
        .locals
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(names, ["Box", "make_box"]);
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let snapshot = vm.snapshot(&program, &mut meter).unwrap();
    assert_eq!(snapshot.state, SnapshotState::Done);
    assert_eq!(snapshot.stdout, "1\n");
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn debug_settle_preserves_target_execution_for_subsequent_snapshots() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "child = VM('result = 4294967295 + 1')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let target = vm
        .register(&program, "child")
        .and_then(Value::as_vm)
        .unwrap();
    for method in [
        sericite_core::isa::NativeMethod::VmSnapshot,
        sericite_core::isa::NativeMethod::VmStepInstruction,
        sericite_core::isa::NativeMethod::VmSnapshot,
        sericite_core::isa::NativeMethod::VmStepInstruction,
        sericite_core::isa::NativeMethod::VmSnapshot,
        sericite_core::isa::NativeMethod::VmStepInstruction,
        sericite_core::isa::NativeMethod::VmSnapshot,
        sericite_core::isa::NativeMethod::VmStepInstruction,
        sericite_core::isa::NativeMethod::VmSnapshot,
        sericite_core::isa::NativeMethod::VmStepInstruction,
        sericite_core::isa::NativeMethod::VmSnapshot,
    ] {
        let mut job = sericite_core::native::NativeCallJob::method(
            method,
            Value::Vm(target),
            &[],
            &[],
            true,
            &mut meter,
        )
        .unwrap();
        let mut input = sericite_core::input::VirtualInput::default();
        let workspace = meter.allocate_workspace(root).unwrap();
        while let Progress::Continue = job
            .step_with(&program, &mut input, workspace, &mut meter)
            .unwrap()
        {}
        assert!(meter.vm(target).unwrap().has_execution(), "{method:?}");
    }
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn nested_fixture_has_five_instructions() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "result = 4294967295 + 1\n", CompileLimits::default())
        .unwrap();
    assert_eq!(program.code.instructions.len(), 5);
    let vm = RegisterVm::new(&program, &mut kernel.meter(kernel.route(&[root]).unwrap())).unwrap();
    dispose(&mut kernel, vm, program);
}

#[test]
fn repeated_nested_steps_can_be_followed_by_snapshot() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM('result = 4294967295 + 1')\nfor i in range(5):\n    child.step_instruction()\nprint(child.snapshot()['state'])\n",
        sericite_core::accounting::ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"done\n");
    session.dispose().unwrap();
}

#[test]
fn one_nested_instruction_step_can_be_followed_by_snapshot() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM('result = 4294967295 + 1')\nchild.step_instruction()\nprint(child.snapshot()['state'])\n",
        sericite_core::accounting::ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"ready\n");
    session.dispose().unwrap();
}

#[test]
fn nested_instruction_step_does_not_skip_continuations() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM('result = 4294967295 + 1')\nsteps = 0\nwhile child.snapshot()['state'] != 'done':\n    steps += 1\n    child.step_instruction()\nprint(steps, child.snapshot()['locals']['result'])\n",
        sericite_core::accounting::ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"5 4294967296\n");
    session.dispose().unwrap();
}

#[test]
fn script_step_and_step_instruction_return_snapshots() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM('x = 10\\nx += 5\\nprint(x)')\nprint(child.step()['locals']['x'])\nprint(child.step()['locals']['x'])\nprint(child.step()['state'], child.stdout())\n",
        sericite_core::accounting::ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"10\n15\ndone 15\n\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn terminal_steps_return_unchanged_snapshots() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM(\"print('before')\\nraise 'boom'\")\ntry:\n    child.run()\nexcept raise_error:\n    pass\nbefore = child.snapshot()\nprint(child.step() == before, child.step_instruction() == before)\nprint(child.stdout(), end='')\nchild.dispose()\nchild = VM('while True:\\n    pass', max_work=20)\ntry:\n    child.run()\nexcept resource_exhausted:\n    pass\nbefore = child.snapshot()\nprint(child.step() == before, child.step_instruction() == before)\nchild.dispose()\nchild = VM('while True:\\n    pass', max_work=0)\ntry:\n    child.run()\nexcept resource_exhausted:\n    pass\nbefore = child.snapshot()\nprint(before['error']['kind'])\nprint(child.step() == before, child.step_instruction() == before)\nchild.dispose()\nchild = VM(\"print('unexpected')\")\nchild.terminate()\nbefore = child.snapshot()\nprint(child.step() == before, child.step_instruction() == before)\nchild.dispose()\n",
        sericite_core::accounting::ResourceLimits {
            max_work: None,
            ..sericite_core::accounting::ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        b"True True\nbefore\nTrue True\nresource_exhausted\nTrue True\nTrue True\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn statement_step_does_not_stop_at_trailing_pass_or_stop() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "x = 1\npass\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.step_statement_debug_with_context(&program, None, &mut meter)
        .unwrap();
    let snapshot = vm.snapshot(&program, &mut meter).unwrap();
    assert_eq!(snapshot.state, SnapshotState::Done);
    assert_eq!(snapshot.last_line, Some(1));
    assert_eq!(snapshot.next_line, None);
    assert_eq!(
        vm.instructions_retired(),
        program.code.instructions.len() as u64
    );
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn synthetic_instructions_never_report_pass_lines() {
    let cases: &[(&str, &[u32], Option<u32>, bool)] = &[
        ("x = 1\npass\n", &[2], Some(1), false),
        ("def f():\n    pass\nresult = f()\n", &[2], Some(3), true),
        (
            "i = 0\nwhile i < 1:\n    i += 1\n    pass\n",
            &[4],
            Some(2),
            false,
        ),
        ("for value in [1]:\n    pass\n", &[2], Some(1), false),
        (
            "try:\n    pass\nfinally:\n    pass\nx = 1\n",
            &[2, 4],
            Some(5),
            false,
        ),
    ];
    for (source, pass_lines, expected_last_line, returns_vacuum) in cases {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        loop {
            vm.step_instruction_debug_with_context(&program, None, &mut meter)
                .unwrap();
            let snapshot = vm.snapshot(&program, &mut meter).unwrap();
            assert!(
                !pass_lines.contains(&snapshot.last_line.unwrap_or(0)),
                "{source}"
            );
            assert!(
                !pass_lines.contains(&snapshot.next_line.unwrap_or(0)),
                "{source}"
            );
            if snapshot.state == SnapshotState::Done {
                assert_eq!(snapshot.last_line, *expected_last_line, "{source}");
                break;
            }
        }
        if *returns_vacuum {
            let expected_retired =
                program.code.instructions.len() + program.functions[0].code.instructions.len();
            assert_eq!(
                vm.instructions_retired(),
                expected_retired as u64,
                "{source}"
            );
            assert!(matches!(vm.register(&program, "result"), Some(Value::None)));
        }
        drop(meter);
        dispose(&mut kernel, vm, program);
    }
}
