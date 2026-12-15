use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::heap::VmState;
use sericite_core::session::HostSession;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn session(source: &str, max_work: Option<u64>) -> HostSession {
    HostSession::new(
        source,
        ResourceLimits {
            max_work,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap()
}

#[test]
fn waiting_resume_preserves_the_native_call_and_its_entry_charge() {
    let mut session = session("value = input()\nprint(value)\n", None);
    session.resume().unwrap();
    let waiting = {
        let mut waiting = session.view().unwrap();
        waiting.events.clear();
        waiting
    };
    assert!(waiting.waiting_input);
    assert!(!waiting.done);
    assert_eq!(waiting.retired, 0);
    session.resume().unwrap();
    assert_eq!(session.view().unwrap(), waiting);
    session.feed_input("hello\n").unwrap();
    let fed = session.view().unwrap();
    assert!(!fed.waiting_input);
    assert!(!fed.done);
    assert_eq!(fed.work, waiting.work);
    session.resume().unwrap();
    let done = session.view().unwrap();
    assert!(done.done);
    assert!(!done.waiting_input);
    assert_eq!(done.stdout, b"hello\n");
    assert!(done.work > waiting.work);
    assert_eq!(done.compile_work, waiting.compile_work);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn input_strips_lf_and_crlf_and_preserves_empty_lines() {
    for (input, expected) in [("abc\n", 3), ("abc\r\n", 3), ("", 0), ("\r\n", 0)] {
        let mut session = session("print(len(input()))\n", None);
        session.feed_input(input).unwrap();
        session.resume().unwrap();
        assert_eq!(
            session.view().unwrap().stdout,
            format!("{expected}\n").as_bytes()
        );
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }
}

#[test]
fn input_waits_inside_a_suspended_function_frame() {
    let mut session = session(
        "def read_line():\n    return input()\nvalue = read_line()\nprint(value)\n",
        None,
    );
    session.resume().unwrap();
    let waiting = {
        let mut waiting = session.view().unwrap();
        waiting.events.clear();
        waiting
    };
    assert!(waiting.waiting_input);
    assert_eq!(waiting.frame_depth, 2);
    session.feed_input("from function").unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"from function\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn input_string_construction_has_an_exact_work_boundary() {
    let mut baseline = session("value = input()\nprint(value)\n", None);
    baseline.feed_input("abcdef").unwrap();
    baseline.resume().unwrap();
    let required = baseline.view().unwrap().work;
    baseline.dispose().unwrap();

    let mut denied = session("value = input()\nprint(value)\n", Some(required - 1));
    denied.feed_input("abcdef").unwrap();
    let error = denied.resume().unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.view().unwrap().work, required - 1);
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);

    let mut accepted = session("value = input()\nprint(value)\n", Some(required));
    accepted.feed_input("abcdef").unwrap();
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().work, required);
    accepted.dispose().unwrap();
}

