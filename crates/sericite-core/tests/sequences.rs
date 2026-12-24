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
fn sequence_literals_and_safe_rendering_cover_nesting_and_strings() {
    let stdout = execute(
        "print([])\nprint(())\nprint((1,))\nprint([1, 2])\nprint((1, 2))\nprint(['a', 'b\\n'])\nprint([[1], (2, 3), None, True, 0.5])\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "[]\n()\n(1,)\n[1, 2]\n(1, 2)\n['a', 'b\\n']\n[[1], (2, 3), None, True, 0.5]\n"
    );
}

#[test]
fn unparenthesized_tuple_expressions_cover_statement_contexts() {
    let stdout = execute(
        "pair = 1, 'x'\nsingle = 1,\nnested = 2, (3, 4),\na = 1\nb = 2\na, b = b, a\nfirst = second = 5, 6\nannotated: tuple = 7, 8\nitems = [0, 0]\nitems[0] = 9, 10\nschema Box via make_box:\n    value\nbox = make_box((0, 0))\nbox.value = 11, 12\ndef make():\n    return 13, 14\ndef make_single():\n    return 15,\nvalues = (16,)\nvalues += 17, 18\nfor item in 19, 20:\n    print(item)\npair, single\nprint(pair, single, nested)\nprint(a, b, first, second, annotated)\nprint(items, box.value, make(), make_single(), values)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "19\n20\n(1, 'x') (1,) (2, (3, 4))\n2 1 (5, 6) (5, 6) (7, 8)\n[(9, 10), 0] (11, 12) (13, 14) (15,) (16, 17, 18)\n"
    );
}

#[test]
fn concatenation_repetition_and_slicing_match_reference() {
    let stdout = execute(
        "print([1, 2] + [3])\nprint((1, 2) * 2)\nprint(2 * [3, 4])\nprint('ab' * 3)\nprint('abcd'[::-1])\nprint([0, 1, 2, 3, 4][1:5:2])\nprint([0, 1, 2, 3, 4][4:1:-2])\nprint([0, 1, 2][2:-1:-1])\nprint([0, 1, 2][2::-1])\nprint('abcdef'[1:4])\nprint('abcdef'[100:200])\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "[1, 2, 3]\n(1, 2, 1, 2)\n[3, 4, 3, 4]\nababab\ndcba\n[1, 3]\n[4, 2]\n[]\n[2, 1, 0]\nbcd\n\n"
    );
}

#[test]
fn constructors_are_shallow_and_index_write_shares_nested_objects() {
    let stdout = execute(
        "nested = [1]\noriginal = [nested, 2]\ncopied = list(original)\ncopied[0][0] = 9\ncopied[1] = 8\nprint(original)\nprint(copied)\nprint(tuple(original))\nprint(list('A绢🙂'))\nprint(tuple('ab'))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "[[9], 2]\n[[9], 8]\n([9], 2)\n['A', '绢', '🙂']\n('a', 'b')\n"
    );
    assert_eq!(
        execute("data = {'x': 1, 'y': 2}\nprint(list(data), tuple(data))\n").unwrap(),
        "['x', 'y'] ('x', 'y')\n"
    );
}

#[test]
fn indexing_len_truthiness_and_structural_equality_follow_sequence_rules() {
    let stdout = execute(
        "items = [10, 20, 30]\nprint(items[-1])\nprint(len(items))\nprint(len(()))\nprint(not [])\nprint(not [0])\nprint(not ())\ntext = 'A绢🙂'\nprint(text[1])\nprint(text[-1])\nprint(text[0:3:2])\nprint(items == items)\nprint((1,) == (1,))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "30\n3\n0\nTrue\nFalse\nTrue\n绢\n🙂\nA🙂\nTrue\nTrue\n"
    );
}

