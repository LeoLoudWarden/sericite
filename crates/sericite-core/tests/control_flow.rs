use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
}

fn execute_with_limits(source: &str, limits: ResourceLimits) -> Result<String, Error> {
    execute_accounted_with_limits(source, limits).map(|(stdout, _)| stdout)
}

fn execute_accounted_with_limits(
    source: &str,
    limits: ResourceLimits,
) -> Result<(String, u64), Error> {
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

fn roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

#[test]
fn if_elif_else_and_nested_if_select_only_one_branch() {
    let stdout = execute(
        "value = 2\nif value == 1:\n    print(10)\nelif value == 2:\n    print(20)\n    if True:\n        print(21)\nelse:\n    print(30)\nif False:\n    print(40)\nelse:\n    print(50)\n",
    )
    .unwrap();
    assert_eq!(stdout, "20\n21\n50\n");
}

#[test]
fn while_else_and_continue_follow_reference_control_flow() {
    let stdout = execute(
        "i = 0\nwhile i < 5:\n    i = i + 1\n    if i == 2:\n        continue\n    print(i)\nelse:\n    print(99)\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n3\n4\n5\n99\n");
}

#[test]
fn break_skips_only_current_while_else() {
    let stdout = execute(
        "i = 0\nwhile True:\n    i = i + 1\n    if i == 3:\n        break\n    print(i)\nelse:\n    print(99)\nprint(i)\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n2\n3\n");
}

#[test]
fn nested_break_and_continue_patch_the_current_loop() {
    let stdout = execute(
        "outer = 0\nwhile outer < 3:\n    outer = outer + 1\n    inner = 0\n    while True:\n        inner = inner + 1\n        if inner == 2:\n            break\n        print(inner)\n    else:\n        print(99)\n    if outer == 2:\n        continue\n    print(outer)\nprint(outer)\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n1\n1\n1\n3\n3\n");
}

#[test]
fn and_or_short_circuit_and_return_the_deciding_value() {
    let stdout = execute(
        "print(0 and (1 + True))\nprint(3 and 4)\nprint(None and 2)\nprint(None or 5)\nprint(False or 0)\nprint(6 or (1 + True))\nprint(True or 2)\nprint(not 0 and 7)\n",
    )
    .unwrap();
    assert_eq!(stdout, "0\n4\nNone\n5\n0\n6\nTrue\n7\n");
}

#[test]
fn invalid_blocks_and_loop_control_are_compile_errors_without_leaks() {
    for source in [
        "break\n",
        "continue\n",
        "if True: print(1)\n",
        "if True:\n",
        "if True:\n    print(1)\n  print(2)\n",
        "if True:\n\tprint(1)\n",
        "while True:\n    if True:\n        break\n  continue\n",
    ] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn conditionally_unassigned_name_is_a_runtime_name_error() {
    let error = execute("if False:\n    value = 1\nprint(value)\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::NameError);
}

#[test]
fn loop_execution_has_an_exact_work_boundary_and_retires_revisited_instructions() {
    let source = "i = 0\nwhile i < 3:\n    print(i)\n    i = i + 1\n";
    let mut baseline = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = baseline.root();
    let program = baseline
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = baseline.route(&[root]).unwrap();
    let mut meter = baseline.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let required = meter.account_work(root).unwrap();
    assert_eq!(vm.stdout().bytes(), b"0\n1\n2\n");
    assert!(vm.instructions_retired() > program.code.instructions.len() as u64);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();

    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));

    let stdout = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "0\n1\n2\n");
}

#[test]
fn jump_patch_limit_failure_cleans_constants_and_code() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let error = kernel
        .compile_root(
            root,
            "if True:\n    print(1)\nelse:\n    print(2)\n",
            CompileLimits {
                max_emitted_instructions: 4,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::EmittedInstructions));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn blank_lines_and_comments_do_not_change_block_nesting() {
    let stdout = execute(
        "i = 0\nwhile i < 2:\n    # advance before the blank line\n    i = i + 1\n\n    if i == 2:\n        print(i)\n# the loop has ended\nprint(i)\n",
    )
    .unwrap();
    assert_eq!(stdout, "2\n2\n");
}

