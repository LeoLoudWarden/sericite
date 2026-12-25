use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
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
        "schema Point via make_point:\n    x: int\n    y: int\npoint = make_point(1, y=2)\npoint.x = 3\nprint(point)\nprint(Point)\nprint((point.x, point.y, dict.from_record(point)))\n",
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
        "schema Empty via make_empty:\n    pass\nschema Tool via make_tool:\n    name\n    call\ndef double(n):\n    return n * 2\ntool = make_tool('double', double)\nprint((make_empty(), tool.call(21), tool.name))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(record(), 42, 'double')\n");
}

#[test]
fn fields_may_use_builtin_names_without_rebinding_builtins() {
    let stdout = execute(
        "schema C via make_c:\n    int\n    print\n    function\nvalue = make_c(1, 2, function=3)\nprint((value.int, value.print, value.function))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, 2, 3)\n");
}

#[test]
fn construction_and_attribute_errors_have_owned_kinds() {
    for (source, kind) in [
        (
            "schema P via make_p:\n    x: int\n    y: int\nmake_p(1)\n",
            ErrorKind::ArityError,
        ),
        (
            "schema P via make_p:\n    x: int\nmake_p(1, 2)\n",
            ErrorKind::ArityError,
        ),
        (
            "schema P via make_p:\n    x: int\nmake_p(x=1, z=2)\n",
            ErrorKind::ArityError,
        ),
        (
            "schema P via make_p:\n    x: int\nmake_p(1, x=2)\n",
            ErrorKind::ArityError,
        ),
        (
            "schema P via make_p:\n    x: int\nmake_p('bad')\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P via make_p:\n    x: int\nmake_p(True)\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P via make_p:\n    x: int\np = make_p(1)\np.x = 'bad'\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P via make_p:\n    x: int\np = make_p(1)\np.y\n",
            ErrorKind::AttributeError,
        ),
        (
            "schema P via make_p:\n    x: int\np = make_p(1)\np.y = 2\n",
            ErrorKind::AttributeError,
        ),
        (
            "schema P via make_p:\n    x: int\np = make_p(1)\np[0]\n",
            ErrorKind::TypeError,
        ),
        (
            "schema P via make_p:\n    x: int\np = make_p(1)\nfor item in p:\n    pass\n",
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
fn none_contract_is_distinct_from_any_and_an_omitted_contract() {
    let stdout = execute(
        "def none(value: None):\n    return value\ndef any_value(value: any):\n    return value\ndef omitted(value):\n    return value\nprint((none(None), any_value(0), omitted('value')))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(None, 0, 'value')\n");
}

#[test]
fn none_function_record_and_nullable_contracts_share_value_positions() {
    let stdout = execute(
        "schema Box:\n    value: int\nschema Contracts:\n    nothing: None\n    callback: function\n    item: record\n    number: ?int\n    optional_callback: ?function\n    optional_item: ?record\nbox = record(Box, {'value': 1})\nmethods = []\ncallback_source = methods.append\ndef none_identity(value: None) -> None:\n    return value\ndef function_identity(value: function) -> function:\n    return value\ndef record_identity(value: record) -> record:\n    return value\ndef nullable_identity(value: ?int) -> ?int:\n    return value\ndef nullable_function(value: ?function) -> ?function:\n    return value\ndef nullable_record(value: ?record) -> ?record:\n    return value\nnothing: None = None\ncallback: function = callback_source\nitem: record = box\nnumber: ?int = None\nfields = record(Contracts, {'nothing': None, 'callback': callback_source, 'item': box, 'number': None, 'optional_callback': None, 'optional_item': None})\nprint((none_identity(nothing), function_identity(callback) == callback_source, record_identity(item) == box, nullable_identity(3), nullable_identity(None)))\nprint((nullable_function(None), nullable_function(callback) == callback_source, nullable_record(None), nullable_record(box) == box))\nprint((fields.nothing, fields.callback == callback_source, fields.item == box, fields.number, fields.optional_callback, fields.optional_item))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "(None, True, True, 3, None)\n(None, True, None, True)\n(None, True, True, None, None, None)\n"
    );
}

#[test]
fn invalid_none_function_record_and_nullable_values_fail_in_every_annotation_position() {
    let prefix = "schema Box:\n    value: int\nbox = record(Box, {'value': 1})\n";
    for (contract, bad) in [
        ("None", "0"),
        ("function", "box"),
        ("record", "None"),
        ("?int", "'bad'"),
    ] {
        let sources = [
            format!("{prefix}def f(value: {contract}):\n    return value\nf({bad})\n"),
            format!("{prefix}def f() -> {contract}:\n    return {bad}\nf()\n"),
            format!("{prefix}value: {contract} = {bad}\n"),
            format!("{prefix}schema P:\n    value: {contract}\nrecord(P, {{'value': {bad}}})\n"),
            format!("{prefix}def f(*args: {contract}):\n    return args\nf()\n"),
            format!("{prefix}def f(**kwargs: {contract}):\n    return kwargs\nf()\n"),
        ];
        for source in sources {
            let error = execute(&source).unwrap_err();
            assert_eq!(error.kind, ErrorKind::ContractError, "{source:?}");
        }
    }
}

#[test]
fn nullable_contracts_check_collected_variadic_containers() {
    let stdout = execute(
        "def collect(*args: ?tuple, **kwargs: ?dict) -> ?tuple:\n    return (args, kwargs)\nprint(collect(None, x=None))\n",
    )
    .unwrap();
    assert_eq!(stdout, "((None,), {'x': None})\n");
}

#[test]
fn function_and_record_contracts_use_exact_value_categories() {
    let prefix = "schema Box via make_box:\n    value: int\ndef script():\n    return 7\ndef identity(value: function) -> function:\n    return value\n";
    let stdout = execute(&format!(
        "{prefix}values = []\nappend = identity(values.append)\nprint((identity(script)(), identity(make_box)(4).value))\nappend(3)\nprint(values)\n"
    ))
    .unwrap();
    assert_eq!(stdout, "(7, 4)\n[3]\n");
    for bad in ["Box", "make_box(1)", "{}"] {
        let error = execute(&format!("{prefix}identity({bad})\n")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ContractError, "{bad:?}");
    }
    for bad in ["None", "{}", "Box", "make_box"] {
        let error = execute(&format!(
            "{prefix}def needs_record(value: record):\n    return value\nneeds_record({bad})\n"
        ))
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ContractError, "{bad:?}");
    }
}

#[test]
fn records_preserve_the_original_function_without_passing_a_receiver() {
    let stdout = execute(
        "schema Callback:\n    callback: function\n    value: int\ndef double(value):\n    return value * 2\nleft = record(Callback, {'callback': double, 'value': 3})\nright = record(Callback, {'callback': double, 'value': 3})\nprint(left == right)\nprint(left.callback == double)\nprint(left.callback(4))\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nTrue\n8\n");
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
        "schema Inner via make_inner:\n    value: int\nschema Outer via make_outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\nprint(read(make_outer(make_inner(9))))\n",
    )
    .unwrap();
    assert_eq!(stdout, "9\n");
    for source in [
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\nrecord(Outer, {'inner': {'value': 9}})\n",
        "schema HasX:\n    x: int\nschema HasY via make_has_y:\n    y: int\ndef read(value: HasX):\n    return value\nread(make_has_y(1))\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ContractError, "{source:?}");
    }
    let stdout = execute(
        "schema HasX:\n    x: int\nschema HasXY via make_has_xy:\n    x: int\n    y: int\ndef read(value: HasX):\n    return value.x\nprint(read(make_has_xy(1, 2)))\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n");
}

#[test]
fn width_contracts_receive_the_same_record_without_replacing_its_schema() {
    let stdout = execute(
        "schema Box1:\n    x: int\n    y: int\nschema Box2:\n    x: int\nschema Box3:\n    y: int\ndef receive(m: Box2):\n    return m\noriginal = record(Box1, {'x': 1, 'y': 2})\nm = receive(original)\nm2: Box3 = m\nprint((m.y, m2.y))\nm.y = 9\nprint(m2.y)\nprint((schema.from_record(m) == Box1, schema.from_record(m2) == Box1, schema.from_record(m) == Box2, schema.from_record(m2) == Box3))\nprint(dict.from_record(m2))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "(2, 2)\n9\n(True, True, False, False)\n{'x': 1, 'y': 9}\n"
    );
}

#[test]
fn nullable_schema_contracts_use_width_and_recursive_order_independent_equality() {
    let stdout = execute(
        "schema Inner:\n    value: int\nschema Wide:\n    value: int\n    extra: str\nschema Left:\n    item: ?Inner\n    count: ?int\nschema Right:\n    count: ?int\n    item: ?Inner\nschema NotNullable:\n    item: Inner\n    count: ?int\nschema TextInner:\n    value: str\nschema Different:\n    item: ?TextInner\n    count: ?int\nvalue = record(Left, {'item': record(Wide, {'value': 1, 'extra': 'ok'}), 'count': None})\nempty = record(Left, {'item': None, 'count': 1})\nprint((value.item.value, value.count, empty.item))\nprint((Left == Right, Left == NotNullable, Left == Different))\ndef declare():\n    schema Repeated:\n        item: ?Inner\n    return Repeated\nprint(declare() == declare())\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, None, None)\n(True, False, False)\nTrue\n");
    let error = execute(
        "schema Inner:\n    value: int\nschema Wrong:\n    value: str\nschema Outer:\n    inner: ?Inner\nrecord(Outer, {'inner': record(Wrong, {'value': 'bad'})})\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ContractError);
}

#[test]
fn nullable_schema_redeclaration_reads_the_previous_schema_before_commit() {
    let stdout = execute(
        "schema Box:\n    value: int\nold = Box\nschema Box:\n    previous: ?Box\nfirst = record(old, {'value': 1})\ncurrent = record(Box, {'previous': first})\nprint(current)\nprint(Box)\nprint(old == Box)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "record(previous=record(value=1))\nschema(previous: ?schema(value: int))\nFalse\n"
    );
}

#[test]
fn repeated_declarations_match_manual_layers_and_keep_factory_captures() {
    let stdout = execute(
        "schema Box via make_box:\n    pass\nschemas = [Box]\nfactories = [make_box]\nfor i in range(3):\n    schema Box via make_box:\n        d: Box\n    schemas.append(Box)\n    factories.append(make_box)\nschema S0:\n    pass\nschema S1:\n    d: S0\nschema S2:\n    d: S1\nschema S3:\n    d: S2\nmatches = (schemas[0] == S0, schemas[1] == S1, schemas[2] == S2, schemas[3] == S3)\nBox = None\nmake_box = None\nr0 = factories[0]()\nr1 = factories[1](r0)\nr2 = factories[2](r1)\nr3 = factories[3](r2)\nprint(matches)\nprint((schema.from_record(r0) == S0, schema.from_record(r1) == S1, schema.from_record(r2) == S2, schema.from_record(r3) == S3))\nprint(r3)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "(True, True, True, True)\n(True, True, True, True)\nrecord(d=record(d=record(d=record())))\n"
    );
}

#[test]
fn nullable_fields_remain_required_without_an_explicit_factory_default() {
    let stdout = execute(
        "schema Optional via make_optional:\n    value: ?int\nprint(make_optional(None).value)\nprint(make_optional(2).value)\nschema Default via make_default:\n    value: ?int = 5\nprint(make_default().value, make_default(None).value)\n",
    )
    .unwrap();
    assert_eq!(stdout, "None\n2\n5 None\n");
    let error = execute("schema Optional via make_optional:\n    value: ?int\nmake_optional()\n")
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ArityError);
    let error = execute("schema Optional:\n    value: ?int\nrecord(Optional, {})\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ContractError);
}

#[test]
fn schema_and_record_equality_are_structural_and_order_independent() {
    let stdout = execute(
        "schema First via make_first:\n    x: int\n    y: str\nschema Second via make_second:\n    y: str\n    x: int\nprint(First == Second)\nprint(make_first(x=1, y='a') == make_second(y='a', x=1))\nprint(make_first(1, 'a') == {'x': 1, 'y': 'a'})\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nTrue\nFalse\n");
}

#[test]
fn records_have_cycle_safe_rendering_and_equality() {
    let stdout = execute(
        "schema Node via make_node:\n    next\nfirst = make_node(None)\nsecond = make_node(None)\nfirst.next = first\nsecond.next = second\nprint(first)\nprint(first == second)\n",
    )
    .unwrap();
    assert_eq!(stdout, "record(next=record(...))\nTrue\n");
}

#[test]
fn record_is_exact_and_dict_from_record_is_a_shallow_copy() {
    let stdout = execute(
        "schema Bag:\n    content\noriginal = record(Bag, {'content': [1]})\ncopied = dict.from_record(original)\ncopied['content'][0] = 2\nroundtrip = record(Bag, copied)\nprint((original.content, copied, roundtrip == original))\n",
    )
    .unwrap();
    assert_eq!(stdout, "([2], {'content': [2]}, True)\n");
    for (source, kind) in [
        (
            "schema P:\n    x: int\nrecord(P, {})\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nrecord(P, {'x': 1, 'z': 2})\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nrecord(P, {'x': 'bad'})\n",
            ErrorKind::ContractError,
        ),
        (
            "schema P:\n    x: int\nrecord(P, [1])\n",
            ErrorKind::TypeError,
        ),
        ("dict.from_record({'x': 1})\n", ErrorKind::TypeError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
}

#[test]
fn via_and_handwritten_record_factories_share_public_call_semantics() {
    let prefix = "events = []\ndef mark(value):\n    events.append(value)\n    return value\nschema Box via make_box:\n    a: int\n    b: int = mark(1)\nprint(events)\nschema Manual:\n    a: int\n    b: int\ndef make_manual(a, b=mark(2)):\n    return record(Manual, {'a': a, 'b': b})\nprint(events)\n";
    let stdout = execute(&format!(
        "{prefix}print((make_box(3), make_manual(4)))\nprint((make_box(a=5, b=6), make_manual(a=7, b=8)))\nprint((make_box(9, b=10), make_manual(11, b=12)))\nprint((Box == Manual, make_box(1, 7) == make_manual(1, 7)))\nprint(events)\n"
    ))
    .unwrap();
    assert_eq!(
        stdout,
        "[1]\n[1, 2]\n(record(a=3, b=1), record(a=4, b=2))\n(record(a=5, b=6), record(a=7, b=8))\n(record(a=9, b=10), record(a=11, b=12))\n(True, True)\n[1, 2]\n"
    );
    for (call, kind) in [
        ("make_box()", ErrorKind::ArityError),
        ("make_manual()", ErrorKind::ArityError),
        ("make_box(1, a=2)", ErrorKind::ArityError),
        ("make_manual(1, a=2)", ErrorKind::ArityError),
        ("make_box('bad')", ErrorKind::ContractError),
        ("make_manual('bad')", ErrorKind::ContractError),
    ] {
        let error = execute(&format!("{prefix}{call}\n")).unwrap_err();
        assert_eq!(error.kind, kind, "{call:?}");
    }
}

#[test]
fn via_factories_use_ordinary_binding_defaults_and_empty_schemas() {
    let stdout = execute(
        "schema Box via make_box:\n    a: int\n    b: int = 2\nprint(make_box(1))\nprint(make_box(1, 4))\nprint(make_box(a=5, b=6))\nprint(make_box(7, b=8))\nprint(make_box(*[9], **{'b': 10}))\nschema Empty via make_empty:\n    pass\nprint(make_empty())\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "record(a=1, b=2)\nrecord(a=1, b=4)\nrecord(a=5, b=6)\nrecord(a=7, b=8)\nrecord(a=9, b=10)\nrecord()\n"
    );
}

#[test]
fn via_defaults_evaluate_once_in_order_and_share_only_within_one_declaration() {
    let stdout = execute(
        "events = []\ndef mark(value):\n    events.append(value)\n    return value\ndef declare():\n    schema Box via make_box:\n        first = mark([1])\n        second = mark(2)\n    return make_box\nfirst_factory = declare()\nprint(events)\nfirst = first_factory()\nsecond = first_factory()\nprint(events)\nfirst.first.append(3)\nprint(second.first)\nsecond_factory = declare()\nprint(events)\nprint(second_factory().first)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "[[1], 2]\n[[1], 2]\n[1, 3]\n[[1, 3], 2, [1], 2]\n[1]\n"
    );
}

#[test]
fn via_declaration_capture_survives_rebinding_loops_conditions_and_scope_exit() {
    let stdout = execute(
        "schema Box via make_box:\n    value = 'module'\noriginal = make_box\nfactories = []\nfor i in range(3):\n    schema Box via make_box:\n        value = i\n    factories.append(make_box)\nBox = None\nprint([factory().value for factory in factories])\nprint(original().value)\nconditional = []\nfor i in range(2):\n    if i == 0:\n        schema Branch via build:\n            value = i\n    else:\n        schema Branch via build:\n            value = i\n    conditional.append(build)\nBranch = None\nprint([factory().value for factory in conditional])\ndef make(value):\n    schema Local via build:\n        value: int = value\n    return build\nfirst = make(10)\nsecond = make(20)\nprint(first().value, second().value)\n",
    )
    .unwrap();
    assert_eq!(stdout, "[0, 1, 2]\nmodule\n[0, 1]\n10 20\n");
}

#[test]
fn via_defaults_follow_existing_first_and_repeat_lexical_binding_rules() {
    let stdout = execute(
        "def cycle():\n    Box = 'schema seed'\n    make_box = 'factory seed'\n    schema Box via make_box:\n        a = Box\n        b = make_box\n    first = make_box()\n    schema Box via make_box:\n        a = Box\n        b = make_box\n    second = make_box()\n    return first, second\nfirst, second = cycle()\nprint(first.a, first.b)\nprint(schema.from_record(first) == second.a)\nprint(second.b().a)\n",
    )
    .unwrap();
    assert_eq!(stdout, "schema seed factory seed\nTrue\nschema seed\n");
    for name in ["Box", "make_box"] {
        let source = format!(
            "def make():\n    schema Box via make_box:\n        value = {name}\n    return make_box\nmake()\n"
        );
        let error = execute(&source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::NameError, "{source:?}");
    }
}

#[test]
fn via_default_failure_precedes_both_public_name_commits() {
    let stdout = execute(
        "Box = 'old schema'\nmake_box = 'old factory'\nevents = []\ndef fail(value):\n    events.append(value)\n    raise 'stop'\ntry:\n    schema Box via make_box:\n        value = fail(1)\nexcept raise_error:\n    pass\nprint(Box, make_box, events)\n",
    )
    .unwrap();
    assert_eq!(stdout, "old schema old factory [1]\n");
}

#[test]
fn via_factory_labels_errors_and_schema_calls_keep_their_boundaries() {
    let stdout = execute(
        "schema Reserved via make_reserved:\n    int\n    print\n    record = 3\nvalue = make_reserved(int=1, print=2)\nprint((value.int, value.print, value.record))\nexpanded = make_reserved(*[4], **{'print': 5})\nprint((expanded.int, expanded.print, expanded.record))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, 2, 3)\n(4, 5, 3)\n");
    for (call, kind) in [
        ("make_p()", ErrorKind::ArityError),
        ("make_p(1, 2, 3)", ErrorKind::ArityError),
        ("make_p(x=1, z=2)", ErrorKind::ArityError),
        ("make_p(1, x=2)", ErrorKind::ArityError),
        ("make_p('bad')", ErrorKind::ContractError),
    ] {
        let source = format!("schema P via make_p:\n    x: int\n    y: int = 2\n{call}\n");
        let error = execute(&source).unwrap_err();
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
        "schema P via make_p:\n    x: int\nrecord(P, {})\n",
        "schema P via make_p:\n    x: int\nrecord(P, {'x': 1, 'y': 2})\n",
        "schema P via make_p:\n    x: int\nrecord(P, {'x': 'bad'})\n",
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
        "def make(n):\n    schema Box via make_box:\n        value: int\n    def read(box: Box) -> int:\n        return box.value\n    return read(make_box(n))\nprint((make(1), make(1)))\n",
    )
    .unwrap();
    assert_eq!(stdout, "(1, 1)\n");
}

#[test]
fn invalid_schema_and_annotation_syntax_is_rejected_without_leaks() {
    for source in [
        "schema P(Base):\n    x\n",
        "schema P via P:\n    x\n",
        "schema P via:\n    x\n",
        "schema P via make_p:\n    x: int = 1\n    y: int\n",
        "schema P:\n    x = 1\n",
        "schema P:\n    x: int = 1\n",
        "schema P via make_p:\n    def method():\n        pass\n",
        "schema P via make_p:\n    x\n    x: int\n",
        "x: int\n",
        "def f(value: 123):\n    return value\n",
        "def f(value: ?123):\n    return value\n",
        "def f(value: ??int):\n    return value\n",
        "def f(*args: ?any):\n    return args\n",
        "def f(**kwargs: ?None):\n    return kwargs\n",
        "def f() -> ??int:\n    return 1\n",
        "schema P:\n    x: ??int\n",
        "x: ?None = None\n",
        "print(any(1))\n",
        "print(function)\n",
        "record = 1\n",
        "function = None\n",
        "def function():\n    pass\n",
        "schema function:\n    pass\n",
        "def f(function):\n    return function\n",
        "int = 1\n",
        "schema P via make_p:\n    __hidden\n",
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
fn schema_values_are_not_callable_and_wrap_names_are_released() {
    let error = execute("schema Point:\n    value: int\nPoint(1)\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);
    let stdout = execute(
        "def wrap(value):\n    return value + 1\ndef unwrap(value):\n    return value * 2\nprint(wrap(2), unwrap(3))\nwrap = 5\nunwrap = 6\nprint(wrap + unwrap)\n",
    )
    .unwrap();
    assert_eq!(stdout, "3 6\n11\n");
}

#[test]
fn function_definitions_freeze_schema_contracts_before_later_rebinding() {
    let stdout = execute(
        "schema Box:\n    x: int\noriginal = record(Box, {'x': 1})\ndef read(value: Box) -> int:\n    return value.x\nschema Box:\n    x: str\nprint(read(original))\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n");
    let error = execute(
        "schema Box:\n    x: int\ndef read(value: Box) -> int:\n    return value.x\nschema Box:\n    x: str\nread(record(Box, {'x': 'new'}))\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ContractError);
}

#[test]
fn collection_between_every_slice_preserves_records_schemas_and_contract_jobs() {
    let source = "schema Inner via make_inner:\n    value: ?int\nschema Outer via make_outer:\n    inner: ?Inner\ndef read(value: ?Outer) -> ?int:\n    if value == None:\n        return None\n    return value.inner.value\ndef forward(value: ?Outer) -> ?Outer:\n    return value\noriginal = make_outer(make_inner(7))\ncopied = record(Outer, dict.from_record(original))\nprint((read(forward(copied)), copied == original, read(None), Outer))\n";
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
        "(7, True, None, schema(inner: ?schema(value: ?int)))\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposal_during_construction_record_and_member_write_releases_everything() {
    let source = "schema Inner via make_inner:\n    value: int\nschema Outer via make_outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\noriginal = make_outer(make_inner(7))\ncopied = record(Outer, dict.from_record(original))\ncopied.inner.value = 9\nprint(read(copied))\n";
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
fn via_value_cells_survive_collection_and_abort_at_every_slice() {
    let source = "events = []\ndef mark(value):\n    events.append(value)\n    return value\nschema Box via make_box:\n    first: int = mark(1)\n    second = mark([2])\nvalue = make_box()\nprint((value.first, value.second, events))\n";
    let expected = "(1, [2], [1, [2]])\n";
    assert_eq!(execute(source).unwrap(), expected);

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
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), expected);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

    for steps in 0..256 {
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
fn via_factory_has_exact_work_and_live_heap_boundaries() {
    let source = "events = []\ndef mark(value):\n    events.append(value)\n    return value\nschema Box via make_box:\n    first: int = mark(1)\n    second = mark([2])\nvalue = make_box()\nprint((value.first, value.second, events))\n";
    let (_, required) = execute_with_limits(source, limits()).unwrap();
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let (stdout, accepted) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "(1, [2], [1, [2]])\n");
    assert_eq!(accepted, required);

    let mut low = 0;
    let mut high = ResourceLimits::default().max_live_heap_bytes;
    while low < high {
        let middle = low + (high - low) / 2;
        let result = execute_with_limits(
            source,
            ResourceLimits {
                max_live_heap_bytes: middle,
                ..limits()
            },
        );
        if result.is_ok() {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_live_heap_bytes: low - 1,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
    execute_with_limits(
        source,
        ResourceLimits {
            max_live_heap_bytes: low,
            ..limits()
        },
    )
    .unwrap();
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
        "schema Inner via make_inner:\n    value: int\nschema Outer via make_outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\nprint(read(make_outer(make_inner(7))))\n",
        "schema Bag:\n    content\noriginal = record(Bag, {'content': [1]})\ncopied = record(Bag, dict.from_record(original))\nprint(copied == original)\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\n    items\noriginal = record(Outer, {'inner': record(Inner, {'value': 7}), 'items': [1]})\ncopied = dict.from_record(original)\nextracted = schema.from_record(original)\nrebuilt = record(extracted, copied)\nprint(rebuilt == original)\n",
        "schema Node via make_node:\n    next\nfirst = make_node(None)\nsecond = make_node(None)\nfirst.next = first\nsecond.next = second\nprint(first == second)\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: ?Inner\ndef read(value: ?Outer) -> ?int:\n    if value == None:\n        return None\n    return value.inner.value\nprint(read(record(Outer, {'inner': record(Inner, {'value': 7})})))\n",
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
        "schema P via make_p:\n    x: int\np = make_p(1)\np.x = 2\nprint(p)\n",
        "schema Inner via make_inner:\n    value: int\nschema Outer via make_outer:\n    inner: Inner\ndef read(value: Outer) -> int:\n    return value.inner.value\nprint(read(make_outer(make_inner(7))))\n",
        "schema Bag:\n    content\noriginal = record(Bag, {'content': [1]})\ncopied = record(Bag, dict.from_record(original))\nprint(copied == original)\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: Inner\n    items\noriginal = record(Outer, {'inner': record(Inner, {'value': 7}), 'items': [1]})\ncopied = dict.from_record(original)\nextracted = schema.from_record(original)\nrebuilt = record(extracted, copied)\nprint(rebuilt == original)\n",
        "schema Inner:\n    value: int\nschema Outer:\n    inner: ?Inner\nprint(Outer)\n",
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
