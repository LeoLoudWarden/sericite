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
        "values = {'a': 1, 2: 'two', None: 3, True: 4}\nprint(values['a'])\nprint(values[2])\nprint(values[None])\nprint(values[True])\nprint(len(values))\nvalues['a'] = 9\nprint(values['a'])\nprint(len(values))\nprint(not {})\nprint(not values)\nprint(values == values)\nprint(len(dict()))\nnested = {'items': list('ab'), 'inner': {'x': 7}}\nprint(nested['items'])\nprint(nested['inner']['x'])\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "1\ntwo\n3\n4\n4\n9\n4\nTrue\nFalse\nTrue\n0\n['a', 'b']\n7\n"
    );
}

#[test]
fn duplicate_and_boolean_integer_keys_follow_structural_equality() {
    let stdout = execute(
        "values = {'a': 1, 'a': 2, 1: 'integer', True: 'bool'}\nprint(values['a'])\nprint(len(values))\nvalues[9007199254740992] = 'wide'\nprint(values[9007199254740992])\nprint(len(values))\nvalues[False] = 'false'\nprint(values[False])\n",
    )
    .unwrap();
    assert_eq!(stdout, "2\n3\nwide\n4\nfalse\n");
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
fn tuple_keys_are_structural_across_independent_construction() {
    let stdout = execute(
        "values = {(): 'empty', (1, 'x'): 'scalar', (None, (True, 2)): 'nested'}\nprint(values[()])\nprint(values[tuple([1, 'x'])])\nprint(values[(None, (True, 2))])\nconverted = tuple(['a', (2, 3)])\nvalues[converted] = 'converted'\nprint(values[tuple(('a', (2, 3)))])\nvalues[('a', (2, 3))] = 'updated'\nprint(len(values))\nprint(values.pop(tuple(['a', (2, 3)])))\nprint((None, (True, 2)) in values)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "empty\nscalar\nnested\nconverted\n4\nupdated\nTrue\n"
    );
}

#[test]
fn every_tuple_production_family_computes_key_eligibility() {
    let stdout = execute(
        "values = {}\nvalues[tuple([1, 2])] = 'list'\nvalues[tuple((3, 4))] = 'tuple'\nvalues[tuple({(5, 6): 0})] = 'dict'\nvalues[tuple('ab')] = 'string'\nvalues[(1,) + ('x',)] = 'concat'\nvalues[(True,) * 2] = 'repeat'\nvalues[(9, (2, 3), 8)[1:2]] = 'slice'\ndef pack(*args):\n    return args\nvalues[pack(4, 5)] = 'varargs'\nitem = {(8, 9): 'item'}.items()[0]\nvalues[item] = 'items'\nvalues['a,b'.partition(',')] = 'partition'\nprint(len(values))\nprint(values[(1, 2)], values[(3, 4)], values[((5, 6),)])\nprint(values[('a', 'b')], values[(1, 'x')], values[(True, True)])\nprint(values[((2, 3),)], values[(4, 5)], values[((8, 9), 'item')])\nprint(values[('a', ',', 'b')])\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "10\nlist tuple dict\nstring concat repeat\nslice varargs items\npartition\n"
    );
    for source in [
        "values = {}\nvalues[tuple([1.0])] = 1\n",
        "values = {}\nvalues[(1.0,)[0:1]] = 1\n",
        "values = {}\nvalues[(1.0,) * 1] = 1\n",
        "def pack(*args):\n    return args\nvalues = {}\nvalues[pack(1.0)] = 1\n",
        "values = {}\nvalues[(1, [])] = 1\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
}

#[test]
fn tuple_hash_collisions_and_deep_nesting_use_structural_comparison() {
    let stdout = execute(
        "values = {(0,): 'zero', (2305843009213693951,): 'modulus'}\nprint(len(values))\nprint(values[(0,)])\nprint(values[(2305843009213693951,)])\nprint(values.pop((0,)))\nprint(values[(2305843009213693951,)])\na = 0\nb = 0\ni = 0\nwhile i < 70:\n    a = (a,)\n    b = (b,)\n    i = i + 1\ndeep = {a: 'deep'}\nprint(deep[b])\n",
    )
    .unwrap();
    assert_eq!(stdout, "2\nzero\nmodulus\nzero\nmodulus\ndeep\n");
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
            "initial = {'x': 'abcdefghijklmno'}\nvalues = dict()\ni = 0\nwhile i < 6:\n    values['abcdefghijklmno' + 'p'] = i\n    i = i + 1\nleft = 0\nright = 0\ni = 0\nwhile i < 70:\n    left = (left,)\n    right = (right,)\n    i = i + 1\nvalues[left] = 'deep'\nvalues[(0,)] = 'zero'\nvalues[(2305843009213693951,)] = 'modulus'\nprint(values[right])\nprint(values[(2305843009213693951,)])\n",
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
        "left = 0\nright = 0\ni = 0\nwhile i < 70:\n    left = (left,)\n    right = (right,)\n    i = i + 1\nvalues = {left: 'deep', (0,): 'zero', (2305843009213693951,): 'modulus'}\nprint(values[right], values[(2305843009213693951,)])\n",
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
        ("values = {}\nvalues[1.0] = 2\n", ErrorKind::TypeError),
        ("values = {}\nvalues[(1.0,)] = 2\n", ErrorKind::TypeError),
        (
            "values = {}\nvalues[((1,), 2.0)] = 2\n",
            ErrorKind::TypeError,
        ),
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
fn tuple_keys_remain_structural_across_vm_grants() {
    let stdout = execute(
        "shared = (1, 'x')\ndef get_shared():\n    return shared\nchild = VM(\"from __addon__ import get_shared\\nvalues = {get_shared(): 'ok'}\\nprint(values[(1, 'x')])\", addons={'get_shared': get_shared})\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "ok\n");
}

#[test]
fn every_float_dict_key_is_explicitly_rejected() {
    for source in [
        "values = {}\nvalues[1.5] = 1\n",
        "values = {}\nvalues[-0.0] = 1\n",
        "values = {}\nvalues[float('inf')] = 1\n",
        "values = {}\nvalues[float('nan')] = 1\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError);
        assert_eq!(error.message, "dict key is not hashable");
    }
}

#[test]
fn dict_views_preserve_order_and_return_independent_shallow_snapshots() {
    let stdout = execute(
        "data = {'b': [1], 'a': 2}\nkeys = data.keys\nvalues = data.values\nitems = data.items\nsaved_keys = keys()\nsaved_values = values()\nsaved_items = items()\ndata['c'] = 3\ndata['b'][0] = 9\nsaved_keys.append('local')\nprint(saved_keys)\nprint(saved_values)\nprint(saved_items)\nprint(keys())\nprint(values())\nprint(items())\nprint(data)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "['b', 'a', 'local']\n[[9], 2]\n[('b', [9]), ('a', 2)]\n['b', 'a', 'c']\n[[9], 2, 3]\n[('b', [9]), ('a', 2), ('c', 3)]\n{'b': [9], 'a': 2, 'c': 3}\n"
    );
}

#[test]
fn dict_get_and_pop_support_defaults_and_saved_bound_methods() {
    let stdout = execute(
        "data = {'a': 1, 'b': None, 'c': 3}\nget = data.get\npop = data.pop\nprint(get('a'), get('b'), get('x'), get('x', 9))\nprint(pop('b'), pop('x', 8), data)\nprint(pop('a'), data)\nprint(pop('c'), data)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "1 None None 9\nNone 8 {'a': 1, 'c': 3}\n1 {'c': 3}\n3 {}\n"
    );
}

#[test]
fn dict_get_preserves_missing_as_vacuum_until_call_consumption() {
    let stdout = execute(
        "data = {'none': None, 'value': 7}\nprint(data.get('missing'))\nprint(data.get('missing') else 42)\nprint(data.get('none') else 42)\nprint(data.get('value') else 42)\nprint(data.get('missing', None) else 42)\nprint(data.get('missing', 9) else 42)\nvalue = 'keep'\nvalue = data.get('missing') else:\n    print('missing')\nprint(value)\nget = data.get\nprint(get('missing') else 43)\nprint(data.pop('other', None) else 44)\nvalues = []\nprint(values.append(1) else 45)\ndef leak():\n    return get\nchild = VM(\"from __addon__ import leak\\nchild_get = leak()\\nprint(child_get('missing') else 46)\", addons={'leak': leak})\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "None\n42\nNone\n7\nNone\n9\nmissing\nkeep\n43\nNone\nNone\n46\n"
    );
}

#[test]
fn dict_pop_preserves_collision_chains_and_boolean_integer_keys() {
    let stdout = execute(
        "values = {0: 'zero', 4: 'four', 8: 'eight', 12: 'twelve'}\nprint(values.pop(0))\nprint(values[4], values[8], values[12])\nprint(values.pop(4))\nprint(values[8], values[12])\nvalues[0] = 'new'\nprint(values)\nother = {1: 'integer', True: 'bool'}\nprint(other.pop(1))\nprint(other)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "zero\nfour eight twelve\nfour\neight twelve\n{8: 'eight', 12: 'twelve', 0: 'new'}\ninteger\n{True: 'bool'}\n"
    );
}

#[test]
fn dict_methods_enforce_closed_interfaces_arity_and_key_types() {
    for source in [
        "data = {}\ndata.keys(1)\n",
        "data = {}\ndata.values(1)\n",
        "data = {}\ndata.items(1)\n",
        "data = {}\ndata.get()\n",
        "data = {}\ndata.get(1, 2, 3)\n",
        "data = {}\ndata.pop()\n",
        "data = {}\ndata.pop(1, 2, 3)\n",
    ] {
        assert_eq!(
            execute(source).unwrap_err().kind,
            ErrorKind::ArityError,
            "{source:?}"
        );
    }
    for source in [
        "data = {}\ndata.get([])\n",
        "data = {}\ndata.pop((1.0,))\n",
        "data = {}\ndata.get({})\n",
        "data = {}\ndata.pop(float('nan'))\n",
        "data = {}\ndata.get(key=1)\n",
        "data = {}\ndata.pop(key=1)\n",
    ] {
        assert_eq!(
            execute(source).unwrap_err().kind,
            ErrorKind::TypeError,
            "{source:?}"
        );
    }
    assert_eq!(
        execute("data = {}\ndata.pop('missing')\n")
            .unwrap_err()
            .kind,
        ErrorKind::KeyError
    );
    for source in ["data = {}\ndata.clear()\n", "data = {}\ndata.count(1)\n"] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::AttributeError);
    }
}

#[test]
fn dict_methods_work_in_nested_vms_and_bound_methods_can_escape() {
    let stdout = execute(
        "data = {'a': 1}\npop = data.pop\ndef leak():\n    return pop\nchild = VM(\"from __addon__ import leak\\npop = leak()\\nprint(pop('a'))\", addons={'leak': leak})\nprint(child.run(), end='')\nprint(data)\nother = VM(\"data = {'a': 1, 'b': 2}\\nprint(data.keys())\\nprint(data.items())\\nprint(data.get('x', 3))\")\nprint(other.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n{}\n['a', 'b']\n[('a', 1), ('b', 2)]\n3\n");
}

#[test]
fn dict_views_obey_sequence_limits_for_lists_and_item_tuples() {
    for method in ["keys", "values"] {
        let error = execute_with_limits(
            &format!("data = {{1: 2, 3: 4}}\ndata.{method}()\n"),
            ResourceLimits {
                max_sequence_length: 1,
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
    }
    let source = "data = {1: 2}\nprint(data.items())\n";
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 1,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
    let (stdout, _) = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 2,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "[(1, 2)]\n");
}

#[test]
fn dict_pop_frees_a_mapping_slot_for_a_new_key() {
    let stdout = execute_with_limits(
        "data = {1: 1, 2: 2}\ndata.pop(1)\ndata[3] = 3\nprint(data)\n",
        ResourceLimits {
            max_mapping_entries: 2,
            ..limits()
        },
    )
    .unwrap()
    .0;
    assert_eq!(stdout, "{2: 2, 3: 3}\n");
}

#[test]
fn every_dict_method_has_an_exact_runtime_work_boundary() {
    for source in [
        "data = {'a': 1, 'b': 2, 'c': 3}\nprint(data.keys())\n",
        "data = {'a': 1, 'b': 2, 'c': 3}\nprint(data.values())\n",
        "data = {'a': 1, 'b': 2, 'c': 3}\nprint(data.items())\n",
        "data = {'a': 1}\nprint(data.get('a'), data.get('x', 2))\n",
        "data = {0: 'zero', 4: 'four', 8: 'eight'}\nprint(data.pop(0), data)\n",
        "data = {'a': 1}\nprint(data.pop('x', 2), data)\n",
    ] {
        let first = execute_with_limits(source, limits()).unwrap();
        let second = execute_with_limits(source, limits()).unwrap();
        assert_eq!(first, second, "{source:?}");
        let required = first.1;
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required - 1),
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::Work), "{source:?}");
        let (_, accepted) = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required),
                ..limits()
            },
        )
        .unwrap();
        assert_eq!(accepted, required, "{source:?}");
    }
}

