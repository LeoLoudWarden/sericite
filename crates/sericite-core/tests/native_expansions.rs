use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::isa::{Instruction, NativeFunction};
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(source, None).map(|(stdout, _)| stdout)
}

fn execute_with_limits(source: &str, max_work: Option<u64>) -> Result<(String, u64), Error> {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work,
        ..ResourceLimits::default()
    });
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
fn reported_native_expansions_and_void_side_effects_work() {
    let stdout = execute(
        "write_file(*['/star.txt', 'sequence'])\nresult = write_file(**{'path': '/mapping.txt', 'text': 'mapping'})\nprint(result)\nprint(read_file('/star.txt'), read_file('/mapping.txt'))\nprint(int(*['42']))\nprint(str(**{'value': 42}))\nsource = \"print('expanded vm')\"\nopts = {'buffer_output': True}\nchild = VM(*[source], **opts)\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "None\nsequence mapping\n42\n42\nexpanded vm\n");
}

#[test]
fn empty_multiple_and_mixed_expansions_cover_constructors_len_range_and_dict() {
    let stdout = execute(
        "print(int(*[]), float(**{}), bool(*[]))\nprint(str(*[]), list(**{}), tuple(*[]), dict(**{}))\nprint(int(*[], **{}), str(**{}, *[]))\nprint(len(*[[1, 2]]), len(*['绢🙂']))\nprint(len(*[], *[[1]]), len(*[[1]], **{}))\nprint(range(*[4]))\nprint(range(*[4], **{}))\nprint(range(*[2], stop=6, **{'step': 2}))\nprint(range(*[2, 6], **{'step': 2}))\nprint(range(*[1], *[5], 2))\nprint(dict(*[{'a': 1, 'b': 1}], **{'a': 2}, c=3, **{'d': 4}))\nprint(dict(**{'not-an-identifier': 7}))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "0 0.0 False\n [] () {}\n0 \n2 2\n1 1\n[0, 1, 2, 3]\n[0, 1, 2, 3]\n[2, 4]\n[2, 4]\n[1, 3]\n{'a': 2, 'b': 1, 'c': 3, 'd': 4}\n{'not-an-identifier': 7}\n"
    );
}

#[test]
fn qualified_native_calls_share_expanded_argument_binding() {
    let stdout = execute(
        "print(tuple.from_float(*[1.0], **{}))\nprint(tuple.from_float(**{'value': -0.0}))\nprint(tuple.from_float(*[], value=1.5))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "(0, 1023, 0)\n(1, 0, 0)\n(0, 1023, 2251799813685248)\n"
    );
}

#[test]
fn new_constructors_match_their_sugar_forms() {
    let stdout = execute(
        "schema Point:\n    x: int\nprint((bool.new() == bool(), bool.new(0) == bool(0), bool.new('x') == bool('x')))\nprint((int.new() == int(), int.new(2) == int(2), int.new(2.9) == int(2.9), int.new(True) == int(True), int.new('42') == int('42')))\nprint((float.new() == float(), float.new(2) == float(2), float.new(2.5) == float(2.5), float.new(True) == float(True), float.new('2.5') == float('2.5')))\nprint((str.new() == str(), str.new(42) == str(42), str.new([1, 'a']) == str([1, 'a'])))\nprint((list.new() == list(), list.new([1]) == list([1]), list.new((1, 2)) == list((1, 2)), list.new('ab') == list('ab'), list.new({'a': 1}) == list({'a': 1})))\nprint((tuple.new() == tuple(), tuple.new([1]) == tuple([1]), tuple.new((1, 2)) == tuple((1, 2)), tuple.new('ab') == tuple('ab'), tuple.new({'a': 1}) == tuple({'a': 1})))\nprint((dict.new() == dict(), dict.new({'a': 1}) == dict({'a': 1}), dict.new([('a', 1)]) == dict([('a', 1)]), dict.new((['a', 1],)) == dict((['a', 1],)), dict.new(a=1) == dict(a=1), dict.new({'a': 1}, a=2) == dict({'a': 1}, a=2)))\nprint(record.new(Point, {'x': 1}) == record(Point, {'x': 1}), record.new(Point, {'x': 1}).x)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "(True, True, True)\n(True, True, True, True, True)\n(True, True, True, True, True)\n(True, True, True)\n(True, True, True, True, True)\n(True, True, True, True, True)\n(True, True, True, True, True, True)\nTrue 1\n"
    );
}

#[test]
fn new_constructors_share_keyword_expanded_and_statement_call_paths() {
    let stdout = execute(
        "schema Point:\n    x: int\nprint(int.new(value='42'))\nprint(str.new(**{'value': 42}))\nprint(int.new(*['43'], **{}))\nprint(dict.new(*[{'a': 1}], **{'a': 2}, b=3))\nprint(dict.new(**{'not-an-identifier': 7}))\nprint((record.new(schema=Point, data={'x': 2}).x, record.new(*[Point, {'x': 3}]).x, record.new(**{'schema': Point, 'data': {'x': 4}}).x))\nprint(int.new() else 1)\nint.new(); dict.new(a=1); record.new(Point, {'x': 5})\nprint('done')\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "42\n42\n43\n{'a': 2, 'b': 3}\n{'not-an-identifier': 7}\n(2, 3, 4)\n0\ndone\n"
    );
}

#[test]
fn vm_and_vfs_new_constructors_preserve_handle_behavior() {
    let stdout = execute(
        "workspace = VFS.new()\nworkspace.write_file('/main', \"print('entry')\")\nchild = VM.new(entry_file='/main', fs=workspace)\nprint(child.run(), end='')\nsource = \"print('expanded')\"\noptions = {'buffer_output': True}\nother = VM.new(*[source], **options)\nprint(other.run(), end='')\nempty = VFS.new(*[], **{})\nempty.write_file('/answer', '42')\nprint(empty.read_file('/answer'))\n",
    )
    .unwrap();
    assert_eq!(stdout, "entry\nexpanded\n42\n");
    for source in ["VM.new()\n", "VFS.new(1)\n"] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
}

#[test]
fn new_constructor_errors_match_the_existing_contract() {
    for (source, kind) in [
        ("int.new(*[1, 2])\n", ErrorKind::TypeError),
        ("int.new(**{'unknown': 1})\n", ErrorKind::TypeError),
        ("int.new(value=1, **{'value': 2})\n", ErrorKind::ArityError),
        ("int.new(*['bad'])\n", ErrorKind::ConversionError),
        ("tuple.new(1.0)\n", ErrorKind::TypeError),
        ("tuple(1.0)\n", ErrorKind::TypeError),
        ("int.from_str('1')\n", ErrorKind::SyntaxError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "source {source:?}");
    }
    for (call, kind) in [
        ("record.new()", ErrorKind::TypeError),
        ("record.new(Point, [])", ErrorKind::TypeError),
        ("record.new(Point, {})", ErrorKind::ContractError),
        ("record.new(Point, {'x': 'bad'})", ErrorKind::ContractError),
        ("record.from_dict(Point, {})", ErrorKind::SyntaxError),
    ] {
        let source = format!("schema Point:\n    x: int\n{call}\n");
        let error = execute(&source).unwrap_err();
        assert_eq!(error.kind, kind, "source {source:?}");
    }
    assert_eq!(
        execute("print(tuple.from_float(1.0))\n").unwrap(),
        "(0, 1023, 0)\n"
    );
    let old_error =
        execute("schema Point:\n    x: int\nrecord(Point, {'x': 'bad'})\n").unwrap_err();
    let new_error =
        execute("schema Point:\n    x: int\nrecord.new(Point, {'x': 'bad'})\n").unwrap_err();
    assert_eq!(new_error.kind, ErrorKind::ContractError);
    assert_eq!(new_error.text(), old_error.text());
}

#[test]
fn type_keywords_are_rejected_outside_their_registered_positions() {
    for name in [
        "bool", "int", "float", "str", "list", "tuple", "dict", "record", "VM", "VFS",
    ] {
        for suffix in ["", ".new"] {
            let source = format!("value = {name}{suffix}\n");
            let error = execute(&source).unwrap_err();
            assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
        }
    }
    let stdout = execute(
        "new = 1\ndef identity(new):\n    return new\nschema Box via make_box:\n    new\nbox = make_box(2)\nprint(identity(new=new), box.new, dict.new(new=3))\n",
    )
    .unwrap();
    assert_eq!(stdout, "1 2 {'new': 3}\n");
}

#[test]
fn record_conversions_accept_fixed_keyword_and_expanded_arguments() {
    let stdout = execute(
        "schema Point:\n    x: int\npoint = record(Point, {'x': 0})\nprint((record(Point, {'x': 1}).x, record(schema=Point, data={'x': 2}).x, record(*[Point, {'x': 3}]).x, record(**{'schema': Point, 'data': {'x': 4}}).x))\nprint((dict.from_record(point), dict.from_record(record=point), dict.from_record(*[point]), dict.from_record(**{'record': point})))\nprint((schema.from_record(point) == Point, schema.from_record(record=point) == Point, schema.from_record(*[point]) == Point, schema.from_record(**{'record': point}) == Point))\nrecord(Point, {'x': 5}); dict.from_record(point); schema.from_record(point)\nschema.from_record(point)\ntuple.from_float(1.0)\nprint('done')\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "(1, 2, 3, 4)\n({'x': 0}, {'x': 0}, {'x': 0}, {'x': 0})\n(True, True, True, True)\ndone\n"
    );
}

#[test]
fn qualified_native_paths_are_not_runtime_values() {
    for path in ["tuple.from_float", "dict.from_record", "schema.from_record"] {
        let source = format!("value = {path}\n");
        assert!(execute(&source).is_err(), "{source:?}");
    }
}

#[test]
fn record_conversion_errors_follow_public_type_and_contract_boundaries() {
    let prefix = "schema P:\n    x: int\nvalue = record(P, {'x': 1})\n";
    for (call, kind) in [
        ("record()", ErrorKind::TypeError),
        ("record(*[])", ErrorKind::TypeError),
        ("record(P)", ErrorKind::TypeError),
        ("record(P, {}, 2)", ErrorKind::TypeError),
        ("record(**{'schema': P})", ErrorKind::TypeError),
        (
            "record(**{'schema': P, 'data': {}, 'unknown': 1})",
            ErrorKind::TypeError,
        ),
        ("record(1, {})", ErrorKind::TypeError),
        ("record(P, [])", ErrorKind::TypeError),
        ("record(P, schema=P, data={})", ErrorKind::TypeError),
        ("record(P, {})", ErrorKind::ContractError),
        ("record(P, {'x': 1, 'extra': 2})", ErrorKind::ContractError),
        ("record(P, {'x': 'bad'})", ErrorKind::ContractError),
        ("dict.from_record()", ErrorKind::TypeError),
        ("dict.from_record(P)", ErrorKind::TypeError),
        ("dict.from_record(*[value, value])", ErrorKind::TypeError),
        (
            "dict.from_record(**{'unknown': value})",
            ErrorKind::TypeError,
        ),
        ("dict.from_record(unknown=value)", ErrorKind::TypeError),
        (
            "dict.from_record(*[value], record=value)",
            ErrorKind::TypeError,
        ),
        ("schema.from_record()", ErrorKind::TypeError),
        ("schema.from_record(P)", ErrorKind::TypeError),
        ("schema.from_record(*[value, value])", ErrorKind::TypeError),
        (
            "schema.from_record(**{'unknown': value})",
            ErrorKind::TypeError,
        ),
        ("schema.from_record(unknown=value)", ErrorKind::TypeError),
        (
            "schema.from_record(*[value], record=value)",
            ErrorKind::TypeError,
        ),
    ] {
        let source = format!("{prefix}{call}\n");
        let error = execute(&source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
}

#[test]
fn expanded_native_errors_and_len_compatibility_match_call_rules() {
    for source in [
        "int(**{'unknown': 1})\n",
        "int(*[1], value=2)\n",
        "int(*[1, 2])\n",
        "write_file(*[])\n",
        "len(*[])\n",
        "len(**{'value': [1, 2]})\n",
        "len(*[[1]], **{'value': [2]})\n",
        "len(*[[1]], *[[2]])\n",
        "len([1], *[2])\n",
        "len(*[1])\n",
        "len(2 * 3)\n",
        "len(2 ** 3)\n",
        "'a'.split(**{'sep': ','})\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
    for source in [
        "int(value=1, **{'value': 2})\n",
        "int(**{'value': 1}, **{'value': 2})\n",
        "range(*[])\n",
        "range(*[1, 2, 3, 4])\n",
        "range(*[1], start=2, stop=3)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ArityError, "source {source:?}");
    }
    for source in ["len()\n", "len(value=[1, 2])\n"] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
    }
    assert_eq!(execute("print(len([1, 2]))\n").unwrap(), "2\n");
    assert_eq!(execute("print(len(str(*['ab'])))\n").unwrap(), "2\n");
    let error = execute("int(*['not an integer'])\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ConversionError);
    assert_eq!(
        execute("print('a,b'.split(*[',']))\n").unwrap(),
        "['a', 'b']\n"
    );
}

#[test]
fn expanded_vm_addons_keep_caller_home_and_output_writer_restrictions() {
    let stdout = execute(
        "def measure(value):\n    return len(value) + base\nbase = 39\nchild = VM(*[\"from __addon__ import measure\\nprint(measure([1, 2]))\"], **{'addons': {'measure': measure}})\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "41\n");

    let error = execute(
        "def writer(text):\n    return input()\nchild = VM(*[\"print('x')\"], **{'output_writer': writer})\nchild.run()\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::RuntimeError);
}

#[test]
fn immediate_native_completion_retires_the_call_once() {
    let mut kernel = Kernel::new(ResourceLimits::default());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "values = range(*[3])\nprint(values)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(
        vm.instructions_retired(),
        program.code.instructions.len() as u64
    );
    assert_eq!(vm.stdout().bytes(), b"[0, 1, 2]\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn expanded_native_arguments_finish_left_to_right_evaluation_before_binding_errors() {
    let stdout = execute(
        "order = []\ndef mark(value):\n    order.append(value)\n    return value\ntry:\n    int(*[mark(1)], value=mark(2))\nexcept type_error:\n    pass\nprint(order)\n",
    )
    .unwrap();
    assert_eq!(stdout, "[1, 2]\n");
}

#[test]
fn expanded_input_waiting_dispose_releases_collected_arguments() {
    let mut session = HostSession::new(
        "value = input(*[], **{})\n",
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    let view = session.view().unwrap();
    assert!(view.waiting_input);
    assert!(!view.done);
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn disposing_expanded_native_prefixes_traces_and_releases_pending_created_handles() {
    for source in [
        "values = range(*[12, 2, -3], **{})\nprint(values)\n",
        "values = dict(*[{'a': [1]}], **{'b': [2]})\nprint(values)\n",
        "value = tuple.from_float(*[1.5], **{})\nprint(value)\n",
        "schema P:\n    x: int\noriginal = record(P, {'x': 1})\nvalue = record(*[P, {'x': 2}], **{})\ncopied = dict.from_record(*[original], **{})\nextracted = schema.from_record(**{'record': original})\nprint((value.x, copied, record(extracted, copied).x))\n",
    ] {
        for steps in 0..160 {
            let mut kernel = Kernel::new(ResourceLimits {
                max_work: None,
                ..ResourceLimits::default()
            });
            let root = kernel.root();
            let program = kernel
                .compile_root(root, source, CompileLimits::default())
                .unwrap();
            let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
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
            assert_eq!(
                meter.live_heap_bytes(root).unwrap(),
                0,
                "source {source:?}, steps {steps}"
            );
        }
    }
}

#[test]
fn expanded_native_has_an_exact_work_boundary() {
    let source = "values = range(*[12, 2, -3], **{})\n";
    let (stdout, required) = execute_with_limits(source, None).unwrap();
    assert_eq!(stdout, "");
    let error = execute_with_limits(source, Some(required - 1)).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let (_, accepted) = execute_with_limits(source, Some(required)).unwrap();
    assert_eq!(accepted, required);
}

#[test]
fn expanded_native_operands_survive_collection_between_every_step() {
    let source = "value = [1, 2]\nprint(len(*[value]))\nprint(dict(*[{'a': value}], **{'b': [3]}))\nchild = VM(*[\"print('gc')\"], **{})\nprint(child.run(), end='')\n";
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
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
        "2\n{'a': [1, 2], 'b': [3]}\ngc\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn only_expanded_natives_leave_the_fixed_slot_path_and_record_is_anonymous() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    for source in ["value = int('1')\n", "value = int.new('1')\n"] {
        let plain = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        assert!(plain.code.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                Instruction::NativeCall {
                    function: NativeFunction::Int,
                    ..
                }
            )
        }));
        assert!(
            !plain
                .code
                .instructions
                .iter()
                .any(|instruction| matches!(instruction, Instruction::ExpandedNativeCall { .. }))
        );
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        plain.dispose(&mut meter).unwrap();
        drop(meter);
    }

    for source in ["value = len(2 * 3)\n", "value = len(2 ** 3)\n"] {
        let direct = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        assert!(
            direct
                .code
                .instructions
                .iter()
                .any(|instruction| matches!(instruction, Instruction::Len { .. })),
            "source {source:?}"
        );
        assert!(
            !direct
                .code
                .instructions
                .iter()
                .any(|instruction| matches!(instruction, Instruction::ExpandedNativeCall { .. })),
            "source {source:?}"
        );
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        direct.dispose(&mut meter).unwrap();
        drop(meter);
    }

    let expanded_len = kernel
        .compile_root(root, "value = len([1], *[2])\n", CompileLimits::default())
        .unwrap();
    assert!(expanded_len.code.instructions.iter().any(|instruction| {
        matches!(
            instruction,
            Instruction::ExpandedNativeCall {
                function: NativeFunction::Len,
                ..
            }
        )
    }));
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    expanded_len.dispose(&mut meter).unwrap();
    drop(meter);

    for source in [
        "schema Point:\n    x: int\npoint = record(*[Point, {'x': 1}])\n",
        "schema Point:\n    x: int\npoint = record.new(*[Point, {'x': 1}])\n",
    ] {
        let expanded = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        assert!(expanded.code.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                Instruction::ExpandedNativeCall {
                    function: NativeFunction::Record,
                    diagnostic_label: None,
                    ..
                }
            )
        }));
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        expanded.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}

#[test]
fn type_reports_every_runtime_value_category_and_call_form() {
    let stdout = execute(
        r#"write_file('/util.sericite', 'value = 42\n')
import util
schema Point via make_point:
    x: int
point = make_point(1)
def empty():
    return
child = VM("from __addon__ import empty\nprint(type(empty))", addons={'empty': empty})
print(type(None), type(True), type(1), type(1.0), type('text'))
print(type([]), type(()), type({}))
print(type(empty), type(make_point), type([].append))
print(type(Point), type(point), type(util), type(child), type(VFS()))
print(type(empty()), type(range(1)))
print(type(*[1]), type(**{'value': True}), type(value='keyword'))
print(child.run(), end='')
"#,
    )
    .unwrap();
    assert_eq!(
        stdout,
        "None bool int float str\nlist tuple dict\nfunction function function\nschema record module VM VFS\nNone list\nint bool str\nfunction\n"
    );
}

#[test]
fn type_rejects_name_misuse_and_invalid_argument_counts() {
    for source in ["value = type\n", "type(type)\n"] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::NameError, "source {source:?}");
    }
    for source in [
        "type(int)\n",
        "type = 1\n",
        "def type():\n    pass\n",
        "from __addon__ import type\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
    }
    for source in [
        "type()\n",
        "type(1, 2)\n",
        "type(*[])\n",
        "type(*[1, 2])\n",
        "type(**{})\n",
        "type(**{'unknown': 1})\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
}

#[test]
fn type_result_obeys_the_text_quota() {
    let mut session = HostSession::new(
        "type(1)\n",
        ResourceLimits {
            max_text_codepoints: 0,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        true,
    )
    .unwrap();
    let error = session.resume().unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
}
