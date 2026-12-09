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
fn functions_accept_positional_and_keyword_arguments() {
    let stdout = execute(
        "def combine(a, b=2, c=3):\n    return (a, b, c)\nprint(combine(1))\nprint(combine(1, c=9))\nprint(combine(a=4, b=5, c=6))\nalias = combine\nprint(alias(7, 8, 9))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, 2, 3)\n(1, 2, 9)\n(4, 5, 6)\n(7, 8, 9)\n");
}

#[test]
fn bare_and_natural_returns_materialize_none_only_at_the_call_boundary() {
    let stdout = execute(
        "def bare():\n    return\ndef natural(value):\n    print(value)\ndef forward():\n    return bare()\nprint(bare())\nprint(natural(1))\nprint(forward())\n",
    )
    .unwrap();
    assert_eq!(stdout, "None\n1\nNone\nNone\n");
}

#[test]
fn default_values_are_evaluated_once_and_shared_between_calls() {
    assert_eq!(
        execute("def identity(value=[1]):\n    return value\nprint(identity())\n").unwrap(),
        "[1]\n"
    );
    let stdout = execute(
        "def identity(value=[1]):\n    return value\nfirst = identity()\nfirst[0] = 9\nprint(identity())\nprint(identity([2]))\n",
    )
    .unwrap();
    assert_eq!(stdout, "[9]\n[2]\n");
}

#[test]
fn direct_mutual_and_deeper_recursion_use_explicit_frames() {
    let stdout = execute(
        "def factorial(n):\n    if n <= 1:\n        return 1\n    return n * factorial(n - 1)\ndef even(n):\n    if n == 0:\n        return True\n    return odd(n - 1)\ndef odd(n):\n    if n == 0:\n        return False\n    return even(n - 1)\nprint(factorial(6))\nprint(even(8))\nprint(odd(8))\n",
    )
    .unwrap();
    assert_eq!(stdout, "720\nTrue\nFalse\n");
}

#[test]
fn functions_read_globals_but_assigned_names_are_local_throughout_the_body() {
    let stdout = execute("value = 10\ndef read():\n    return value\nprint(read())\n").unwrap();
    assert_eq!(stdout, "10\n");
    let error = execute(
        "value = 10\ndef invalid():\n    if False:\n        value = 20\n    return value\nprint(invalid())\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NameError);
}

#[test]
fn argument_binding_and_callability_errors_have_stable_kinds() {
    for source in [
        "def f(a, b=2):\n    return a\nf()\n",
        "def f(a):\n    return a\nf(1, 2)\n",
        "def f(a):\n    return a\nf(b=1)\n",
        "def f(a):\n    return a\nf(1, a=2)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ArityError, "{source:?}");
    }
    let error = execute("value = 1\nvalue()\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
}

#[test]
fn invalid_function_syntax_is_rejected_without_leaks() {
    for source in [
        "return 1\n",
        "def f(a, a):\n    return a\n",
        "def f(a=1, b):\n    return b\n",
        "def f(a):\n    return a\nf(1, a=2, a=3)\n",
        "def f(a):\n    return a\nf(a=1, 2)\n",
        "def outer():\n    def inner():\n        return 1\n    return inner\n",
        "value = 1\ndef f():\n    break\n",
    ] {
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
fn call_depth_limit_is_checked_before_installing_a_new_frame() {
    let source = "def recurse(n):\n    return recurse(n + 1)\nrecurse(0)\n";
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_frames: 8,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Frames));
    let error = execute_with_limits(
        "def f():\n    return 1\nf()\n",
        ResourceLimits {
            max_frames: 1,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Frames));
}

#[test]
fn nested_calls_and_containers_keep_operand_ranges_disjoint() {
    let stdout = execute(
        "def identity(value):\n    return value\ndef pair(a, b):\n    return (a, b)\nprint(pair(identity(1), [identity(2)]))\nprint(pair(a=identity(3), b={'x': identity(4)}))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, [2])\n(3, {'x': 4})\n");
}

#[test]
fn frame_depth_tracks_calls_and_returns_without_host_recursion() {
    let source = "def descend(n):\n    if n == 0:\n        return 'done'\n    return descend(n - 1)\nresult = descend(3)\nprint(result)\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let mut maximum = 0;
    loop {
        maximum = maximum.max(vm.frame_depth());
        if vm.step(&program, &mut meter).unwrap() == Progress::Done(()) {
            break;
        }
    }
    assert_eq!(maximum, 5);
    assert_eq!(vm.frame_depth(), 1);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn function_compilation_has_an_exact_independent_work_boundary() {
    let source = "def factorial(n, scale=1):\n    if n <= 1:\n        return scale\n    return n * factorial(n - 1, scale)\nresult = factorial(4, scale=2)\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let required = program.compile_work();
    assert_eq!(program.functions.len(), 1);
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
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
fn function_execution_has_exact_work_boundaries() {
    for source in [
        "def add(a, b=2):\n    return a + b\nprint(add(1, b=4))\n",
        "def factorial(n):\n    if n <= 1:\n        return 1\n    return n * factorial(n - 1)\nprint(factorial(5))\n",
        "def f(value=[1, 2]):\n    return value\nprint(f())\n",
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
fn every_pending_function_slice_charges_at_most_one_work() {
    let source = "def factorial(n):\n    if n <= 1:\n        return 1\n    return n * factorial(n - 1)\nprint(factorial(4))\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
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
fn collection_between_every_slice_preserves_defaults_and_suspended_frames() {
    let source = "def descend(n, value=[['a'], ['b']]):\n    if n == 0:\n        return value\n    return descend(n - 1, value)\nresult = descend(4)\nprint(result)\n";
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
        "[['a'], ['b']]\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_at_many_call_and_return_points_releases_every_frame() {
    let source = "def descend(n, value=['x']):\n    if n == 0:\n        return value\n    return descend(n - 1, value)\nresult = descend(5)\nprint(result)\n";
    for steps in [10, 25, 50, 75, 100, 150, 250] {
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

#[test]
fn nested_vm_disposal_dismantles_suspended_function_frames() {
    let child_source = "def descend(n, value=['child']):\n    if n == 0:\n        return value\n    return descend(n - 1, value)\nresult = descend(30)\nprint(result)\n";
    let source = format!("child = VM({child_source:?})\noutput = child.run()\n");
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let child = loop {
        if let Some(value) = vm.register(&program, "child") {
            break value.as_vm().unwrap();
        }
        vm.step(&program, &mut meter).unwrap();
    };
    for _ in 0..300 {
        vm.step(&program, &mut meter).unwrap();
    }
    assert_eq!(
        meter.vm(child).unwrap().state(),
        sericite_core::heap::VmState::Running
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn emitted_instruction_limit_covers_all_function_code_units() {
    let source =
        "def first(a):\n    return a\ndef second(b):\n    return first(b)\nresult = second(1)\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let total = program.code.instructions.len() as u64
        + program
            .functions
            .iter()
            .map(|function| function.code.instructions.len() as u64)
            .sum::<u64>();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
    drop(meter);
    let error = kernel
        .compile_root(
            root,
            source,
            CompileLimits {
                max_emitted_instructions: total - 1,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::EmittedInstructions));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}