#[test]
fn denied_dict_pop_is_atomic_before_and_after_commit() {
    let source = "values = {0: 'zero', 4: 'four', 8: 'eight', 12: 'twelve'}\nprint('before')\nvalues.pop(0)\n";
    let (_, required) = execute_with_limits(source, limits()).unwrap();
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: Some(required - 1),
        ..limits()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(vm.stdout().bytes(), b"before\n");
    let values = vm
        .register(&program, "values")
        .and_then(|value| value.as_dict())
        .unwrap();
    let entries = meter.dict(values).unwrap().entries();
    let expected: &[u32] = match entries.len() {
        4 => &[0, 4, 8, 12],
        3 => &[4, 8, 12],
        _ => panic!("partial dict removal"),
    };
    for (entry, expected) in entries.iter().zip(expected) {
        assert_eq!(
            meter
                .bigint(entry.key().as_bigint().unwrap())
                .unwrap()
                .to_hex(),
            format!("{expected:x}")
        );
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn dict_method_pending_values_survive_collection_between_every_slice() {
    let source = "left = 0\nright = 0\ni = 0\nwhile i < 70:\n    left = (left,)\n    right = (right,)\n    i = i + 1\nnested = {left: [0], (0,): [1], (2305843009213693951,): [2]}\ndata = {'a': [1], 'b': [2], 'c': [3]}\nprint(nested[right])\nprint(nested[(2305843009213693951,)])\nprint(data.keys())\nprint(data.values())\nprint(data.items())\nprint(data.pop('a'))\nprint(data.get('x', [9]))\nprint(data)\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let pending = vm.has_pending();
        let before = meter.account_work(root).unwrap();
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        let charged = meter.account_work(root).unwrap() - before;
        if pending {
            assert!(charged <= 3, "pending slice charged {charged} work");
        }
        drop(meter);
        kernel.run_collection(&roots(&program, &vm)).unwrap();
        assert_eq!(kernel.engine_scratch_used(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "[0]\n[2]\n['a', 'b', 'c']\n[[1], [2], [3]]\n[('a', [1]), ('b', [2]), ('c', [3])]\n[1]\n[9]\n{'b': [2], 'c': [3]}\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_dict_method_prefix_releases_all_execution_state() {
    let source = "data = {0: ['zero'], 4: ['four'], 8: ['eight'], 12: ['twelve']}\nprint(data.keys())\nprint(data.values())\nprint(data.items())\nprint(data.get('missing', [9]))\nprint(data.pop(0))\nprint(data.pop('missing', [8]))\nprint(data)\n";
    for steps in 0..300 {
        let mut kernel = Kernel::new(limits());
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        for _ in 0..steps {
            if vm.step(&program, &mut meter).is_err() {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps {steps}");
    }
}

#[test]
fn disposing_deep_tuple_hash_prefixes_releases_jobs_and_scratch() {
    let source = "left = 0\nright = 0\ni = 0\nwhile i < 70:\n    left = (left,)\n    right = (right,)\n    i = i + 1\nvalues = {left: 'deep', (0,): 'zero', (2305843009213693951,): 'modulus'}\nprint(values[right])\nprint(values[(2305843009213693951,)])\n";
    for steps in 0..800 {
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
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps {steps}");
    }
}

#[test]
fn dict_constructor_supports_copies_pairs_keywords_and_duplicate_overwrites() {
    let stdout = execute(
        "nested = [1]\noriginal = {'a': nested}\ncopied = dict(original)\ncopied['b'] = 2\ncopied['a'].append(3)\nprint(original)\nprint(copied)\nprint(dict([('a', 1), ['b', 2]]))\nprint(dict((('x', 1), ('y', 2))))\nprint(dict(a=1, b=2))\nprint(dict([('a', 1), ('a', 2), ('b', 0)], a=3, b=4))\nprint(dict(value=1, entries=2))\nprint(dict([('a', 1), ('b', 2)], a=9, c=3))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "{'a': [1, 3]}\n{'a': [1, 3], 'b': 2}\n{'a': 1, 'b': 2}\n{'x': 1, 'y': 2}\n{'a': 1, 'b': 2}\n{'a': 3, 'b': 4}\n{'value': 1, 'entries': 2}\n{'a': 9, 'b': 2, 'c': 3}\n"
    );
}

#[test]
fn dict_constructor_errors_and_mapping_limits_preserve_cleanup() {
    for (source, kind) in [
        ("dict(None)\n", ErrorKind::TypeError),
        ("dict(1)\n", ErrorKind::TypeError),
        ("dict('ab')\n", ErrorKind::TypeError),
        ("dict([1])\n", ErrorKind::TypeError),
        ("dict(['ab'])\n", ErrorKind::TypeError),
        ("dict([('a',)])\n", ErrorKind::ValueError),
        ("dict([('a', 1, 2)])\n", ErrorKind::ValueError),
        ("dict([([], 1)])\n", ErrorKind::TypeError),
        ("dict(1, a=2)\n", ErrorKind::TypeError),
        ("dict({}, {})\n", ErrorKind::TypeError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
    let one_entry = ResourceLimits {
        max_mapping_entries: 1,
        ..limits()
    };
    assert_eq!(
        execute_with_limits(
            "print(dict([('a', 1), ('a', 2)]), dict({'a': 1}, a=2))\n",
            one_entry
        )
        .unwrap()
        .0,
        "{'a': 2} {'a': 2}\n"
    );
    let error = execute_with_limits("print(dict([('a', 1), ('b', 2)]))\n", one_entry).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::MappingEntries));
    let error = execute_with_limits(
        "print(dict(a=None, b=None))\n",
        ResourceLimits {
            max_live_heap_bytes: 0,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
}

#[test]
fn dict_constructor_has_deterministic_work_and_aborts_cleanly() {
    for source in [
        "result = dict()\n",
        "result = dict([('a', 1), ('b', 2)])\n",
        "result = dict({'a': 1}, b=2, a=3)\n",
    ] {
        let first = execute_with_limits(source, limits()).unwrap();
        let second = execute_with_limits(source, limits()).unwrap();
        assert_eq!(first, second, "{source:?}");
        let required = first.1;
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required - 1),
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::Work), "{source:?}");
        let accepted = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required),
                ..limits()
            },
        )
        .unwrap();
        assert_eq!(accepted.1, required, "{source:?}");
    }
}
