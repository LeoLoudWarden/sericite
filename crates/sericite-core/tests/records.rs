use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::job::Progress;
use sericite_core::value::Value;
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
fn schema_construction_fields_and_rendering_work() {
    let stdout = execute(
        "schema Point:\n    x: int\n    y: int\npoint = Point(1, y=2)\npoint.x = 3\nprint(point)\nprint(Point)\nprint((point.x, point.y, unwrap(point)))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "record(x=3, y=2)\nschema(x: int, y: int)\n(3, 2, {'x': 3, 'y': 2})\n"
    );
}

#[test]
fn bare_fields_empty_schemas_and_function_fields_work() {
    let stdout = execute(
        "schema Empty:\n    pass\nschema Tool:\n    name\n    call\ndef double(n):\n    return n * 2\ntool = Tool('double', double)\nprint((Empty(), tool.call(21), tool.name))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(record(), 42, 'double')\n");
}

#[test]
fn fields_may_use_builtin_names_without_rebinding_builtins() {
    let stdout = execute(
        "schema C:\n    int\n    print\nvalue = C(1, 2)\nprint((value.int, value.print))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, 2)\n");
}

#[test]
fn construction_and_attribute_errors_have_owned_kinds() {
    for (source, kind) in [
        (
            "schema P:\n    x: int\n    y: int\nP(1)\n",
            ErrorKind::ContractError,
        ),
        ("schema P:\n    x: int\nP(1, 2)\n", ErrorKind::ContractError),
        (
            "schema P:\n    x: int\nP(x=1, z=2)\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nP(1, x=2)\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nP('bad')\n",
            ErrorKind::ContractError,
        ),
        ("schema P:\n    x: int\nP(True)\n", ErrorKind::ContractError),
        (
            "schema P:\n    x: int\np = P(1)\np.x = 'bad'\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\np = P(1)\np.y\n",
            ErrorKind::AttributeError,
        ),
        (
            "schema P:\n    x: int\np = P(1)\np.y = 2\n",
            ErrorKind::AttributeError,
        ),
        (
            "schema P:\n    x: int\np = P(1)\np[0]\n",
            ErrorKind::TypeError,
        ),
        (
            "schema P:\n    x: int\np = P(1)\nfor item in p:\n    pass\n",
            ErrorKind::TypeError,
        ),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
}

#[test]
fn function_and_assignment_contracts_check_at_runtime() {
    let stdout = execute(
        "def identity(value: int) -> int:\n    return value\nx: int = 3\nprint(identity(x))\n",
    )
    .unwrap();
    assert_eq!(stdout, "3\n");
    for source in [
        "def identity(value: int):\n    return value\nidentity('wrong')\n",
        "def bad() -> int:\n    return 'wrong'\nbad()\n",
        "x: int = 'wrong'\n",
        "def f(value: 123):\n    return value\n",
        "def f(*args: int):\n    return args\nf()\n",
        "def f(**kwargs: int):\n    return kwargs\nf()\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ContractError, "{source:?}");
    }
    let error = execute("def f(value: Missing):\n    return value\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::NameError);
}

#[test]
fn variadic_contracts_check_collected_containers() {
    let stdout = execute(
        "def collect(*args: tuple, **kwargs: dict):\n    return (args, kwargs)\nprint(collect(1, x=2))\n",
    )
    .unwrap();
    assert_eq!(stdout, "((1,), {'x': 2})\n");
}

#[test]
fn nested_schema_contracts_use_width_not_dict_coercion() {
    let stdout = execute(
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\nprint(read(Outer(Inner(9))))\n",
    )
    .unwrap();
    assert_eq!(stdout, "9\n");
    for source in [
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\nOuter({'value': 9})\n",
        "schema HasX:\n    x: int\nschema HasY:\n    y: int\ndef read(value: HasX):\n    return value\nread(HasY(1))\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ContractError, "{source:?}");
    }
    let stdout = execute(
        "schema HasX:\n    x: int\nschema HasXY:\n    x: int\n    y: int\ndef read(value: HasX):\n    return value.x\nprint(read(HasXY(1, 2)))\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n");
}

#[test]
fn schema_and_record_equality_are_structural_and_order_independent() {
    let stdout = execute(
        "schema First:\n    x: int\n    y: str\nschema Second:\n    y: str\n    x: int\nprint(First == Second)\nprint(First(x=1, y='a') == Second(y='a', x=1))\nprint(First(1, 'a') == {'x': 1, 'y': 'a'})\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nTrue\nFalse\n");
}

#[test]
fn records_have_cycle_safe_rendering_and_equality() {
    let stdout = execute(
        "schema Node:\n    next\nfirst = Node(None)\nsecond = Node(None)\nfirst.next = first\nsecond.next = second\nprint(first)\nprint(first == second)\n",
    )
    .unwrap();
    assert_eq!(stdout, "record(next=record(...))\nTrue\n");
}

#[test]
fn wrap_is_exact_and_unwrap_is_a_shallow_copy() {
    let stdout = execute(
        "schema Bag:\n    content\noriginal = Bag([1])\ncopied = unwrap(original)\ncopied['content'][0] = 2\nroundtrip = wrap(Bag, copied)\nprint((original.content, copied, roundtrip == original))\n",
    )
    .unwrap();
    assert_eq!(stdout, "([2], {'content': [2]}, True)\n");
    for (source, kind) in [
        (
            "schema P:\n    x: int\nwrap(P, {})\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nwrap(P, {'x': 1, 'z': 2})\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nwrap(P, {'x': 'bad'})\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nwrap(P, [1])\n",
            ErrorKind::TypeError,
        ),
        ("unwrap({'x': 1})\n", ErrorKind::TypeError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
}

#[test]
fn record_from_dict_is_exact_nested_and_shallow() {
    let stdout = execute(
        "schema Inner:\n    value: int\nschema WideInner:\n    value: int\n    extra: str\nschema Outer:\n    inner: Inner\n    items\nschema Bare:\n    value: int\nitems = [1]\ninner = record(WideInner, {'value': 1, 'extra': 'ok'})\nouter = record(Outer, {'inner': inner, 'items': items})\nitems.append(2)\nbare = record(Bare, {'value': 3})\nprint((outer.inner.value, outer.items, bare.value))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, [1, 2], 3)\n");
    for source in [
        "schema P:\n    x: int\nrecord(P, {})\n",
        "schema P:\n    x: int\nrecord(P, {'x': 1, 'y': 2})\n",
        "schema P:\n    x: int\nrecord(P, {'x': 'bad'})\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\nrecord(Outer, {'inner': {'value': 1}})\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ContractError, "{source:?}");
    }
}

#[test]
fn dict_from_record_preserves_declaration_order_and_shallow_values() {
    let stdout = execute(
        "schema Pair:\n    second\n    first\nitems = [1]\nvalue = record(Pair, {'first': 'a', 'second': items})\ncopied = dict.from_record(value)\ncopied['second'].append(2)\ncopied['first'] = 'b'\nprint(copied)\nprint((value.first, value.second))\n",
    )
    .unwrap();
    assert_eq!(stdout, "{'second': [1, 2], 'first': 'b'}\n('a', [1, 2])\n");
}

#[test]
fn schema_from_record_returns_the_same_unnamed_schema_handle() {
    let source = "schema Original:\n    value: int\nheld = record(Original, {'value': 1})\nextracted = schema.from_record(held)\nrebuilt = record(extracted, {'value': 2})\nprint(rebuilt.value)\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"2\n");
    let held = vm
        .register(&program, "held")
        .and_then(Value::as_record)
        .unwrap();
    let extracted = vm
        .register(&program, "extracted")
        .and_then(Value::as_schema)
        .unwrap();
    assert_eq!(meter.record(held).unwrap().schema(), extracted);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

    let error = execute(
        "schema Original:\n    value: int\nheld = record(Original, {'value': 1})\nextracted = schema.from_record(held)\nrecord(extracted, {'value': 'bad'})\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ContractError);
    assert!(!error.text().contains("Original"), "{}", error.text());
    assert!(!error.text().contains("extracted"), "{}", error.text());
}

#[test]
fn schemas_capture_lexical_cells_and_recreate_structurally_equal_values() {
    let stdout = execute(
        "def make(n):\n    schema Box:\n        value: int\n    def read(box: Box) -> int:\n        return box.value\n    return read(Box(n))\nprint((make(1), make(1)))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, 1)\n");
}

#[test]
fn invalid_schema_and_annotation_syntax_is_rejected_without_leaks() {
    for source in [
        "schema P(Base):\n    x\n",
        "schema P:\n    x = 1\n",
        "schema P:\n    x: int = 1\n",
        "schema P:\n    def method():\n        pass\n",
        "schema P:\n    x\n    x: int\n",
        "x: int\n",
        "x: None = 1\n",
        "def f(x: None):\n    return x\n",
        "def f(x: int) -> None:\n    return x\n",
        "print(any(1))\n",
        "record = 1\n",
        "wrap = 1\n",
        "int = 1\n",
        "schema P:\n    __hidden\n",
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
fn collection_between_every_slice_preserves_records_schemas_and_contract_jobs() {
    let source = "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\noriginal = Outer(Inner(7))\ncopied = wrap(Outer, unwrap(original))\nprint((read(copied), copied == original))\n";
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
        "(7, True)\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposal_during_construction_wrap_and_member_write_releases_everything() {
    let source = "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\noriginal = Outer(Inner(7))\ncopied = wrap(Outer, unwrap(original))\ncopied.inner.value = 9\nprint(read(copied))\n";
    for steps in [20, 50, 100, 200, 400, 800, 1600] {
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
fn new_conversion_jobs_trace_and_abort_without_releasing_borrowed_schema() {
    let source = "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\n    items\noriginal = record(Outer, {'inner': record(Inner, {'value': 7}), 'items': [1]})\ncopied = dict.from_record(original)\nextracted = schema.from_record(original)\nrebuilt = record(extracted, copied)\nprint((rebuilt.inner.value, rebuilt.items))\n";
    assert_eq!(execute(source).unwrap(), "(7, [1])\n");
    for steps in 0..160 {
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
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps={steps}");
    }
}

#[test]
fn every_pending_record_and_contract_slice_charges_at_most_one_work() {
    for source in [
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\nprint(read(Outer(Inner(7))))\n",
        "schema Bag:\n    content\noriginal = Bag([1])\ncopied = wrap(Bag, unwrap(original))\nprint(copied == original)\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\n    items\noriginal = record(Outer, {'inner': record(Inner, {'value': 7}), 'items': [1]})\ncopied = dict.from_record(original)\nextracted = schema.from_record(original)\nrebuilt = record(extracted, copied)\nprint(rebuilt == original)\n",
        "schema Node:\n    next\nfirst = Node(None)\nsecond = Node(None)\nfirst.next = first\nsecond.next = second\nprint(first == second)\n",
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
fn record_and_contract_execution_has_exact_work_boundaries() {
    for source in [
        "schema P:\n    x: int\np = P(1)\np.x = 2\nprint(p)\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\nprint(read(Outer(Inner(7))))\n",
        "schema Bag:\n    content\noriginal = Bag([1])\ncopied = wrap(Bag, unwrap(original))\nprint(copied == original)\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\n    items\noriginal = record(Outer, {'inner': record(Inner, {'value': 7}), 'items': [1]})\ncopied = dict.from_record(original)\nextracted = schema.from_record(original)\nrebuilt = record(extracted, copied)\nprint(rebuilt == original)\n",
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
        assert!(matches!(
            error.kind,
            ErrorKind::ResourceExhausted | ErrorKind::ContractError
        ));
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