#[test]
fn conditional_expressions_evaluate_condition_then_only_selected_branch() {
    let stdout = execute(
        "def mark(label, value):\n    print(label)\n    return value\nprint(mark('yes', 2) if mark('condition', True) else mark('no', 3))\nprint(mark('yes', 4) if mark('condition', False) else mark('no', 5))\nprint([] if True else mark('wrong', 1))\nprint([2] if [0] else mark('wrong', 1))\n",
    )
    .unwrap();
    assert_eq!(stdout, "condition\nyes\n2\ncondition\nno\n5\n[]\n[2]\n");
}

#[test]
fn conditional_expressions_have_reference_precedence_and_comprehension_boundaries() {
    let stdout = execute(
        "print(0 or 1 if False else 2)\nprint(1 if True or False else 2)\nprint(1 if False else 0 or 3)\nprint(1 if False else 2 if True else 3)\nprint([x if x % 2 else -x for x in range(4)])\nprint([x for x in (range(6) if True else []) if (x if x < 3 else 0)])\nprint([x * x for x in range(5) if x % 2])\n",
    )
    .unwrap();
    assert_eq!(stdout, "2\n1\n3\n2\n[0, 1, -2, 3]\n[1, 2]\n[1, 9]\n");
}

#[test]
fn conditional_expression_exceptions_come_only_from_the_evaluated_path() {
    let stdout = execute(
        "def boom():\n    raise 'selected'\ntry:\n    print(1 if True else boom())\n    print(boom() if False else 2)\nexcept ...:\n    print('wrong')\nfor value in [True, False]:\n    try:\n        print(boom() if value else 3)\n    except raise_error as error:\n        print(error.message)\ntry:\n    print(3 if False else boom())\nexcept raise_error as error:\n    print(error.message)\ntry:\n    print(1 if boom() else 2)\nexcept raise_error as error:\n    print(error.message)\n",
    )
    .unwrap();
    assert_eq!(stdout, "1\n2\nselected\n3\nselected\nselected\n");
}

