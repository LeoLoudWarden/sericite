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
        "def collect(a, *args, **kwargs):\n    return (a, args, kwargs)\nprint(collect(1, *'ab', **{'x': 3}))\n",
        "def outer():\n    value = 0\n    def next_value():\n        nonlocal value\n        value += 1\n        return value\n    return next_value\nclosure = outer()\nprint((closure(), closure()))\n",
        "def trace(callable):\n    def wrapped(*args, **kwargs):\n        return callable(*args, **kwargs)\n    return wrapped\n@trace\ndef add(a, b=2):\n    return a + b\nprint(add(1, b=4))\n",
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
    for source in [
        "def factorial(n):\n    if n <= 1:\n        return 1\n    return n * factorial(n - 1)\nprint(factorial(4))\n",
        "def collect(*args, **kwargs):\n    return (args, kwargs)\nprint(collect(*'abc', **{'first': 1, 'x': 2}))\n",
        "def outer():\n    value = 0\n    def inner():\n        nonlocal value\n        value += 1\n        return value\n    return inner\nclosure = outer()\nprint(closure())\n",
    ] {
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
                assert!(charged <= 1, "resumed slice charged {charged}: {source:?}");
            }
            if done {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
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
fn variadic_parameters_and_sequence_expansion_follow_reference_semantics() {
    let stdout = execute(
        "def collect(a, *args, **kwargs):\n    return [a, args, kwargs]\nprint(collect(1, *[2, 3], x=4))\nprint(collect(1, *(2, 3), *'ab', **{'x': 4, 'y': 5}))\nprint(collect(1, *{'k': 9}))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "[1, (2, 3), {'x': 4}]\n[1, (2, 3, 'a', 'b'), {'x': 4, 'y': 5}]\n[1, ('k',), {}]\n"
    );
}

#[test]
fn varargs_binding_is_independent_of_fixed_argument_sources() {
    for (source, expected) in [
        (
            "def f(a=1, *rest):\n    return (a, rest)\nprint(f())\nprint(f(a=2))\nprint(f(**{'a': 3}))\nprint(f(4))\nprint(f(4, 5))\nprint(f(*[]))\nprint(f(*[6]))\n",
            "(1, ())\n(2, ())\n(3, ())\n(4, ())\n(4, (5,))\n(1, ())\n(6, ())\n",
        ),
        (
            "def f(a, b=2, *rest):\n    return (a, b, rest)\nprint(f(1))\nprint(f(a=1))\nprint(f(1, b=3))\nprint(f(**{'a': 1, 'b': 2}))\nprint(f(*[1]))\nprint(f(1, **{'b': 2}))\nprint(f(1, 2, 3))\n",
            "(1, 2, ())\n(1, 2, ())\n(1, 3, ())\n(1, 2, ())\n(1, 2, ())\n(1, 2, ())\n(1, 2, (3,))\n",
        ),
        (
            "def f(a, *rest, **kwargs):\n    return (a, rest, kwargs)\nprint(f(a=1))\nprint(f(**{'a': 1, 'x': 2}))\nprint(f(1, 2, x=3))\n",
            "(1, (), {})\n(1, (), {'x': 2})\n(1, (2,), {'x': 3})\n",
        ),
        (
            "def f(*rest):\n    return rest\nprint(f())\nprint(f(*[]))\n",
            "()\n()\n",
        ),
        (
            "def f(a=1, *rest):\n    return {rest: a}\nprint(f())\n",
            "{(): 1}\n",
        ),
        (
            "def f(a=1, *rest):\n    return (a, rest)\nchild = VM('from __addon__ import f\\nprint(f())', addons={'f': f})\nprint(child.run(), end='')\n",
            "(1, ())\n",
        ),
    ] {
        let stdout = execute(source).unwrap_or_else(|error| panic!("{source:?}: {error:?}"));
        assert_eq!(stdout, expected, "{source:?}");
    }
    let error = execute("def f(a, b=2, *rest):\n    return (a, b, rest)\nf()\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ArityError);
}

#[test]
fn expansion_and_variadic_errors_are_stable_and_do_not_leak() {
    for (source, kind) in [
        (
            "def f(*args):\n    return args\nf(*1)\n",
            ErrorKind::TypeError,
        ),
        (
            "def f(**kwargs):\n    return kwargs\nf(**[])\n",
            ErrorKind::TypeError,
        ),
        (
            "def f(**kwargs):\n    return kwargs\nf(**{1: 2})\n",
            ErrorKind::TypeError,
        ),
        (
            "def f(a):\n    return a\nf(**{'a': 1}, a=2)\n",
            ErrorKind::ArityError,
        ),
        ("def f(a):\n    return a\nf(1, 2)\n", ErrorKind::ArityError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
}

#[test]
fn closures_share_cells_and_calls_have_independent_environments() {
    let stdout = execute(
        "def make_counter():\n    value = 0\n    def next_value():\n        nonlocal value\n        value += 1\n        return value\n    def current():\n        return value\n    return (next_value, current)\nfirst = make_counter()\nsecond = make_counter()\nprint((first[0](), first[0](), first[1](), second[0]()))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, 2, 2, 1)\n");
}

#[test]
fn nested_closures_capture_by_reference_through_intermediate_scopes() {
    let stdout = execute(
        "def outer():\n    value = ['start']\n    def middle():\n        def inner():\n            nonlocal value\n            value[0] = 'changed'\n            return value\n        return inner\n    return middle()\nclosure = outer()\nprint(closure())\nprint(closure())\n",
    )
    .unwrap();
    assert_eq!(stdout, "['changed']\n['changed']\n");
}

#[test]
fn closures_read_latest_binding_while_defaults_snapshot_values() {
    let stdout = execute(
        "def make():\n    value = 0\n    def read():\n        return value\n    def snapshot(current=value):\n        return current\n    value = 4\n    return (read, snapshot)\nresult = make()\nprint((result[0](), result[1]()))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(4, 0)\n");
}

#[test]
fn global_nonlocal_and_augmented_assignment_use_declared_storage() {
    let stdout = execute(
        "count = 0\ndef increment():\n    global count\n    count += 1\ndef outer():\n    value = 10\n    def middle():\n        def inner():\n            nonlocal value\n            value *= 2\n            return value\n        return inner\n    return middle()\nincrement()\nincrement()\nclosure = outer()\nprint((count, closure()))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(2, 20)\n");
}

#[test]
fn decorators_evaluate_top_down_and_apply_bottom_up() {
    let stdout = execute(
        "def tag(text):\n    def decorate(callable):\n        def wrapped():\n            return text + callable()\n        return wrapped\n    return decorate\n@tag('a')\n@tag('b')\ndef value():\n    return 'x'\nprint(value())\n",
    )
    .unwrap();
    assert_eq!(stdout, "abx\n");
}

#[test]
fn augmented_index_assignment_evaluates_container_and_index_once() {
    let stdout = execute("values = [1]\nvalues[0] += 4\nvalues[0] **= 2\nprint(values)\n").unwrap();
    assert_eq!(stdout, "[25]\n");
}

#[test]
fn invalid_variadic_and_scope_syntax_is_rejected_without_leaks() {
    for source in [
        "def f(*args, *other):\n    return args\n",
        "def f(**kwargs, **other):\n    return kwargs\n",
        "def f(*args, value):\n    return value\n",
        "def f(*args=()):\n    return args\n",
        "def f(**kwargs={}):\n    return kwargs\n",
        "nonlocal value\n",
        "def f():\n    nonlocal value\n",
        "def outer():\n    def inner():\n        nonlocal value\n",
        "def f(value):\n    global value\n",
        "def f(value):\n    global value\n    nonlocal value\n",
        "def f():\n    value = 1\n    global value\n",
        "value = 1\ndef f():\n    print(value)\n    global value\n",
        "value = 0\ndef outer():\n    value = 1\n    def middle():\n        global value\n        def inner():\n            nonlocal value\n",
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
fn nested_recursion_and_declared_loop_unpack_function_bindings_work() {
    let stdout = execute(
        "def outer():\n    first = 0\n    second = 0\n    generated = None\n    def bind():\n        nonlocal first, second, generated\n        for first in [1]:\n            (first, second) = (2, 3)\n        def generated():\n            return 4\n    def fib(n):\n        if n < 2:\n            return n\n        return fib(n - 1) + fib(n - 2)\n    bind()\n    return (first, second, generated(), fib(8))\nprint(outer())\n",
    )
    .unwrap();
    assert_eq!(stdout, "(2, 3, 4, 21)\n");
}

#[test]
fn variadic_containers_can_be_captured_and_forwarded_by_decorators() {
    let stdout = execute(
        "def trace(callable):\n    def wrapped(*args, **kwargs):\n        return callable(*args, **kwargs)\n    return wrapped\n@trace\ndef collect(a, *args, **kwargs):\n    return [a, args, kwargs]\nprint(collect(1, *[2, 3], x=4))\n",
    )
    .unwrap();
    assert_eq!(stdout, "[1, (2, 3), {'x': 4}]\n");
}

#[test]
fn collection_between_every_slice_preserves_expansions_and_closure_cells() {
    let source = "def trace(callable):\n    def wrapped(*args, **kwargs):\n        return callable(*args, **kwargs)\n    return wrapped\ndef make():\n    value = ['cell']\n    @trace\n    def read(*args, **kwargs):\n        return (value, args, kwargs)\n    return read\nclosure = make()\nresult = closure(*'ab', **{'x': [1]})\nprint(result)\n";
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
        "(['cell'], ('a', 'b'), {'x': [1]})\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposal_during_expansion_and_closure_construction_releases_everything() {
    let source = "def outer():\n    value = ['x']\n    def inner(*args, **kwargs):\n        return (value, args, kwargs)\n    return inner\nresult = outer()(*'abcdef', **{'x': 1, 'y': 2})\nprint(result)\n";
    for steps in [20, 50, 100, 200, 400, 800] {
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

#[test]
fn none_and_nullable_returns_check_vacuum_without_materializing_it_early() {
    let stdout = execute(
        "def none_vacuum() -> None:\n    return\ndef nullable_vacuum() -> ?int:\n    return\ndef implicit_none() -> None:\n    pass\ndef none_value() -> None:\n    return None\ndef nullable_value() -> ?int:\n    return None\nprint(none_vacuum() else 41)\nprint(nullable_vacuum() else 42)\nprint(implicit_none() else 43)\nprint(none_value() else 44)\nprint(nullable_value() else 45)\nprint(none_vacuum())\ndef make():\n    value = 0\n    def produce() -> ?int:\n        nonlocal value\n        value += 1\n        if value == 1:\n            return 1\n        if value == 2:\n            return None\n        return\n    return produce\nfor item by make():\n    print(item)\nelse:\n    print('done')\n",
    )
    .unwrap();
    assert_eq!(stdout, "41\n42\n43\nNone\nNone\nNone\n1\nNone\ndone\n");
}

#[test]
fn result_else_distinguishes_vacuum_from_none_and_stops_at_the_first_value() {
    let stdout = execute(
        "def vacuum():\n    print('vacuum')\n    return\ndef none():\n    print('none')\n    return None\ndef value():\n    print('value')\n    return 8\nprint(vacuum() else 42)\nprint(none() else value())\nprint(vacuum() else none() else value() else 42)\nprint(vacuum() else vacuum() else value() else 42)\nprint(value() else vacuum())\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "vacuum\n42\nnone\nNone\nvacuum\nnone\nNone\nvacuum\nvacuum\nvalue\n8\nvalue\n8\n"
    );
}

#[test]
fn result_else_fallbacks_are_lazy_and_the_terminal_call_materializes_none() {
    let stdout = execute(
        "def vacuum():\n    print('vacuum')\n    return\ndef wrong():\n    print('wrong')\n    return 99\nprint(vacuum() else vacuum())\nprint(int() else wrong())\nprint(str() else wrong())\nprint(print('print') else wrong())\nprint(len([]) else wrong())\nprint((len([1, 2])) else wrong())\n",
    )
    .unwrap();
    assert_eq!(stdout, "vacuum\nvacuum\nNone\n0\n\nprint\nNone\n0\n2\n");
}

#[test]
fn ordinary_return_materializes_vacuum_before_an_outer_result_else() {
    let stdout = execute(
        "def vacuum():\n    return\ndef forward():\n    return vacuum()\nprint(forward() else 42)\n",
    )
    .unwrap();
    assert_eq!(stdout, "None\n");
}

#[test]
fn result_else_does_not_intercept_errors_or_return_contract_checks() {
    let error = execute(
        "def boom():\n    raise 'selected'\ndef wrong():\n    print('wrong')\n    return 42\nboom() else wrong()\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::RaiseError);
    let error = execute(
        "def contracted() -> int:\n    return\ndef wrong():\n    print('wrong')\n    return 42\ncontracted() else wrong()\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ContractError);
}