#[test]
fn input_result_respects_the_text_limit_without_leaks() {
    let mut session = HostSession::new(
        "value = input()\n",
        ResourceLimits {
            max_work: None,
            max_text_codepoints: 2,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.feed_input("abc").unwrap();
    let error = session.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn waiting_child_returns_stdout_without_spinning_or_restarting_input() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('value = input()')\nfirst = vm.run()\nsecond = vm.run()\nprint(first)\nprint(second)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"\n\n");
    let child = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    assert_eq!(meter.vm(child).unwrap().state(), VmState::WaitingInput);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn collecting_and_disposing_at_input_wait_preserve_the_session_contract() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "items = [1]\nvalue = input()\nprint(items[0])\nprint(value)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert!(vm.waiting_input());
    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&program, &vm);
    kernel.run_collection(&roots).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.feed_input("ready");
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"1\nready\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

    let mut waiting = session("value = input()\n", None);
    waiting.resume().unwrap();
    assert!(waiting.view().unwrap().waiting_input);
    assert_eq!(waiting.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn script_feed_resumes_a_waiting_child_without_replaying_input() {
    let mut session = session(
        "vm = VM('value = input()\\nprint(value)')\nprint(vm.run())\nvm.feed_input('绢🙂\\r\\n')\nprint(vm.run())\n",
        None,
    );
    session.resume().unwrap();
    let view = session.view().unwrap();
    assert!(view.done);
    assert_eq!(view.stdout, "\n绢🙂\n\n".as_bytes());
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn script_feed_queues_input_before_the_first_run() {
    let mut session = session(
        "vm = VM('a = input()\\nb = input()\\nprint(a)\\nprint(b)')\nvm.feed_input('one')\nvm.feed_input('\\r\\n')\nprint(vm.run())\n",
        None,
    );
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"one\n\n\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn script_feed_routes_through_multiple_vm_layers() {
    let middle = "inner = VM('print(input())')\nprint(inner.run())\ninner.feed_input('deep')\nprint(inner.run())";
    let source = format!("vm = VM({middle:?})\nprint(vm.run())\n");
    let mut session = session(&source, None);
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"\ndeep\n\n\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn feed_input_validates_arguments_and_handle_state() {
    for (call, kind) in [
        ("vm.feed_input()", ErrorKind::TypeError),
        ("vm.feed_input(1)", ErrorKind::RuntimeError),
        ("vm.feed_input('a', 'b')", ErrorKind::TypeError),
    ] {
        let source = format!("vm = VM('')\n{call}\n");
        let mut session = session(&source, None);
        assert_eq!(session.resume().unwrap_err().kind, kind);
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }

    let mut disposed = session("vm = VM('')\nvm.dispose()\nvm.feed_input('x')\n", None);
    assert_eq!(disposed.resume().unwrap_err().kind, ErrorKind::RuntimeError);
    assert_eq!(disposed.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn feed_input_has_an_exact_joint_work_boundary() {
    fn work_and_child_work(source: &str) -> (u64, u64) {
        let mut kernel = Kernel::new(ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        });
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let child = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
        let child_account = meter.vm(child).unwrap().child_account().unwrap();
        let work = meter.account_work(root).unwrap();
        let child_work = meter.account_work(child_account).unwrap();
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
        (work, child_work)
    }

    let waiting = "vm = VM('input()')\nvm.run()\n";
    let fed = "vm = VM('input()')\nvm.run()\nvm.feed_input('abcdef')\n";
    let (waiting_work, waiting_child_work) = work_and_child_work(waiting);
    let (required, fed_child_work) = work_and_child_work(fed);
    assert_eq!(required - waiting_work, 19);
    assert_eq!(fed_child_work - waiting_child_work, 7);

    let mut denied = session(fed, Some(required - 1));
    let error = denied.resume().unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);

    let mut accepted = session(fed, Some(required));
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().work, required);
    assert_eq!(accepted.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn queued_input_is_released_by_terminate_dispose_and_collection() {
    let mut terminated = session(
        "vm = VM('input()')\nvm.run()\nvm.feed_input('unused')\nvm.terminate()\nvm.dispose()\n",
        None,
    );
    terminated.resume().unwrap();
    assert_eq!(terminated.dispose().unwrap().live_heap_bytes, 0);

    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('input()')\nvm.feed_input('unused')\nvm = None\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    let mut roots = EngineRoots::default();
    roots.add_session(&program, &vm);
    kernel.run_collection(&roots).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn retained_queue_capacity_does_not_mask_a_second_input_wait() {
    let mut session = session(
        "vm = VM('a = input()\\nprint(a)\\nb = input()\\nprint(b)')\nvm.feed_input('one')\nprint(vm.run())\nprint(vm.run())\nvm.feed_input('two')\nprint(vm.run())\n",
        None,
    );
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        b"one\n\none\n\none\ntwo\n\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}
