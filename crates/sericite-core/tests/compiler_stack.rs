use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::{CompileLimits, CompiledProgram};
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::vm::RegisterVm;

const DEPTH: usize = 2600;

fn limits() -> CompileLimits {
    CompileLimits {
        max_compile_work: 4_000_000_000,
        max_compile_heap_bytes: 4 * 1024 * 1024 * 1024,
        max_source_octets: 64 * 1024 * 1024,
        max_syntax_nesting: 10_000,
        max_emitted_instructions: 4_000_000,
    }
}

fn resources() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
        max_live_heap_bytes: 4 * 1024 * 1024 * 1024,
        ..ResourceLimits::default()
    }
}

fn compile(source: &str) -> (Kernel, CompiledProgram) {
    let mut kernel = Kernel::new(resources());
    let root = kernel.root();
    let program = kernel.compile_root(root, source, limits()).unwrap();
    (kernel, program)
}

fn dispose(kernel: &mut Kernel, program: CompiledProgram) {
    let root = kernel.root();
    program
        .dispose(&mut kernel.meter(kernel.route(&[root]).unwrap()))
        .unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

fn execute(source: &str) -> Vec<u8> {
    let mut kernel = Kernel::new(resources());
    let root = kernel.root();
    let program = kernel.compile_root(root, source, limits()).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let output = vm.stdout().bytes().to_vec();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    output
}

fn assert_nesting_error(source: &str) {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let error = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::SyntaxNesting));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

fn compile_error(source: &str, limits: CompileLimits) -> Error {
    let mut kernel = Kernel::new(resources());
    let root = kernel.root();
    let error = kernel.compile_root(root, source, limits).unwrap_err();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    error
}

fn assert_syntax_error(source: &str) {
    let error = compile_error(source, CompileLimits::default());
    assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
}

fn syntax_work_boundary(source: &str) -> u64 {
    let mut low = 0;
    let mut high = 1;
    loop {
        let error = compile_error(
            source,
            CompileLimits {
                max_compile_work: high,
                ..limits()
            },
        );
        if error.kind == ErrorKind::SyntaxError {
            break;
        }
        assert_eq!(error.resource, Some(ResourceKind::Work));
        low = high;
        high *= 2;
    }
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        let error = compile_error(
            source,
            CompileLimits {
                max_compile_work: middle,
                ..limits()
            },
        );
        if error.kind == ErrorKind::SyntaxError {
            high = middle;
        } else {
            assert_eq!(error.resource, Some(ResourceKind::Work));
            low = middle;
        }
    }
    high
}

fn syntax_heap_boundary(source: &str) -> u64 {
    let mut low = 0;
    let mut high = 1;
    loop {
        let error = compile_error(
            source,
            CompileLimits {
                max_compile_heap_bytes: high,
                ..limits()
            },
        );
        if error.kind == ErrorKind::SyntaxError {
            break;
        }
        assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
        low = high;
        high *= 2;
    }
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        let error = compile_error(
            source,
            CompileLimits {
                max_compile_heap_bytes: middle,
                ..limits()
            },
        );
        if error.kind == ErrorKind::SyntaxError {
            high = middle;
        } else {
            assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
            low = middle;
        }
    }
    high
}

#[test]
fn ast_height_accepts_64_expression_nodes_and_rejects_65() {
    let accepted = format!("value = {}True\n", "not ".repeat(63));
    let (mut kernel, program) = compile(&accepted);
    dispose(&mut kernel, program);
    assert_nesting_error(&format!("value = {}True\n", "not ".repeat(64)));
    assert_nesting_error(&format!("value = 1{} \n", " + 1".repeat(64)));
    assert_nesting_error(&format!("value = True{} \n", " and True".repeat(64)));
    assert_nesting_error(&format!("value = item{}\n", "[0]".repeat(64)));
    assert_nesting_error(&format!("value = item{}\n", ".field".repeat(64)));
    assert_nesting_error(&format!("value = callable{}\n", "()".repeat(64)));
}

