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

fn roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

#[test]
fn scalar_keys_updates_len_truthiness_and_identity_work() {
    let stdout = execute(
        "values = {'a': 1, 2: 'two', None: 3, True: 4, 1.5: 'float'}\nprint(values['a'])\nprint(values[2])\nprint(values[None])\nprint(values[True])\nprint(values[1.5])\nprint(len(values))\nvalues['a'] = 9\nprint(values['a'])\nprint(len(values))\nprint(not {})\nprint(not values)\nprint(values == values)\nprint(len(dict()))\nnested = {'items': list('ab'), 'inner': {'x': 7}}\nprint(nested['items'])\nprint(nested['inner']['x'])\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "1\ntwo\n3\n4\nfloat\n5\n9\n5\nTrue\nFalse\nTrue\n0\n['a', 'b']\n7\n"
    );
}

#[test]
fn duplicate_and_numeric_equivalent_keys_keep_one_entry() {
    let stdout = execute(
        "values = {'a': 1, 'a': 2, 1: 'integer', True: 'bool'}\nprint(values['a'])\nprint(len(values))\nvalues[1.0] = 'float'\nprint(values[1])\nprint(len(values))\nvalues[9007199254740992.0] = 'wide'\nprint(values[9007199254740992])\nprint(len(values))\nvalues[False] = 'false'\nprint(values[False])\n",
    )
    .unwrap();
    assert_eq!(stdout, "2\n3\nfloat\n3\nwide\n4\nfalse\n");
}

#[test]
fn collisions_are_probed_and_have_observable_deterministic_cost() {
    let source = "values = dict()\nvalues[0] = 'zero'\nvalues[4] = 'four'\nvalues[8] = 'eight'\nprint(values[0])\nprint(values[4])\nprint(values[8])\n";
    assert_eq!(execute(source).unwrap(), "zero\nfour\neight\n");
    let without_collision =
        "values = dict()\nvalues[0] = 'zero'\nvalues[1] = 'one'\nprint(values[1])\n";
    let with_collision =
        "values = dict()\nvalues[0] = 'zero'\nvalues[4] = 'four'\nprint(values[4])\n";
    let (_, plain) = execute_with_limits(without_collision, limits()).unwrap();
    let (_, collided) = execute_with_limits(with_collision, limits()).unwrap();
    assert!(collided > plain);
    assert_eq!(
        execute_with_limits(source, limits()).unwrap(),
        execute_with_limits(source, limits()).unwrap()
    );
}

#[test]
fn growth_preserves_all_entries_and_insertion_order() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "values = dict()\ni = 0\nwhile i < 12:\n    values[i] = i * 3\n    i = i + 1\nprint(values[0])\nprint(values[3])\nprint(values[11])\nprint(len(values))\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "0\n9\n33\n12\n"
    );
    let handle = vm.register(&program, "values").unwrap().as_dict().unwrap();
    let dict = meter.dict(handle).unwrap();
    assert!(dict.table_capacity() >= 16);
    assert!(dict.migration_capacity().is_none());
    for (index, entry) in dict.entries().iter().enumerate() {
        assert_eq!(
            meter
                .bigint(entry.key().as_bigint().unwrap())
                .unwrap()
                .to_hex(),
            format!("{index:x}")
        );
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn migration_is_incremental_and_gc_traces_keys_values_and_cycles() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "values = dict()\nkeys = ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h']\ni = 0\nwhile i < 8:\n    key = keys[i]\n    values[key] = [i]\n    i = i + 1\nvalues['cycle'] = values\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let mut saw_migration = false;
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        let handle = vm
            .register(&program, "values")
            .and_then(|value| value.as_dict());
        drop(meter);
        if let Some(handle) = handle {
            saw_migration |= kernel.dict(handle).unwrap().migration_capacity().is_some();
        }
        let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
        assert_eq!(report.reclaimed(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert!(saw_migration);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn every_dict_pending_slice_charges_at_most_one_work() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "initial = {'x': 'abcdefghijklmno'}\nvalues = dict()\ni = 0\nwhile i < 6:\n    values['abcdefghijklmno' + 'p'] = i\n    i = i + 1\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let mut slices = 0;
    loop {
        let pending = vm.has_pending();
        let before = meter.account_work(root).unwrap();
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        let charged = meter.account_work(root).unwrap() - before;
        if pending {
            assert!(
                charged <= 1,
                "pending slice {slices} ({} retired) charged {charged} work",
                vm.instructions_retired()
            );
        }
        slices += 1;
        if done {
            break;
        }
    }
    assert!(slices > 20);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn runtime_work_boundaries_and_failed_resize_cleanup_are_exact() {
    for source in [
        "values = {'a': 1, 'b': 2}\nprint(values['a'])\n",
        "values = dict()\ni = 0\nwhile i < 10:\n    values[i] = i\n    i = i + 1\nprint(values[9])\n",
        "values = dict()\nvalues['abcdefghijklmno'] = 1\nprint(values['abcdefghijklmno'])\n",
    ] {
        let (_, required) = execute_with_limits(source, limits()).unwrap();
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required - 1),
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::Work));
        let (_, accepted) = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required),
                ..limits()
            },
        )
        .unwrap();
        assert_eq!(accepted, required);
    }
}

#[test]
fn mapping_limit_missing_keys_and_unhashable_keys_have_owned_errors() {
    let error = execute_with_limits(
        "values = {}\nvalues[1] = 1\n",
        ResourceLimits {
            max_mapping_entries: 0,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::MappingEntries));
    assert_eq!(
        execute_with_limits(
            "values = {1: 1}\nvalues[1] = 2\n",
            ResourceLimits {
                max_mapping_entries: 1,
                ..limits()
            }
        )
        .unwrap()
        .0,
        ""
    );
    for (source, kind) in [
        ("print({}['missing'])\n", ErrorKind::KeyError),
        ("values = {}\nvalues[[1]] = 2\n", ErrorKind::TypeError),
        ("values = {}\nvalues[(1,)] = 2\n", ErrorKind::TypeError),
        ("values = {}\nvalues[{}] = 2\n", ErrorKind::TypeError),
        (
            "values = {}\nvalues[float('nan')] = 2\n",
            ErrorKind::TypeError,
        ),
        ("values = dict(1)\n", ErrorKind::TypeError),
    ] {
        assert_eq!(execute(source).unwrap_err().kind, kind, "{source:?}");
    }
}

#[test]
fn unreachable_dict_cycles_are_collected() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "values = {}\nvalues['self'] = values\nvalues = 0\nresult = 1\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
    assert_eq!(report.reclaimed(), 1);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn nested_dict_work_and_allocation_follow_child_and_ancestor_routes() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "child = VM(\"values = dict()\\ni = 0\\nwhile i < 8:\\n    values[i] = i * 2\\n    i = i + 1\\nprint(values[7])\\n\")\noutput = child.run()\nprint(output)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), "14\n\n");
    let handle = vm.register(&program, "child").unwrap().as_vm().unwrap();
    let child = meter.vm(handle).unwrap().child_account().unwrap();
    let parent_work = meter.account_work(root).unwrap();
    let child_work = meter.account_work(child).unwrap();
    assert!(child_work > 0);
    assert!(parent_work > child_work);
    assert!(meter.live_heap_bytes(child).unwrap() > 0);
    assert!(meter.live_heap_bytes(root).unwrap() > meter.live_heap_bytes(child).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn nan_dict_keys_are_explicitly_rejected() {
    let error = execute("values = {}\nvalues[float('nan')] = 1\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
}
