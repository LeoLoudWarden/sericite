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