#[test]
fn sequence_errors_have_precise_owned_kinds() {
    for (source, kind) in [
        ("print([1][2])\n", ErrorKind::IndexError),
        ("print([][-1])\n", ErrorKind::IndexError),
        ("print([1][True])\n", ErrorKind::TypeError),
        ("print([1][0.0])\n", ErrorKind::TypeError),
        ("print([1][::0])\n", ErrorKind::TypeError),
        ("print([1][False:1])\n", ErrorKind::TypeError),
        ("print(1[0])\n", ErrorKind::TypeError),
        ("print(1[0:1])\n", ErrorKind::TypeError),
        ("print(int([]))\n", ErrorKind::TypeError),
        ("print(list(None))\n", ErrorKind::TypeError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
    let error = execute("items = [1]\nitems[0] = 2\n").unwrap();
    assert_eq!(error, "");
    let error = execute("items = (1,)\nitems[0] = 2\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
}

#[test]
fn sequence_length_and_huge_repetition_have_exact_limits() {
    let source = "print([0, 0, 0, 0])\n";
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 3,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
    let (stdout, _) = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 4,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "[0, 0, 0, 0]\n");
    assert_eq!(
        execute("print([] * 999999999999999999999999)\n").unwrap(),
        "[]\n"
    );
    let error = execute("print([1] * 999999999999999999999999)\n").unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
}

#[test]
fn every_sequence_operation_has_an_exact_runtime_work_boundary() {
    for source in [
        "value = [1, 2, 3]\nprint(value)\n",
        "print([1, 2] + [3, 4])\n",
        "print((1, 2, 3) * 3)\n",
        "print('abcdef'[4:0:-2])\n",
        "print('A绢🙂'[2])\n",
        "print(list('A绢🙂'))\n",
        "print(tuple({'a': 1, 'b': 2}))\n",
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
fn self_referential_list_rendering_and_cleanup_do_not_recurse_release() {
    let stdout = execute("items = [0]\nitems[0] = items\nprint(items)\n").unwrap();
    assert_eq!(stdout, "[[...]]\n");
}

#[test]
fn pending_sequence_jobs_release_partial_outputs_and_created_elements() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: Some(30),
        ..limits()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "value = list('123456789012345678901234567890')\nprint(value)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn sequence_results_and_work_are_deterministic() {
    let source =
        "items = list('A绢🙂') + [4, 5]\nitems[3] = 9\nprint(items)\nprint(items[4:0:-2])\n";
    let first = execute_with_limits(source, limits()).unwrap();
    let second = execute_with_limits(source, limits()).unwrap();
    assert_eq!(first, second);
}

#[test]
fn list_methods_mutate_aliases_and_saved_methods_retain_the_receiver() {
    let stdout = execute(
        "items = [1]\nalias = items\nappend = alias.append\nprint(append(2), items)\npop = items.pop\nprint(pop(), pop(0), items)\nitems.append(3)\nitems.append(4)\nprint(items.pop(), items)\nitems.append(5)\nprint(items.pop(0), items)\n",
    )
    .unwrap();
    assert_eq!(stdout, "None [1, 2]\n2 1 []\n4 [3]\n3 [5]\n");
}

#[test]
fn sequence_count_and_index_use_structural_equality_for_lists_and_tuples() {
    let stdout = execute(
        "items = [[1], [2], [1]]\ncount = items.count\nfind = items.index\nprint(count([1]), find([2]))\nprint((1, 2, 1).count(1), (1, 2).index(2))\nprint([1, 1.0, True].count(1))\nprint([True].count(True), [True].index(True))\nitems = []\nitems.append(True)\nprint(items, items.count(True))\nnan = float('nan')\nprint([nan].count(nan), [nan].count(float('nan')))\na = [0]\na[0] = a\nb = [0]\nb[0] = b\nitems = [a, b]\nprint(items.count(a), items.index(b))\n",
    )
    .unwrap();
    assert_eq!(stdout, "2 1\n2 1\n2\n1 0\n[True] 1\n0 0\n2 0\n");
}

#[test]
fn sequence_index_normalizes_bounds_and_reports_not_found() {
    let stdout = execute(
        "values = [0, 1, 2, 1, 3]\nprint(values.index(1))\nprint(values.index(1, 2))\nprint(values.index(1, -2))\nprint(values.index(1, 0, -1))\nprint(values.index(0, -100, 100))\nprint(values.index(3, 0, 999))\nprint(values.index(1, None, None))\nprint(values.index(1, -(10 ** 100)))\nprint(values.index(1, 3, 10 ** 100))\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n3\n3\n1\n0\n4\n1\n1\n3\n");
    for source in [
        "print([1].index(2))\n",
        "print([1].index(1, 1, 1))\n",
        "print([1].index(1, 10 ** 100))\n",
        "print(().index(1))\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::ValueError);
    }
}

#[test]
fn sequence_methods_enforce_closed_interfaces_arity_and_argument_types() {
    for source in [
        "items = []\nitems.append()\n",
        "items = []\nitems.append(1, 2)\n",
        "items = [1]\nitems.pop(0, 1)\n",
        "items = []\nitems.count()\n",
        "items = []\nitems.count(1, 2)\n",
        "items = []\nitems.index()\n",
        "items = []\nitems.index(1, None, None, None)\n",
        "items = ()\nitems.count()\n",
        "items = ()\nitems.index(1, 2, 3, 4)\n",
    ] {
        assert_eq!(
            execute(source).unwrap_err().kind,
            ErrorKind::ArityError,
            "{source:?}"
        );
    }
    for source in [
        "items = [1]\nitems.pop(True)\n",
        "items = [1]\nitems.pop(0.0)\n",
        "items = [1]\nitems.index(1, True)\n",
        "items = [1]\nitems.index(1, 0, '1')\n",
        "items = (1,)\nitems.index(1, 0.0)\n",
        "items = []\nitems.append(value=1)\n",
        "items = [1]\nitems.count(value=1)\n",
    ] {
        assert_eq!(
            execute(source).unwrap_err().kind,
            ErrorKind::TypeError,
            "{source:?}"
        );
    }
    for source in [
        "items = [1]\nitems.pop(2)\n",
        "items = [1]\nitems.pop(-2)\n",
        "items = []\nitems.pop()\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::IndexError);
    }
    for source in [
        "items = []\nitems.clear()\n",
        "items = ()\nitems.append(1)\n",
        "items = ()\nitems.pop()\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::AttributeError);
    }
}

#[test]
fn sequence_methods_work_in_nested_vms_and_bound_methods_can_escape() {
    let stdout = execute(
        "items = [1]\nappend = items.append\ndef leak():\n    return append\nchild = VM(\"from __addon__ import leak\\nappend = leak()\\nappend(2)\", addons={'leak': leak})\nchild.run()\nprint(items)\nother = VM(\"items = [1, 2]\\nprint(items.pop())\\nitems.append(3)\\nprint(items, items.count(3), (1, 2).index(2))\")\nprint(other.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "[1, 2]\n2\n[1, 3] 1 1\n");
}

#[test]
fn append_enforces_the_sequence_limit_after_existing_items() {
    let source = "items = range(2)\nitems.append(2)\nprint(items)\n";
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 2,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
    let (stdout, _) = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 3,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "[0, 1, 2]\n");
}

#[test]
fn sequence_search_results_obey_the_integer_bit_limit() {
    for source in [
        "items = [True]\nprint(items.count(True))\n",
        "items = [False, True]\nprint(items.index(True))\n",
    ] {
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_integer_bits: 0,
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::IntegerBits));
    }
}

#[test]
fn every_sequence_method_has_an_exact_runtime_work_boundary() {
    for source in [
        "items = [1]\nitems.append(2)\nprint(items)\n",
        "items = [1, 2, 3]\nprint(items.pop(0), items)\n",
        "items = [1, 2, 3]\nprint(items.pop(), items)\n",
        "items = [[1], [2], [1]]\nprint(items.count([1]))\n",
        "items = [[1], [2], [1]]\nprint(items.index([2], 0, None))\n",
        "items = ([1], [2], [1])\nprint(items.count([1]), items.index([2]))\n",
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
fn pop_front_work_grows_with_the_list_but_pop_end_is_constant() {
    let mut front_costs = Vec::new();
    let mut end_costs = Vec::new();
    for size in [4, 8] {
        let base = format!("items = range({size})\n");
        let (_, base_work) = execute_with_limits(&base, limits()).unwrap();
        let (_, front_work) =
            execute_with_limits(&format!("{base}items.pop(0)\n"), limits()).unwrap();
        let (_, end_work) = execute_with_limits(&format!("{base}items.pop()\n"), limits()).unwrap();
        front_costs.push(front_work - base_work);
        end_costs.push(end_work - base_work);
    }
    assert_eq!(front_costs[1] - front_costs[0], 4);
    assert_eq!(end_costs[0], end_costs[1]);
}

#[test]
fn denied_append_and_pop_are_atomic_before_and_after_commit() {
    for source in [
        "items = range(12)\nprint('before')\nitems.append(12)\n",
        "items = range(12)\nprint('before')\nitems.pop(0)\n",
    ] {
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
        let items = vm
            .register(&program, "items")
            .and_then(|value| value.as_sequence())
            .map(|(handle, _)| handle)
            .unwrap();
        let elements = meter.sequence(items).unwrap().elements();
        let expected: Vec<String> = match (source.contains("append"), elements.len()) {
            (true, 12) => (0..12).map(|value| format!("{value:x}")).collect(),
            (true, 13) => (0..13).map(|value| format!("{value:x}")).collect(),
            (false, 12) => (0..12).map(|value| format!("{value:x}")).collect(),
            (false, 11) => (1..12).map(|value| format!("{value:x}")).collect(),
            _ => panic!("partial sequence mutation: {source:?}"),
        };
        for (value, expected) in elements.iter().zip(expected) {
            let handle = value.as_bigint().unwrap();
            assert_eq!(meter.bigint(handle).unwrap().to_hex(), expected);
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}

#[test]
fn sequence_method_pending_values_survive_collection_between_every_slice() {
    let source = "items = [[1], [2]]\nappend = items.append\nappend([1])\nprint(items.count([1]))\nprint(items.index([2]))\nprint(items.pop(0))\nprint(items)\npair = (items, items)\nprint(pair.count(items))\n";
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
            assert!(
                charged <= 2,
                "pending slice charged {charged} work at retired {} with stdout {:?}",
                vm.instructions_retired(),
                String::from_utf8(vm.stdout().bytes()).unwrap()
            );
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
        "2\n1\n[1]\n[[2], [1]]\n2\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_sequence_method_prefix_releases_all_execution_state() {
    let source = "items = [[1], [2], [1]]\nappend = items.append\nappend([3])\ncount = items.count\nprint(count([1]))\nprint(items.index([2], 0, None))\nprint(items.pop(0))\nprint(items.pop())\nprint((items, items).count(items))\n";
    for steps in 0..250 {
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
