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
fn constructor_errors_use_schema_labels_and_field_names() {
    for (call, expected) in [
        ("P()", "P() missing field(s): x"),
        ("P(1, 2)", "P() takes 1 positional argument(s), got 2"),
        ("P(x=1, z=2)", "P() got unexpected field 'z'"),
        ("P(1, x=2)", "P() got multiple values for field 'x'"),
    ] {
        let error = error(&format!("schema P:\n    x: int\n{call}\n"));
        assert_eq!(error.kind, ErrorKind::ContractError);
        assert_eq!(error.text(), expected);
    }
}

#[test]
fn constructor_labels_degrade_to_anonymous_after_uncertain_merge() {
    let error =
        error("schema P:\n    x: int\nschema Q:\n    x: int\nS = P\nif True:\n    S = Q\nS()\n");
    assert_eq!(error.text(), "schema() missing field(s): x");
}

#[test]
fn field_contract_labels_follow_expression_provenance() {
    let direct = error(
        "schema Inner:\n    n: int\nschema Outer:\n    inner: Inner\no = Outer(Inner(1))\no.inner = {'n': 1}\n",
    );
    assert_eq!(
        direct.text(),
        "field inner: expected Inner {n: int}, got dict"
    );
    let parameter = error(
        "schema Inner:\n    n: int\nschema Outer:\n    inner: Inner\ndef update(o: Outer):\n    o.inner = {'n': 1}\nupdate(Outer(Inner(1)))\n",
    );
    assert_eq!(parameter.text(), "field inner: expected {n: int}, got dict");
}

#[test]
fn record_attribute_labels_follow_bindings_not_heap_names() {
    let direct = error("schema Point:\n    x: int\np = Point(1)\nprint(p.y)\n");
    assert_eq!(direct.text(), "record Point {x: int} has no field 'y'");
    let annotated =
        error("schema T:\n    x: int\ndef make():\n    return T(1)\nr: T = make()\nprint(r.y)\n");
    assert_eq!(annotated.text(), "record T {x: int} has no field 'y'");
    let unlabeled =
        error("schema T:\n    x: int\ndef make():\n    return T(1)\nr = make()\nprint(r.y)\n");
    assert_eq!(unlabeled.text(), "record {x: int} has no field 'y'");
}

#[test]
fn parameter_and_return_diagnostics_name_the_responsible_contract() {
    let parameter = error(
        "schema Point:\n    x: int\ndef get_x(p: Point) -> int:\n    return p.x\nget_x({'x': 1})\n",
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
    let assignment = error("schema P:\n    x: int\nvalue: P = {'x': 1}\n");
    assert_eq!(
        assignment.text(),
        "annotated assignment: expected P {x: int}, got dict"
    );
}

#[test]
fn branches_keep_only_identical_labels() {
    let merged = error(
        "schema P:\n    x: int\nschema Q:\n    x: int\np = P(1)\nif True:\n    p = Q(2)\nprint(p.z)\n",
    );
    assert_eq!(merged.text(), "record {x: int} has no field 'z'");
    let same = error(
        "schema P:\n    x: int\np = P(1)\nif True:\n    p = P(2)\nelse:\n    p = P(3)\nprint(p.z)\n",
    );
    assert_eq!(same.text(), "record P {x: int} has no field 'z'");
}

#[test]
fn loops_clear_labels_at_the_head_and_for_targets() {
    let while_head = error(
        "schema P:\n    keep: bool\nschema Q:\n    x: int\np = P(True)\nwhile p.keep:\n    p = Q(1)\n",
    );
    assert_eq!(while_head.text(), "record {x: int} has no field 'keep'");
    let for_target = error(
        "schema P:\n    x: int\nschema Q:\n    x: int\np = P(1)\nfor p in [Q(2)]:\n    pass\nprint(p.z)\n",
    );
    assert_eq!(for_target.text(), "record {x: int} has no field 'z'");
}

#[test]
fn wrap_uses_schema_field_labels() {
    let wrapped = error("schema P:\n    x: int\nwrap(P, {'x': 'bad'})\n");
    assert_eq!(wrapped.text(), "field x: expected int, got str");
    let nested = error(
        "schema Inner:\n    n: int\nschema Outer:\n    inner: Inner\nwrap(Outer, {'inner': {'n': 1}})\n",
    );
    assert_eq!(
        nested.text(),
        "field inner: expected Inner {n: int}, got dict"
    );
}

#[test]
fn via_factory_contract_diagnostics_use_declaration_line_and_local_labels() {
    let error = error(
        "schema Inner:\n    n: int\nschema Outer via make_outer:\n    inner: Inner\nschema WrongInner:\n    n: str\nvalue = WrongInner('bad')\nmake_outer(value)\n",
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
        "def factory():\n    schema Counter:\n        n: int\n    def step(c: Counter):\n        return c.missing\n    return (Counter, step)\npair = factory()\nstep = pair[1]\nstep(pair[0](1))\n",
    );
    assert_eq!(
        error.text(),
        "record Counter {n: int} has no field 'missing'"
    );
}

#[test]
fn dynamic_diagnostics_do_not_change_error_kinds_or_cleanup() {
    for source in [
        "schema P:\n    x: int\nP()\n",
        "schema P:\n    x: int\np = P(1)\np.y\n",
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