#[test]
fn deep_prefix_binary_postfix_and_short_circuit_expressions_execute() {
    let source = format!("result = {}True\nprint(result)\n", "not ".repeat(DEPTH));
    assert_eq!(execute(&source), b"True\n");

    for source in [
        format!("result = 1{}\n", " + 1".repeat(DEPTH)),
        format!("result = True{}\n", " and True".repeat(DEPTH)),
        format!("result = item{}\n", "[0]".repeat(DEPTH)),
        format!("result = item{}\n", ".field".repeat(DEPTH)),
        format!("result = callable{}\n", "()".repeat(DEPTH)),
    ] {
        let (mut kernel, program) = compile(&source);
        dispose(&mut kernel, program);
    }
}

#[test]
fn deep_parser_errors_and_instruction_limits_clean_every_path() {
    let parser_error = format!("result = {}{}1\n", "(".repeat(DEPTH), ")".repeat(DEPTH - 1));
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let error = kernel
        .compile_root(root, &parser_error, limits())
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);

    let scope_conflict = format!(
        "def f():\n    value = {}True\n    global value\n",
        "not ".repeat(DEPTH)
    );
    let error = kernel
        .compile_root(root, &scope_conflict, limits())
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);

    let instruction_error = kernel.compile_root(
        root,
        &format!("result = {}True\n", "not ".repeat(DEPTH)),
        CompileLimits {
            max_emitted_instructions: DEPTH as u64 / 2,
            ..limits()
        },
    );
    assert_eq!(
        instruction_error.unwrap_err().resource,
        Some(ResourceKind::EmittedInstructions)
    );
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);

    let nested_error = kernel.compile_root(
        root,
        "def outer():\n    def inner():\n        value = 'nested'\n        return value\n    return inner\nresult = outer()\n",
        CompileLimits {
            max_emitted_instructions: 12,
            ..limits()
        },
    );
    assert_eq!(
        nested_error.unwrap_err().resource,
        Some(ResourceKind::EmittedInstructions)
    );
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn deep_tuple_targets_and_dynamic_fstring_specs_are_iterative() {
    let mut target = "value".to_owned();
    let mut value = "7".to_owned();
    for _ in 0..DEPTH {
        target = format!("({target},)");
        value = format!("({value},)");
    }
    let source = format!("{target} = {value}\nprint(value)\n");
    assert_eq!(execute(&source), b"7\n");

    let mut expression = "0".to_owned();
    for _ in 0..DEPTH {
        expression = format!("f\"{{1:{{{expression}}}}}\"");
    }
    let (mut kernel, program) = compile(&format!("result = {expression}\n"));
    dispose(&mut kernel, program);
}

#[test]
fn deep_nested_blocks_and_try_finally_execute_without_host_recursion() {
    let mut source = String::new();
    for depth in 0..DEPTH {
        source.push_str(&"    ".repeat(depth));
        source.push_str("if True:\n");
    }
    source.push_str(&"    ".repeat(DEPTH));
    source.push_str("print('blocks')\n");
    assert_eq!(execute(&source), b"blocks\n");

    let mut source = String::new();
    for depth in 0..DEPTH {
        source.push_str(&"    ".repeat(depth));
        source.push_str("try:\n");
    }
    source.push_str(&"    ".repeat(DEPTH));
    source.push_str("print('finally')\n");
    for depth in (0..DEPTH).rev() {
        source.push_str(&"    ".repeat(depth));
        source.push_str("finally:\n");
        source.push_str(&"    ".repeat(depth + 1));
        source.push_str("pass\n");
    }
    assert_eq!(execute(&source), b"finally\n");
}

#[test]
fn deep_nested_functions_switch_generator_frames() {
    let mut source = String::new();
    for depth in 0..DEPTH {
        source.push_str(&"    ".repeat(depth));
        source.push_str("def f():\n");
    }
    source.push_str(&"    ".repeat(DEPTH));
    source.push_str("return 42\n");
    for depth in (0..DEPTH).rev() {
        source.push_str(&"    ".repeat(depth + 1));
        source.push_str("return f\n");
    }
    source.push_str(&format!("for _ in range({DEPTH}):\n    f = f()\n"));
    source.push_str("print(f)\n");
    assert_eq!(execute(&source), b"42\n");
}

