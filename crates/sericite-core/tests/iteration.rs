use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::isa::{Instruction, VacuumAction};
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

#[test]
fn for_iterates_lists_tuples_strings_and_dict_keys() {
    let stdout = execute(
        "for item in [1, 2, 3]:\n    print(item)\nfor item in (4, 5):\n    print(item)\nfor item in 'A绢🙂':\n    print(item)\nfor key in {'a': 1, 'b': 2}:\n    print(key)\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n2\n3\n4\n5\nA\n绢\n🙂\na\nb\n");
}

#[test]
fn for_else_continue_and_break_use_the_correct_exit() {
    let stdout = execute(
        "for item in []:\n    print(item)\nelse:\n    print(10)\nfor item in [1, 2, 3, 4]:\n    if item == 2:\n        continue\n    if item == 4:\n        break\n    print(item)\nelse:\n    print(99)\n",
    )
    .unwrap();
    assert_eq!(stdout, "10\n1\n3\n");
}

#[test]
fn list_iteration_is_live_and_dict_iteration_uses_a_key_snapshot() {
    let stdout = execute(
        "items = [1, 2]\nfor item in items:\n    print(item)\n    if item == 1:\n        items[1] = 9\ndata = {'a': 1}\nfor key in data:\n    print(key)\n    data['b'] = 2\nprint(len(data))\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n9\na\n2\n");
}

#[test]
fn nested_loops_reset_internal_iterators_on_every_entry() {
    let stdout = execute(
        "for outer in [1, 2]:\n    for key in {'a': 1, 'b': 2}:\n        print(key)\n    print(outer)\n",
    )
    .unwrap();
    assert_eq!(stdout, "a\nb\n1\na\nb\n2\n");
}

#[test]
fn assignment_and_for_targets_support_nested_fixed_length_unpacking() {
    let stdout = execute(
        "a, (b, c) = (1, (2, 3))\nprint(a)\nprint(b)\nprint(c)\nfor x, (y, z) in [(4, (5, 6)), (7, (8, 9))]:\n    print(x)\n    print(y)\n    print(z)\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n2\n3\n4\n5\n6\n7\n8\n9\n");
}

#[test]
fn parenthesized_targets_share_assignment_loop_and_comprehension_lowering() {
    let stdout = execute(
        "(a, b), c = (1, 2), 3\n(a), b = 1, 2\n((d, e), f) = ((4, 5), 6)\ng, (h, i) = 7, (8, 9)\n(j, k) = 10, 11\n(l,) = [12]\nm, = [13]\nprint(a, b, c, d, e, f, g, h, i, j, k, l, m)\nfor (n, o), p in [((14, 15), 16)]:\n    print(n, o, p)\nfor (q), r in [(17, 18)]:\n    print(q, r)\nvalues = [(s, t) for (s), t in [(19, 20)]]\nprint(values)\npair = (a, b), c\n(pair, c)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "1 2 3 4 5 6 7 8 9 10 11 12 13\n14 15 16\n17 18\n[(19, 20)]\n"
    );
}

#[test]
fn assignment_target_lowering_preserves_scope_and_commit_rules() {
    let stdout = execute(
        "events = []\ndef mark(value):\n    events.append(value)\n    return value\nitems = [0]\nitems[mark(0)] = mark(1)\nprint(events)\na = 0\nb = 0\nc = 0\ntry:\n    a, (b, c) = [1, [2]]\nexcept value_error:\n    print(a, b, c)\n",
    )
    .unwrap();
    assert_eq!(stdout, "[0, 1]\n1 2 0\n");
    for source in ["(items[0], b) = (1, 2)\n", "(point.x, b) = (1, 2)\n"] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "{source:?}");
    }
}

#[test]
fn chain_assignment_uses_the_same_pattern_lowering() {
    let stdout = execute("(a, b), c = (d, e), f = ((1, 2), 3)\nprint(a, b, c, d, e, f)\n").unwrap();
    assert_eq!(stdout, "1 2 3 1 2 3\n");
    for source in ["items[0] = a = 1\n", "a = items[0] = 1\n"] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "{source:?}");
    }
}

#[test]
fn singleton_and_string_or_dict_unpacking_follow_sequence_rules() {
    let stdout = execute(
        "(a,) = [1]\nb, = (2,)\nc, d = '绢🙂'\ne, f = {'x': 1, 'y': 2}\nprint(a)\nprint(b)\nprint(c)\nprint(d)\nprint(e)\nprint(f)\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n2\n绢\n🙂\nx\ny\n");
}

