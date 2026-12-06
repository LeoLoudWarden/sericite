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
fn range_is_not_silently_accepted() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let error = kernel
        .compile_root(
            root,
            "for i in range(3):\n    print(i)\n",
            CompileLimits::default(),
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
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