#[test]
fn invalid_conditional_expression_syntax_is_rejected_without_leaks() {
    for source in [
        "print(1 if True)\n",
        "print(1 else 2)\n",
        "print(if True else 2)\n",
        "print(1 if True else)\n",
        "print([x for x in range(3) if x if True else False])\n",
    ] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn conditional_expression_has_exact_runtime_and_compile_work_boundaries() {
    let source = "def boom():\n    print('wrong')\n    return []\nvalue = [10 ** 40] if bool('1') else boom()\nprint(value)\n";
    let first = execute_accounted_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    let second = execute_accounted_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(first, second);
    assert_eq!(first.0, "[10000000000000000000000000000000000000000]\n");
    let required = first.1;
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let stdout = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, first.0);

    let mut compiled = Kernel::default();
    let root = compiled.root();
    let program = compiled
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let compile_required = program.compile_work();
    let mut meter = compiled.meter(compiled.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
    let mut denied = Kernel::default();
    let error = denied
        .compile_root(
            root,
            source,
            CompileLimits {
                max_compile_work: compile_required - 1,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);
    let mut accepted = Kernel::default();
    let program = accepted
        .compile_root(
            root,
            source,
            CompileLimits {
                max_compile_work: compile_required,
                ..CompileLimits::default()
            },
        )
        .unwrap();
    assert_eq!(program.compile_work(), compile_required);
    let mut meter = accepted.meter(accepted.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
}

#[test]
fn deeply_nested_conditional_expressions_obey_syntax_nesting_limit() {
    let mut expression = "0".to_owned();
    for _ in 0..4 {
        expression = format!("0 if True else {expression}");
    }
    let source = format!("value = {expression}\n");
    let mut accepted = Kernel::default();
    let root = accepted.root();
    let program = accepted
        .compile_root(
            root,
            &source,
            CompileLimits {
                max_syntax_nesting: 5,
                ..CompileLimits::default()
            },
        )
        .unwrap();
    let mut meter = accepted.meter(accepted.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
    let mut denied = Kernel::default();
    let error = denied
        .compile_root(
            root,
            &source,
            CompileLimits {
                max_syntax_nesting: 4,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::SyntaxNesting));
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn conditional_expression_pending_values_survive_collection_between_instructions() {
    let source = "def fallback():\n    return ['wrong']\nvalues = [10 ** 40, 'selected'] if bool('1') else fallback()\nprint(values)\nvalues = fallback() if False else {'ok': [2]}\nprint(values)\n";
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
        kernel.run_collection(&roots(&program, &vm)).unwrap();
        assert_eq!(kernel.engine_scratch_used(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "[10000000000000000000000000000000000000000, 'selected']\n{'ok': [2]}\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_conditional_expression_prefix_releases_execution_state() {
    let source = "def selected():\n    return [10 ** 60, {'ok': 'yes'}]\nvalue = selected() if bool('1') else int('9999999999999999999999999999999999999999')\nprint(value)\nvalue = selected() if False else int('8888888888888888888888888888888888888888')\nprint(value)\n";
    for steps in 0..100 {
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
            if vm.step(&program, &mut meter).is_err() {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps {steps}");
    }
}

#[test]
fn conditional_expressions_run_inside_nested_vms() {
    let stdout = execute(
        "child = VM(\"def boom():\\n    raise 'wrong'\\nprint(7 if True else boom())\\nprint(8 if False else 9)\")\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "7\n9\n");
}

#[test]
fn result_else_suites_commit_only_normal_values_and_keep_vacuum_targets_untouched() {
    let stdout = execute(
        "def vacuum():\n    print('vacuum')\n    return\ndef none():\n    print('none')\n    return None\nvalue = 'keep'\nvalue = none() else:\n    print('wrong')\n    value = 'changed'\nprint(value)\nvalue = 'keep'\nvalue = vacuum() else:\n    print('selected')\nprint(value)\nmissing = vacuum() else:\n    print('missing')\ntry:\n    print(missing)\nexcept name_error:\n    print('unbound')\nvalue = 'keep'\nvalue = vacuum() else none() else vacuum() else:\n    print('wrong')\nprint(value)\nvalue = 'keep'\nvalue = vacuum() else vacuum() else:\n    print('all vacuum')\nprint(value)\nvalue = len([]) else:\n    print('wrong')\nprint(value)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "none\nNone\nvacuum\nselected\nkeep\nvacuum\nmissing\nunbound\nvacuum\nnone\nNone\nvacuum\nvacuum\nall vacuum\nkeep\n0\n"
    );
}

#[test]
fn result_else_suites_preserve_unpacking_and_place_evaluation_order() {
    let stdout = execute(
        "def vacuum():\n    print('vacuum')\n    return\ndef pair():\n    print('pair')\n    return (1, 2)\n(first, second) = (8, 9)\n(first, second) = vacuum() else:\n    print('tuple vacuum')\nprint((first, second))\n(first, second) = pair() else:\n    print('wrong')\nprint((first, second))\nvalues = [10]\ndef container():\n    print('container')\n    return values\ndef index():\n    print('index')\n    return 0\ndef number():\n    print('number')\n    return 20\ncontainer()[index()] = vacuum() else:\n    print('index vacuum')\nprint(values)\ncontainer()[index()] = number() else:\n    print('wrong')\nprint(values)\nschema Box via make_box:\n    value: int\nbox = make_box(5)\ndef get_record():\n    print('record')\n    return box\nget_record().value = vacuum() else:\n    print('attribute vacuum')\nprint(box.value)\nget_record().value = number() else:\n    print('wrong')\nprint(box.value)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "vacuum\ntuple vacuum\n(8, 9)\npair\n(1, 2)\ncontainer\nindex\nvacuum\nindex vacuum\n[10]\ncontainer\nindex\nnumber\n[20]\nrecord\nvacuum\nattribute vacuum\n5\nrecord\nnumber\n20\n"
    );
}

#[test]
fn result_else_errors_skip_the_suite_and_preserve_the_target() {
    let stdout = execute(
        "def boom():\n    raise 'selected'\nvalue = 'keep'\ntry:\n    value = boom() else:\n        print('wrong')\nexcept raise_error as error:\n    print(error.message)\nprint(value)\n",
    )
    .unwrap();
    assert_eq!(stdout, "selected\nkeep\n");
}

#[test]
fn result_else_and_conditional_expressions_have_consistent_precedence() {
    let stdout = execute(
        "def vacuum():\n    print('vacuum')\n    return\ndef value():\n    print('value')\n    return 7\nprint(vacuum() else 1 if True else 2)\nprint(vacuum() else 1 if False else 2)\nprint(3 if True else vacuum() else 4)\nprint(3 if False else vacuum() else 4)\nprint(vacuum() else value() if False else 9)\nprint(value() if True else vacuum() else 9)\nprint(vacuum() else (value() if True else 9))\nprint(vacuum() else 1 + 2)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "vacuum\n1\nvacuum\n2\n3\nvacuum\n4\nvacuum\n9\nvalue\n7\nvacuum\nvalue\n7\nvacuum\n3\n"
    );
}

#[test]
fn invalid_result_else_forms_are_rejected_without_leaks() {
    for source in [
        "value = 1 else 2\n",
        "value = 1 else:\n    pass\n",
        "value = 1 + 2 else 3\n",
        "value = 0 or int() else 3\n",
        "value = int() else\n",
        "value = int() else 1 else:\n    pass\n",
        "value = (int() else 1) else:\n    pass\n",
        "first = second = int() else:\n    pass\n",
        "value: int = int() else:\n    pass\n",
        "int() else:\n    pass\n",
        "value = int() else: pass\n",
        "value = int() else:\n",
        "value = int() else int():\n    pass\n",
    ] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn result_else_suite_scope_nested_functions_and_ast_height_are_structural() {
    let stdout = execute(
        "count = 0\ndef vacuum():\n    return\ndef run():\n    result = vacuum() else:\n        global count\n        def nested():\n            return 12\n        count = 1\n    return nested()\nprint(run())\nprint(count)\n",
    )
    .unwrap();
    assert_eq!(stdout, "12\n1\n");

    let source = "value = f() else g() else h() else 42\n";
    let mut accepted = Kernel::default();
    let root = accepted.root();
    let program = accepted
        .compile_root(
            root,
            source,
            CompileLimits {
                max_syntax_nesting: 5,
                ..CompileLimits::default()
            },
        )
        .unwrap();
    let mut meter = accepted.meter(accepted.route(&[root]).unwrap());
    program.dispose(&mut meter).unwrap();
    let mut denied = Kernel::default();
    let error = denied
        .compile_root(
            root,
            source,
            CompileLimits {
                max_syntax_nesting: 4,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::SyntaxNesting));
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn result_else_pending_values_and_place_addresses_survive_collection() {
    let source = "def vacuum():\n    return\ndef make():\n    return {'new': [10 ** 40]}\nbox = {'key': ['old']}\ndef container():\n    return box\ndef key():\n    print('key')\n    return 'key'\ncontainer()[key()] = vacuum() else make() else:\n    print('wrong')\nprint(box)\nselected = vacuum() else make()\nprint(selected)\nselected = make() else vacuum()\nprint(selected)\ncontainer()[key()] = vacuum() else:\n    print('vacuum')\nprint(box)\n";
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
        kernel.run_collection(&roots(&program, &vm)).unwrap();
        assert_eq!(kernel.engine_scratch_used(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "key\n{'key': {'new': [10000000000000000000000000000000000000000]}}\n{'new': [10000000000000000000000000000000000000000]}\n{'new': [10000000000000000000000000000000000000000]}\nkey\nvacuum\n{'key': {'new': [10000000000000000000000000000000000000000]}}\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
