use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> Result<String, Error> {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let route = kernel.route(&[root])?;
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    let result = vm.run(&program, &mut meter);
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    result.map(|()| stdout)
}

fn error(source: &str) -> Error {
    execute(source).unwrap_err()
}

#[test]
fn factory_argument_errors_use_ordinary_diagnostics() {
    for (call, expected) in [
        ("make_p()", "missing required argument"),
        ("make_p(1, 2)", "too many positional arguments"),
        ("make_p(x=1, z=2)", "unexpected keyword argument"),
        ("make_p(1, x=2)", "argument was bound more than once"),
    ] {
        let error = error(&format!("schema P via make_p:\n    x: int\n{call}\n"));
        assert_eq!(error.kind, ErrorKind::ArityError);
        assert_eq!(error.text(), expected);
    }
}

#[test]
fn record_labels_degrade_to_anonymous_after_uncertain_merge() {
    let error = error(
        "schema Inner:\n    n: int\nschema P:\n    inner: Inner\nschema Q:\n    inner: Inner\nS = P\nif True:\n    S = Q\nrecord(S, {'inner': {'n': 1}})\n",
    );
    assert_eq!(error.text(), "field inner: expected {n: int}, got dict");
}

#[test]
fn field_contract_labels_follow_expression_provenance() {
    let direct = error(
        "schema Inner:\n    n: int\nschema Outer:\n    inner: Inner\nrecord(Outer, {'inner': {'n': 1}})\n",
    );
    assert_eq!(
        direct.text(),
        "field inner: expected Inner {n: int}, got dict"
    );
    let parameter = error(
        "schema Inner via make_inner:\n    n: int\nschema Outer via make_outer:\n    inner: Inner\ndef update(o: Outer):\n    o.inner = {'n': 1}\nupdate(make_outer(make_inner(1)))\n",
    );
    assert_eq!(parameter.text(), "field inner: expected {n: int}, got dict");
}

#[test]
fn record_attribute_labels_follow_bindings_not_heap_names() {
    let direct = error("schema Point via make_point:\n    x: int\np = make_point(1)\nprint(p.y)\n");
    assert_eq!(direct.text(), "record {x: int} has no field 'y'");
    let annotated = error(
        "schema T via make_t:\n    x: int\ndef make():\n    return make_t(1)\nr: T = make()\nprint(r.y)\n",
    );
    assert_eq!(annotated.text(), "record T {x: int} has no field 'y'");
    let unlabeled = error(
        "schema T via make_t:\n    x: int\ndef make():\n    return make_t(1)\nr = make()\nprint(r.y)\n",
    );
    assert_eq!(unlabeled.text(), "record {x: int} has no field 'y'");
}

#[test]
fn width_contract_receivers_use_only_the_label_written_at_receipt() {
    let prefix = "schema Box1:\n    x: int\n    y: int\nschema Box2:\n    x: int\nschema Box3:\n    y: int\n";
    let unlabeled = error(&format!(
        "{prefix}def receive(m):\n    return m\nm = receive(record(Box1, {{'x': 1, 'y': 2}}))\nm.missing\n"
    ));
    assert_eq!(
        unlabeled.text(),
        "record {x: int, y: int} has no field 'missing'"
    );
    let assigned = error(&format!(
        "{prefix}m2: Box3 = record(Box1, {{'x': 1, 'y': 2}})\nm2.missing\n"
    ));
    assert_eq!(
        assigned.text(),
        "record Box3 {x: int, y: int} has no field 'missing'"
    );
    let parameter = error(&format!(
        "{prefix}def receive(m: Box2):\n    m.missing\nreceive(record(Box1, {{'x': 1, 'y': 2}}))\n"
    ));
    assert_eq!(
        parameter.text(),
        "record Box2 {x: int, y: int} has no field 'missing'"
    );
}

#[test]
fn parameter_and_return_diagnostics_name_the_responsible_contract() {
    let parameter = error(
        "schema Point via make_point:\n    x: int\ndef get_x(p: Point) -> int:\n    return p.x\nget_x({'x': 1})\n",
    );
    assert_eq!(
        parameter.text(),
        "argument p of get_x: expected Point {x: int}, got dict"
    );
    let returned = error("def bad() -> int:\n    return 'oops'\nbad()\n");
    assert_eq!(
        returned.text(),
        "return value of bad: expected int, got str"
    );
    let assignment = error("schema P via make_p:\n    x: int\nvalue: P = {'x': 1}\n");
    assert_eq!(
        assignment.text(),
        "annotated assignment: expected P {x: int}, got dict"
    );
}

#[test]
fn none_and_nullable_atom_diagnostics_use_the_public_contract_spelling() {
    let none = error("def f(value: None):\n    return value\nf(1)\n");
    assert_eq!(none.text(), "argument value of f: expected None, got int");
    let nullable = error("def f(value: ?int):\n    return value\nf('bad')\n");
    assert_eq!(
        nullable.text(),
        "argument value of f: expected ?int, got str"
    );
}

#[test]
fn nullable_schema_diagnostics_prefix_contracts_without_changing_record_labels() {
    let parameter = error(
        "schema Box via make_box:\n    x: int\ndef read(value: ?Box):\n    return value\nread('bad')\n",
    );
    assert_eq!(
        parameter.text(),
        "argument value of read: expected ?Box {x: int}, got str"
    );
    let returned = error("schema Box:\n    x: int\ndef bad() -> ?Box:\n    return 'bad'\nbad()\n");
    assert_eq!(
        returned.text(),
        "return value of bad: expected ?Box {x: int}, got str"
    );
    let assignment = error("schema Box:\n    x: int\nvalue: ?Box = {'x': 1}\n");
    assert_eq!(
        assignment.text(),
        "annotated assignment: expected ?Box {x: int}, got dict"
    );
    let field = error(
        "schema Box:\n    x: int\nschema Outer:\n    inner: ?Box\nrecord(Outer, {'inner': 1})\n",
    );
    assert_eq!(field.text(), "field inner: expected ?Box {x: int}, got int");
    let attribute =
        error("schema Box via make_box:\n    x: int\nvalue: ?Box = make_box(1)\nvalue.missing\n");
    assert_eq!(
        attribute.text(),
        "record Box {x: int} has no field 'missing'"
    );
}

