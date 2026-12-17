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
fn list_comprehensions_support_multiple_fors_and_conditions() {
    let stdout = execute(
        "value = 10\nresult = [(x, y, value) for x in [1, 2, 3] if x > 1 if x < 3 for y in [4, 5] if y == 5]\nprint(result)\nprint(value)\n",
    )
    .unwrap();
    assert_eq!(stdout, "[(2, 5, 10)]\n10\n");
}

#[test]
fn outermost_iterable_and_nested_comprehensions_use_the_enclosing_scope() {
    let stdout = execute(
        "x = [1, 2]\nnested = [[x * y for y in [1, 2]] for x in x]\nprint(nested)\nprint(x)\ncopied = [x for x in x]\nprint(copied)\nprint(x)\n",
    )
    .unwrap();
    assert_eq!(stdout, "[[1, 2], [2, 4]]\n[1, 2]\n[1, 2]\n[1, 2]\n");
}

#[test]
fn comprehension_targets_support_nested_unpacking_without_replacing_outer_names() {
    let stdout = execute(
        "x = 99\ny = 88\nz = 77\npairs = [(1, (2, 3)), (4, (5, 6))]\nresult = [x + y + z for x, (y, z) in pairs]\nprint(result)\nprint(x)\nprint(y)\nprint(z)\n",
    )
    .unwrap();
    assert_eq!(stdout, "[6, 15]\n99\n88\n77\n");
}

#[test]
fn dict_comprehensions_keep_first_key_position_and_last_value() {
    let stdout = execute(
        "key = 'outer'\nresult = {key % 2: key for key in [0, 1, 2, 3, 4, 5] if key != 2}\nprint(result)\nprint(key)\nempty = {x: x for x in [1, 2] if False}\nprint(empty)\n",
    )
    .unwrap();
    assert_eq!(stdout, "{0: 4, 1: 5}\nouter\n{}\n");
}

#[test]
fn comprehension_iteration_and_unpacking_errors_keep_their_kinds() {
    for source in [
        "result = [x for x in 1]\n",
        "result = {x: x for x in None}\n",
        "result = [x for x, y in [(1, 2), (3,)]]\n",
        "result = [x for x, y in [(1, 2, 3)]]\n",
    ] {
        let error = execute(source).unwrap_err();
        let expected = if source.contains("for x in 1") || source.contains("for x in None") {
            ErrorKind::TypeError
        } else {
            ErrorKind::ValueError
        };
        assert_eq!(error.kind, expected, "{source:?}");
    }
}

#[test]
fn comprehension_targets_are_not_visible_or_permanent_program_variables() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "result = [item for item in [1, 2]]\n",
            CompileLimits::default(),
        )
        .unwrap();
    assert!(program.variable("result").is_some());
    assert!(program.variable("item").is_none());
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

    let program = kernel
        .compile_root(
            root,
            "result = [item for item in [1]]\nprint(item)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::NameError);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn set_and_generator_comprehensions_are_rejected() {
    for source in ["result = {x for x in [1]}\n", "result = (x for x in [1])\n"] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "{source:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn comprehension_compilation_has_an_exact_independent_work_boundary() {
    let source = "result = [(x, y) for x in [1, 2] if x > 0 for y in [3, 4]]\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let required = program.compile_work();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    drop(meter);

    let error = kernel
        .compile_root(
            root,
            source,
            CompileLimits {
                max_compile_work: required - 1,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);

    let program = kernel
        .compile_root(
            root,
            source,
            CompileLimits {
                max_compile_work: required,
                ..CompileLimits::default()
            },
        )
        .unwrap();
    assert_eq!(program.compile_work(), required);
    assert_eq!(kernel.account(root).unwrap().work_used(), 0);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn comprehensions_have_exact_work_boundaries() {
    for source in [
        "result = [x * x for x in [1, 2, 3, 4, 5] if x % 2]\nprint(result)\n",
        "result = {x % 2: x for x in [0, 1, 2, 3]}\nprint(result)\n",
        "result = [(x, y) for x in [1, 2] for y in [3, 4] if x != y]\nprint(result)\n",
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
fn every_pending_comprehension_slice_charges_at_most_one_work() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "result = [x for x in [1, 2, 3, 4, 5]]\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let resumed = vm.has_pending();
        let before = meter.account_work(root).unwrap();
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        let charged = meter.account_work(root).unwrap() - before;
        if resumed {
            assert!(charged <= 1, "resumed slice charged {charged}");
        }
        if done {
            break;
        }
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn list_growth_respects_the_logical_length_limit() {
    let source = "result = [x for x in [1, 2, 3]]\nprint(result)\n";
    let (stdout, _) = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 3,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "[1, 2, 3]\n");
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 2,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
}

#[test]
fn collection_between_slices_preserves_comprehension_results_locals_and_growth() {
    let source = "items = [['a'], ['b'], ['c'], ['d'], ['e']]\nresult = [[item, '绢'] for item in items]\nprint(result)\n";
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
        "[[['a'], '绢'], [['b'], '绢'], [['c'], '绢'], [['d'], '绢'], [['e'], '绢']]\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_during_comprehension_growth_releases_partial_state() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "result = [str(x) for x in [1, 2, 3, 4, 5]]\nprint(result)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    for _ in 0..40 {
        vm.step(&program, &mut meter).unwrap();
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
