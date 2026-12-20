use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::heap::VmState;
use sericite_core::observation::HostEventData;
use sericite_core::session::HostSession;
use sericite_core::snapshot::SnapshotState;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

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
fn minimal_nested_vm_runs_and_returns_child_stdout() {
    let stdout =
        execute("vm = VM(\"print('child')\")\noutput = vm.run()\nprint(output)\nvm.dispose()\n")
            .unwrap();
    assert_eq!(stdout, "child\n\n");
}

#[test]
fn nested_vm_executes_loops_and_repeated_run_returns_retained_output() {
    let stdout = execute(
        "vm = VM(\"i = 0\\nwhile i < 3:\\n    print(i)\\n    i = i + 1\\n\")\nfirst = vm.run()\nsecond = vm.run()\nprint(first)\nprint(second)\n",
    )
    .unwrap();
    assert_eq!(stdout, "0\n1\n2\n\n0\n1\n2\n\n");
}

#[test]
fn nested_vm_supports_a_grandchild_execution_and_recursive_cleanup() {
    let stdout =
        execute("vm = VM(\"inner = VM('print(42)')\\nprint(inner.run())\")\nprint(vm.run())\n")
            .unwrap();
    assert_eq!(stdout, "42\n\n\n");
}

#[test]
fn child_syntax_error_is_reported_by_vm_construction() {
    let error = execute("vm = VM('value = (1')\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
}

#[test]
fn child_runtime_name_error_propagates_and_cleans_nested_resources() {
    let error =
        execute("vm = VM(\"if False:\\n    value = 1\\nprint(value)\")\noutput = vm.run()\n")
            .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NameError);
}