#[test]
fn unpack_length_and_iteration_type_errors_are_not_normal_exhaustion() {
    for source in ["a, b = [1]\n", "a, b = [1, 2, 3]\n", "a, b = 1\n"] {
        let error = execute(source).unwrap_err();
        let expected = if source.contains("= 1") {
            ErrorKind::TypeError
        } else {
            ErrorKind::ValueError
        };
        assert_eq!(error.kind, expected, "{source:?}");
    }
    for source in [
        "for a, b in [1]:\n    print(a)\n",
        "for a in 1:\n    print(a)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "{source:?}");
    }
}

#[test]
fn range_iterates_as_a_materialized_list() {
    let stdout = execute("for i in range(3):\n    print(i)\nprint(range(3, 0, -1))\n").unwrap();
    assert_eq!(stdout, "0\n1\n2\n[3, 2, 1]\n");
}

#[test]
fn iteration_and_unpacking_have_exact_work_boundaries() {
    for source in [
        "for item in [1, 2, 3]:\n    print(item)\nelse:\n    print(4)\n",
        "a, (b, c) = (1, (2, 3))\nprint(a + b + c)\n",
        "for key in {'a': 1, 'b': 2, 'c': 3}:\n    print(key)\n",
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
fn collection_between_iteration_slices_preserves_sources_and_snapshots() {
    let source =
        "data = {'a': 1, 'b': 2}\nfor key in data:\n    print(key)\nelse:\n    print('done')\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "a\nb\ndone\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_during_dict_iteration_releases_pending_snapshot() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "data = {'a': 1, 'b': 2, 'c': 3}\nfor key in data:\n    print(key)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    for _ in 0..3 {
        vm.step(&program, &mut meter).unwrap();
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn for_by_calls_closure_producers_until_vacuum_and_preserves_none() {
    let stdout = execute(
        "def make():\n    print('make')\n    value = 0\n    def produce():\n        nonlocal value\n        if value == 3:\n            return\n        value += 1\n        if value == 2:\n            return None\n        return value\n    return produce\nfor item by make():\n    print(item)\nelse:\n    print('done')\n",
    )
    .unwrap();
    assert_eq!(stdout, "make\n1\nNone\n3\ndone\n");
}

#[test]
fn for_by_uses_zero_arguments_defaults_and_evaluates_source_once() {
    let stdout = execute(
        "calls = 0\ndef factory():\n    global calls\n    calls += 1\n    active = True\n    def produce(value=11):\n        nonlocal active\n        if active:\n            active = False\n            return value\n        return\n    return produce\nfor item by factory():\n    print(item)\nelse:\n    print('done')\nprint(calls)\n",
    )
    .unwrap();
    assert_eq!(stdout, "11\ndone\n1\n");
}

#[test]
fn for_by_else_break_continue_empty_and_bound_native_producers() {
    let stdout = execute(
        "def make(values):\n    index = 0\n    def produce():\n        nonlocal index\n        if index == len(values):\n            return\n        value = values[index]\n        index += 1\n        return value\n    return produce\nfor item by make([1, 2, 3, 4]):\n    if item == 2:\n        continue\n    if item == 4:\n        break\n    print(item)\nelse:\n    print('wrong')\nfor item by make([]):\n    print('wrong')\nelse:\n    print('empty')\ndata = {'a': 1}\nfor keys by data.keys:\n    print(keys)\n    break\nelse:\n    print('wrong')\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n3\nempty\n['a']\n");
}

#[test]
fn for_by_supports_nested_loops_and_fixed_length_unpacking() {
    let stdout = execute(
        "def make(values):\n    index = 0\n    def produce():\n        nonlocal index\n        if index == len(values):\n            return\n        value = values[index]\n        index += 1\n        return value\n    return produce\nfor x, (y, z) by make([(1, (2, 3)), (4, (5, 6))]):\n    print(x, y, z)\nfor outer by make([1, 2]):\n    for inner by make(['a']):\n        print(outer, inner)\nelse:\n    print('done')\n",
    )
    .unwrap();
    assert_eq!(stdout, "1 2 3\n4 5 6\n1 a\n2 a\ndone\n");
}

#[test]
fn for_by_errors_and_entry_type_validation_are_not_exhaustion() {
    let stdout = execute(
        "def boom():\n    raise 'selected'\ntry:\n    for item by boom:\n        print('wrong')\n    else:\n        print('wrong')\nexcept raise_error as error:\n    print(error.message)\n",
    )
    .unwrap();
    assert_eq!(stdout, "selected\n");
    let error = execute(
        "def required(value):\n    return value\nfor item by required:\n    print('wrong')\nelse:\n    print('wrong')\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ArityError);
    for source in [
        "for item by [1, 2]:\n    pass\nelse:\n    print('wrong')\n",
        "for item by range(2):\n    pass\n",
        "for item by 1:\n    pass\n",
        "schema Factory:\n    value: int\nfor item by Factory:\n    pass\nelse:\n    print('wrong')\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "{source:?}");
    }
}

#[test]
fn for_by_keeps_by_contextual_and_comprehensions_in_only() {
    let stdout = execute(
        "by = 'name'\nfor by in [by]:\n    print(by)\ndef make():\n    active = True\n    def produce():\n        nonlocal active\n        if active:\n            active = False\n            return 8\n        return\n    return produce\nby = make()\nfor by by by:\n    print(by)\nelse:\n    print('done')\nprint(by)\n",
    )
    .unwrap();
    assert_eq!(stdout, "name\n8\ndone\n8\n");
    let error = execute("[item for item by make]\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
}

#[test]
fn for_by_emits_checked_zero_argument_calls_without_iterator_slots() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "def empty():\n    return\nfor item by empty:\n    pass\n",
            CompileLimits::default(),
        )
        .unwrap();
    assert_eq!(program.code.iterator_count, 0);
    assert_eq!(
        program
            .code
            .instructions
            .iter()
            .filter(|instruction| matches!(instruction, Instruction::CheckProducer { .. }))
            .count(),
        1
    );
    let (call, producer, item_target, exit) = program
        .code
        .instructions
        .iter()
        .enumerate()
        .find_map(|(index, instruction)| {
            let Instruction::Call {
                continuation,
                target,
                arguments_len: 0,
                ..
            } = instruction
            else {
                return None;
            };
            let VacuumAction::Branch { next: exit } = continuation.on_vacuum else {
                return None;
            };
            Some((
                index,
                *target,
                continuation.on_value.next as usize,
                exit as usize,
            ))
        })
        .unwrap();
    let words = program.code.live_words as usize;
    let producer_live = |pc: usize| {
        let index = pc * words + producer as usize / 64;
        program.code.live_registers[index] & (1_u64 << (producer % 64)) != 0
    };
    assert!(producer_live(call));
    assert!(producer_live(item_target));
    assert!(!producer_live(exit));
    assert!(!program.code.instructions.iter().any(|instruction| {
        matches!(
            instruction,
            Instruction::IterReset { .. }
                | Instruction::IterNext { .. }
                | Instruction::IterDrop { .. }
        )
    }));
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn for_by_composes_with_dict_get_vacuum_in_a_script_wrapper() {
    let stdout = execute(
        "data = {'first': 1, 'none': None}\nkeys = ['first', 'none', 'missing']\nindex = 0\ndef produce():\n    global index\n    key = keys[index]\n    index += 1\n    value = data.get(key) else:\n        return\n    return value\nfor item by produce:\n    print(item)\nelse:\n    print('done')\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\nNone\ndone\n");
}

#[test]
fn for_by_has_exact_runtime_work_boundaries() {
    for source in [
        "def empty():\n    return\nfor item by empty:\n    print('wrong')\nelse:\n    print('done')\n",
        "def make():\n    value = 0\n    def produce(default=3):\n        nonlocal value\n        if value == default:\n            return\n        value += 1\n        return value\n    return produce\nfor item by make():\n    print(item)\nelse:\n    print('done')\n",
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
fn collection_between_for_by_slices_preserves_producer_and_pending_values() {
    let source = "def factory():\n    payload = [{'value': [10 ** 40]}, None]\n    index = 0\n    def produce():\n        nonlocal index\n        if index == len(payload):\n            return\n        value = payload[index]\n        index += 1\n        return value\n    return produce\nfor item by factory():\n    print(item)\nelse:\n    print('done')\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "{'value': [10000000000000000000000000000000000000000]}\nNone\ndone\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_during_for_by_calls_releases_producer_and_pending_frames() {
    let source = "def factory():\n    payload = [['a'], ['b'], ['c']]\n    index = 0\n    def produce():\n        nonlocal index\n        if index == len(payload):\n            return\n        value = payload[index]\n        index += 1\n        return value\n    return produce\nfor item by factory():\n    print(item)\n";
    for steps in 0..100 {
        let mut kernel = Kernel::new(limits());
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        for _ in 0..steps {
            if vm.step(&program, &mut meter).unwrap() == Progress::Done(()) {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps={steps}");
    }
}