#[test]
fn global_writes_propagate_and_clear_labels_in_the_global_environment() {
    let propagated = error(
        "schema Box:\n    old: int\nschema Other via make_other:\n    value: int\nother: Other = make_other(1)\ndef change():\n    global Box\n    Box = other\n    Box.missing\nchange()\n",
    );
    assert_eq!(
        propagated.text(),
        "record Other {value: int} has no field 'missing'"
    );
    let cleared = error(
        "schema Box:\n    old: int\nschema Other via make_other:\n    value: int\nother = make_other(1)\ndef change():\n    global Box\n    Box = other\n    Box.missing\nchange()\n",
    );
    assert_eq!(cleared.text(), "record {value: int} has no field 'missing'");
    let converted = error(
        "schema Inner:\n    value: int\nschema Box:\n    old: Inner\nschema Other:\n    inner: Inner\ndef change():\n    global Box\n    Box = Other\n    record(Box, {'inner': {}})\nchange()\n",
    );
    assert_eq!(
        converted.text(),
        "field inner: expected Inner {value: int}, got dict"
    );
    let merged = error(
        "schema Box via make_box:\n    value: int\nschema Other via make_other:\n    value: int\nboxed: Box = make_box(1)\nother: Other = make_other(2)\ndef change(flag):\n    global Box\n    Box = boxed\n    if flag:\n        Box = other\n    Box.missing\nchange(False)\n",
    );
    assert_eq!(merged.text(), "record {value: int} has no field 'missing'");
}

#[test]
fn branches_keep_only_identical_labels() {
    let merged = error(
        "schema P via make_p:\n    x: int\nschema Q via make_q:\n    x: int\np = make_p(1)\nif True:\n    p = make_q(2)\nprint(p.z)\n",
    );
    assert_eq!(merged.text(), "record {x: int} has no field 'z'");
    let same = error(
        "schema P via make_p:\n    x: int\np: P = make_p(1)\nif True:\n    p: P = make_p(2)\nelse:\n    p: P = make_p(3)\nprint(p.z)\n",
    );
    assert_eq!(same.text(), "record P {x: int} has no field 'z'");
}

#[test]
fn loops_clear_labels_at_the_head_and_for_targets() {
    let while_head = error(
        "schema P via make_p:\n    keep: bool\nschema Q via make_q:\n    x: int\np = make_p(True)\nwhile p.keep:\n    p = make_q(1)\n",
    );
    assert_eq!(while_head.text(), "record {x: int} has no field 'keep'");
    let for_target = error(
        "schema P via make_p:\n    x: int\nschema Q via make_q:\n    x: int\np = make_p(1)\nfor p in [make_q(2)]:\n    pass\nprint(p.z)\n",
    );
    assert_eq!(for_target.text(), "record {x: int} has no field 'z'");
}

#[test]
fn record_uses_known_labels_without_losing_them_to_later_expansion() {
    let prefix = "schema Inner:\n    n: int\nschema Outer:\n    inner: Inner\n";
    for call in [
        "record(Outer, {'inner': {'n': 1}})",
        "record(Outer, *[], **{'data': {'inner': {'n': 1}}})",
    ] {
        let error = error(&format!("{prefix}{call}\n"));
        assert_eq!(
            error.text(),
            "field inner: expected Inner {n: int}, got dict"
        );
    }
    let expanded = error(&format!(
        "{prefix}record(*[Outer, {{'inner': {{'n': 1}}}}])\n"
    ));
    assert_eq!(expanded.text(), "field inner: expected {n: int}, got dict");
}

#[test]
fn via_factory_contract_diagnostics_use_declaration_line_and_local_labels() {
    let error = error(
        "schema Inner via make_inner:\n    n: int\nschema Outer via make_outer:\n    inner: Inner\nschema WrongInner:\n    n: str\nvalue = record(WrongInner, {'n': 'bad'})\nmake_outer(value)\n",
    );
    assert_eq!(
        error.text(),
        "field inner: expected Inner {n: int}, got record"
    );
    assert!(
        error
            .frames
            .iter()
            .any(|frame| frame.function == "make_outer" && frame.line == Some(3))
    );
}

#[test]
fn schema_closure_labels_remain_available_in_nested_functions() {
    let error = error(
        "def factory():\n    schema Counter via make_counter:\n        n: int\n    def step(c: Counter):\n        return c.missing\n    return (make_counter, step)\npair = factory()\nstep = pair[1]\nstep(pair[0](1))\n",
    );
    assert_eq!(
        error.text(),
        "record Counter {n: int} has no field 'missing'"
    );
}

#[test]
fn dynamic_diagnostics_do_not_change_error_kinds_or_cleanup() {
    for source in [
        "schema P via make_p:\n    x: int\nmake_p('bad')\n",
        "schema P via make_p:\n    x: int\np = make_p(1)\np.y\n",
        "def f() -> int:\n    return 'x'\nf()\n",
    ] {
        let error = error(source);
        assert!(matches!(
            error.kind,
            ErrorKind::ContractError | ErrorKind::AttributeError
        ));
        assert!(!error.text().is_empty());
    }
}
