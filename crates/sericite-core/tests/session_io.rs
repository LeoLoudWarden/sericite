use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind};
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
fn stdout_returns_current_output_without_driving_the_target() {
    let stdout = execute(
        "vm = VM(\"print('child')\")\nprint(vm.stdout() == '')\nprint(vm.run(), end='')\nprint(vm.stdout(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nchild\nchild\n");
}

#[test]
fn stdout_preserves_waiting_output_and_rejects_disposed_handles() {
    let stdout = execute(
        "vm = VM(\"print('before')\\ninput()\")\nprint(vm.run(), end='')\nprint(vm.stdout(), end='')\nvm.dispose()\ntry:\n    vm.stdout()\nexcept runtime_error:\n    print('disposed')\n",
    )
    .unwrap();
    assert_eq!(stdout, "before\nbefore\ndisposed\n");
}

#[test]
fn unbuffered_output_returns_empty_but_keeps_output_accounting_and_exec_configuration() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM(\"print('child')\", buffer_output=False)\nprint(vm.run() == '')\nprint(vm.stdout() == '')\nprint(vm.exec(\"print('next')\") == '')\nprint(vm.stdout() == '')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    assert_eq!(meter.account_output_octets(child).unwrap(), 11);
    assert_eq!(meter.account_output_octets(root).unwrap(), 31);
    assert!(!meter.vm(target).unwrap().buffer_output());
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "True\nTrue\nTrue\nTrue\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn entry_file_respects_buffer_output_and_option_requires_bool() {
    let stdout = execute(
        "fs = VFS()\nfs.write_file('/main', \"print('entry')\")\nvm = VM(entry_file='/main', fs=fs, buffer_output=False)\nprint(vm.run() == '')\nprint(vm.stdout() == '')\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nTrue\n");
    let error = execute("vm = VM('', buffer_output=1)\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
}

#[test]
fn stdout_copy_charges_only_caller_and_terminated_run_returns_retained_output() {
    let text = "绢🙂".repeat(40);
    let source = format!(
        "vm = VM(\"print('{text}')\")\nvm.run()\nmarker = True\nfirst = vm.stdout()\nsecond = vm.stdout()\nprint(first == second)\nvm.terminate()\nprint(vm.run() == first)\n"
    );
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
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
    let parent_work = meter.account_work(root).unwrap();
    vm.step(&program, &mut meter).unwrap();
    assert_eq!(meter.account_work(child).unwrap(), child_work);
    assert!(meter.account_work(root).unwrap() > parent_work);
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "True\nTrue\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn run_accepts_list_and_tuple_input_batches() {
    let stdout = execute(
        "vm = VM(\"a = input()\\nb = input()\\nprint(a + b)\")\nprint(vm.run(['2', '3']))\nother = VM(\"a = input()\\nb = input()\\nprint(a + b)\")\nprint(other.run(('x', 'y')))\n",
    )
    .unwrap();
    assert_eq!(stdout, "23\n\nxy\n\n");
}

#[test]
fn run_empty_batch_uses_existing_queue_and_batch_resumes_waiting_target() {
    let stdout = execute(
        "vm = VM(\"a = input()\\nb = input()\\nprint(a + b)\")\nprint(vm.run())\nprint(vm.run(['x', 'y']))\nother = VM('print(input())')\nother.feed_input('queued')\nprint(other.run([]))\n",
    )
    .unwrap();
    assert_eq!(stdout, "\nxy\n\nqueued\n\n");
}

#[test]
fn invalid_input_types_are_catchable_and_batches_are_rejected_atomically() {
    let stdout = execute(
        "vm = VM('value = input()\\nprint(value)')\nfor inputs in ['not-a-list', ['ok', 1], ('also', None)]:\n    try:\n        vm.run(inputs)\n    except type_error as error:\n        print(error.kind, error.message)\ntry:\n    vm.feed_input(3)\nexcept type_error as error:\n    print(error.kind, error.message)\nvm.feed_input('after')\nprint(vm.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "type_error VM.run inputs must be a list of strings\ntype_error VM.run inputs must be a list of strings\ntype_error VM.run inputs must be a list of strings\ntype_error VM input must be a string\nafter\n"
    );
    let error = execute("vm = VM('')\nvm.run(1)\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
    let error = execute("vm = VM('')\nvm.dispose()\nvm.run([])\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::RuntimeError);
    let error = execute("vm = VM('')\nvm.dispose()\nvm.run([1])\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
}

#[test]
fn input_batch_has_an_exact_joint_work_boundary() {
    let source =
        "vm = VM(\"a = input()\\nb = input()\\nprint(a + b)\")\noutput = vm.run(['绢🙂', 'xy'])\n";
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
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    let (_, actual) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..unlimited
        },
    )
    .unwrap();
    assert_eq!(actual, required);
}

#[test]
fn input_batch_preparation_survives_collection_at_every_slice() {
    let source = "vm = VM(\"a = input()\\nb = input()\\nprint(a + b)\")\noutput = vm.run(['绢🙂绢🙂', 'abcdef'])\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let progress = vm.step(&program, &mut meter).unwrap();
        drop(meter);
        let mut roots = sericite_core::engine::EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if progress == sericite_core::job::Progress::Done(()) {
            break;
        }
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn terminated_run_with_inputs_returns_retained_stdout() {
    let stdout = execute(
        "vm = VM(\"print('done')\")\nvm.run()\nvm.terminate()\nprint(vm.run(['ignored']), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "done\n");
}

#[test]
fn stdout_copy_survives_collection_at_every_slice() {
    let text = "绢🙂".repeat(40);
    let source = format!(
        "vm = VM(\"print('{text}')\")\nvm.run()\nresult = vm.stdout()\nprint(len(result))\n"
    );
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
        let mut roots = sericite_core::engine::EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if progress == sericite_core::job::Progress::Done(()) {
            break;
        }
    }
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), "81\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