#[test]
fn disposed_vm_cannot_run_and_run_rejects_arguments() {
    let error = execute("vm = VM('x = 1')\nvm.dispose()\nvm.run()\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::RuntimeError);
    let error = execute("vm = VM('x = 1')\nvm.run(1, 2)\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
}

#[test]
fn nested_compilation_charges_parent_runtime_but_not_new_child_work() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "vm = VM('x = 1 + 2')\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let handle = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(handle).unwrap().child_account().unwrap();
    assert!(meter.account_work(root).unwrap() > 0);
    assert_eq!(meter.account_work(child).unwrap(), 0);
    assert!(meter.live_heap_bytes(child).unwrap() > 0);
    assert_eq!(meter.vm(handle).unwrap().state(), VmState::Ready);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(meter.live_heap_bytes(child).unwrap(), 0);
}

#[test]
fn child_execution_charges_child_and_parent_and_completes_state() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM(\"print('child')\")\noutput = vm.run()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let handle = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(handle).unwrap().child_account().unwrap();
    assert!(meter.account_work(child).unwrap() > 0);
    assert!(meter.account_work(root).unwrap() > meter.account_work(child).unwrap());
    assert_eq!(meter.account_output_octets(root).unwrap(), 6);
    assert_eq!(meter.account_output_octets(child).unwrap(), 6);
    assert_eq!(meter.vm(handle).unwrap().state(), VmState::Done);
    assert_eq!(
        meter
            .string(
                vm.register(&program, "output")
                    .and_then(Value::as_string)
                    .unwrap()
            )
            .unwrap()
            .as_bytes(),
        b"child\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn child_output_limit_is_enforced_on_the_shared_route() {
    let error = execute_with_limits(
        "vm = VM('print(1234)')\noutput = vm.run()\n",
        ResourceLimits {
            max_work: None,
            max_output_octets: Some(4),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
}

#[test]
fn nested_execution_has_an_exact_parent_work_boundary() {
    let source =
        "vm = VM(\"i = 0\\nwhile i < 2:\\n    print(i)\\n    i = i + 1\\n\")\noutput = vm.run()\n";
    let (_, required) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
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
fn nested_stdout_reader_spans_chunks_and_restores_utf8_output() {
    let text = "绢🙂".repeat(40);
    let source = format!(
        "vm = VM(\"print('{text}')\")\nfirst = vm.run()\nsecond = vm.run()\nprint(first == second)\nprint(len(first))\n"
    );
    let stdout = execute(&source).unwrap();
    assert_eq!(stdout, "True\n81\n");
}

fn unlimited_host_session(source: &str) -> HostSession {
    HostSession::new(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap()
}

#[test]
fn foreign_work_exhaustion_preserves_session_management_and_parent_resources() {
    let mut session = unlimited_host_session(
        "write_file('/parent.txt', 'parent')\nprint('parent before')\ndef spin():\n    parent_secret = 'hidden'\n    while True:\n        pass\nchild = VM(\"write_file('/child.txt', 'child')\\nprint('child output')\\nfrom __addon__ import spin\\nspin()\", addons={'spin': spin}, max_work=80)\ntry:\n    child.run()\nexcept resource_exhausted:\n    print('caught')\nfirst = child.snapshot()\nsecond = child.snapshot()\nprint(first == second)\nprint(first['state'], first['error']['kind'], first['locals'] == {}, first['work'] == 80)\nprint(first['stdout'], end='')\nprint(child.stdout(), end='')\nreturned = child.take_fs()\nprint(returned.read_file('/child.txt'))\nprint(read_file('/parent.txt'))\nchild.dispose()\nprint(read_file('/parent.txt'))\nprint('parent after')\n",
    );
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        b"parent before\ncaught\nTrue\nresource_exhausted resource_exhausted True True\nchild output\nchild output\nchild\nparent\nparent\nparent after\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn foreign_frame_exhaustion_has_a_safe_repeatable_host_snapshot() {
    let mut session = unlimited_host_session(
        "def deepen():\n    parent_secret = 'hidden'\n    return deepen()\nchild = VM(\"print('child output')\\nfrom __addon__ import deepen\\ndeepen()\", addons={'deepen': deepen}, max_frames=4)\ntry:\n    child.run()\nexcept resource_exhausted:\n    pass\n",
    );
    session.view().unwrap();
    session.resume().unwrap();
    let child = session
        .view()
        .unwrap()
        .events
        .into_iter()
        .filter_map(|event| {
            (event.parent_id.is_some() && matches!(event.data, HostEventData::Created { .. }))
                .then_some(event.handle)
        })
        .next_back()
        .unwrap();
    let first = session.snapshot_vm(child).unwrap();
    let second = session.observation_snapshot_vm(child).unwrap();
    assert_eq!(first.state, SnapshotState::ResourceExhausted);
    assert_eq!(first.stdout, "child output\n");
    assert!(first.locals.is_empty());
    assert_eq!(first.work, second.work);
    assert_eq!(first.error, second.error);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn foreign_work_exhaustion_does_not_steal_parent_input() {
    let mut session = unlimited_host_session(
        "def spin():\n    while True:\n        pass\nchild = VM(\"from __addon__ import spin\\nspin()\", addons={'spin': spin}, max_work=40)\ntry:\n    child.run()\nexcept resource_exhausted:\n    pass\nprint(input())\nchild.dispose()\n",
    );
    session.feed_input("parent input").unwrap();
    session.resume().unwrap();
    let view = session.view().unwrap();
    assert!(view.done);
    assert_eq!(view.stdout, b"parent input\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn foreign_frame_exhaustion_can_exec_a_fresh_session_scene() {
    let mut session = unlimited_host_session(
        "def deepen():\n    return deepen()\nchild = VM(\"x = 5\\nfrom __addon__ import deepen\\ndeepen()\", addons={'deepen': deepen}, max_frames=4)\ntry:\n    child.run()\nexcept resource_exhausted:\n    pass\nprint(child.exec(\"print('recovered', x)\"), end='')\nprint(child.snapshot()['state'])\nchild.dispose()\n",
    );
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"recovered 5\ndone\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn ordinary_granted_failure_keeps_the_same_vm_manageable() {
    let mut session = unlimited_host_session(
        "def fail():\n    parent_secret = 'hidden'\n    raise 'boom'\nchild = VM(\"print('child output')\\nfrom __addon__ import fail\\nfail()\", addons={'fail': fail})\ntry:\n    child.run()\nexcept raise_error:\n    pass\nfirst = child.snapshot()\nprint(first == child.snapshot())\nprint(first['state'], first['error']['kind'])\nprint(child.stdout(), end='')\nreturned = child.take_fs()\nchild.dispose()\nprint(returned.path_exists('/'))\n",
    );
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        b"True\nerror raise_error\nchild output\nTrue\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}
