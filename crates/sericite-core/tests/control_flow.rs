use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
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
    let mut kernel = Kernel::new(limits);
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