#[test]
fn comparison_state_survives_prefix_binary_and_conditional_continuations() {
    for source in [
        "value = 0 and 1 < 2 < 3\n",
        "value = 0 or 1 < 2 < 3\n",
        "value = not 1 < 2 < 3\n",
        "value = 1 if True else 2 < 3 < 4\n",
        "value = 0 and not 1 < 2 < 3\n",
    ] {
        assert_syntax_error(source);
    }
    for source in [
        "value = 0 and 1 < 2\n",
        "value = not 1 < 2\n",
        "value = 1 if True else 2 < 3\n",
        "value = 0 < 1 and 2 < 3\n",
        "value = (0 and 1 < 2) < 3\n",
    ] {
        let (mut kernel, program) = compile(source);
        dispose(&mut kernel, program);
    }
}

#[test]
fn dict_entries_require_commas_and_cannot_precede_comprehension_clauses() {
    for source in [
        "value = {1: 2 3: 4}\n",
        "value = {1: 2, 3: 4 for x in [0]}\n",
    ] {
        assert_syntax_error(source);
    }
    for source in [
        "value = {1: 2}\n",
        "value = {1: 2, 3: 4}\n",
        "value = {1: 2,}\n",
        "value = {1: 2 for x in [0]}\n",
    ] {
        let (mut kernel, program) = compile(source);
        dispose(&mut kernel, program);
    }
}

#[test]
fn not_is_only_accepted_at_the_original_precedence_positions() {
    for source in [
        "value = 0 == not 1\n",
        "value = 1 + not 0\n",
        "value = 2 ** not 0\n",
    ] {
        assert_syntax_error(source);
    }
    for source in [
        "value = not 1 < 2\n",
        "value = 0 and not 1\n",
        "value = 0 or not 1\n",
        "value = not not 1\n",
        "value = 2 ** -1\n",
        "value = -2 ** 2\n",
        "value = 2 ** 3 ** 2\n",
    ] {
        let (mut kernel, program) = compile(source);
        dispose(&mut kernel, program);
    }
}

#[test]
fn binary_nodes_and_compile_work_have_exact_boundaries() {
    for operator in ["and", "or", "+"] {
        let source = format!("value = 0 {operator} 1\n");
        let (mut kernel, program) = compile(&source);
        assert_eq!(program.code.instructions.capacity(), 21, "{operator}");
        let required = program.compile_work();
        dispose(&mut kernel, program);

        let error = compile_error(
            &source,
            CompileLimits {
                max_compile_work: required - 1,
                ..limits()
            },
        );
        assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
        assert_eq!(error.resource, Some(ResourceKind::Work));

        let mut kernel = Kernel::new(resources());
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                &source,
                CompileLimits {
                    max_compile_work: required,
                    ..limits()
                },
            )
            .unwrap();
        assert_eq!(program.compile_work(), required);
        dispose(&mut kernel, program);
    }
}

#[test]
fn rhs_syntax_errors_precede_binary_node_resource_accounting() {
    let source = "value = 1 + )\n";
    let work = syntax_work_boundary(source);
    let heap = syntax_heap_boundary(source);
    assert_eq!(work, 23);
    assert_eq!(heap, 1595);
    assert_eq!(
        compile_error(
            source,
            CompileLimits {
                max_compile_work: work,
                ..limits()
            },
        )
        .kind,
        ErrorKind::SyntaxError
    );
    assert_eq!(
        compile_error(
            source,
            CompileLimits {
                max_compile_work: work - 1,
                ..limits()
            },
        )
        .resource,
        Some(ResourceKind::Work)
    );
    assert_eq!(
        compile_error(
            source,
            CompileLimits {
                max_compile_heap_bytes: heap,
                ..limits()
            },
        )
        .kind,
        ErrorKind::SyntaxError
    );
    assert_eq!(
        compile_error(
            source,
            CompileLimits {
                max_compile_heap_bytes: heap - 1,
                ..limits()
            },
        )
        .resource,
        Some(ResourceKind::LiveHeapBytes)
    );
}

#[test]
fn nested_chain_targets_execute_after_metered_conversion() {
    let source = "(a, (b, c)) = (a, (b, c)) = (1, (2, 3))\nprint(a)\nprint(b)\nprint(c)\n";
    assert_eq!(execute(source), b"1\n2\n3\n");
}
