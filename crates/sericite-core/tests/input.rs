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
    let waiting = session.view().unwrap();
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
    let waiting = session.view().unwrap();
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
