use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::isa::Instruction;
use sericite_core::job::{Job, Progress};
use sericite_core::module::ModuleMetadata;
use sericite_core::vm::{BigIntAddJob, RegisterVm};

fn dispose(kernel: &mut Kernel, vm: RegisterVm, program: sericite_core::compiler::CompiledProgram) {
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn syntax_errors_keep_the_compiled_module_location() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let error = kernel
        .compile_root_with_metadata(
            root,
            "\n\nif True print(1)\n",
            ModuleMetadata::new(
                "/pkg/mod.sericite".to_owned(),
                "pkg.mod".to_owned(),
                "pkg".to_owned(),
            ),
            CompileLimits::default(),
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    assert_eq!(error.filename(), Some("/pkg/mod.sericite"));
    assert_eq!(error.line(), Some(3));
    assert_eq!(error.column(), Some(9));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn source_compiles_to_register_instructions_without_runtime_work() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "a = 40\nresult = a + 2\n", CompileLimits::default())
        .unwrap();
    assert!(program.compile_work() > 0);
    assert_eq!(kernel.account(root).unwrap().work_used(), 0);
    assert!(kernel.account(root).unwrap().live_heap_bytes() > 0);
    assert!(program.code.variables.contains(&"a".to_owned()));
    assert!(program.code.variables.contains(&"result".to_owned()));
    assert!(
        program
            .code
            .instructions
            .iter()
            .any(|instruction| matches!(instruction, Instruction::Add { .. }))
    );
    assert_eq!(program.code.instructions.last(), Some(&Instruction::Stop));
    let vm = RegisterVm::new(&program, &mut kernel.meter(kernel.route(&[root]).unwrap())).unwrap();
    dispose(&mut kernel, vm, program);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn minimal_vm_executes_constants_moves_and_bigint_addition() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "a = 4294967295\nb = 1\nresult = a + b\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let result = vm
        .register(&program, "result")
        .and_then(sericite_core::value::Value::as_bigint)
        .unwrap();
    assert_eq!(meter.bigint(result).unwrap().to_hex(), "100000000");
    assert_eq!(
        vm.instructions_retired(),
        program.code.instructions.len() as u64
    );
    drop(meter);
    dispose(&mut kernel, vm, program);
    assert!(kernel.account(root).unwrap().work_used() > 0);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn top_level_expression_statements_evaluate_and_discard_results() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "7 / 2\n\"ab\" + \"cd\"\n(2 ** 3)\ndef f():\n    print(42)\nf()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"42\n");
    drop(meter);
    dispose(&mut kernel, vm, program);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn open_delimiters_suppress_newline_and_indentation_tokens() {
    let source = concat!(
        "def add(a,\n",
        "        b):\n",
        "    return (a +\n",
        "            b)\n",
        "values = [\n",
        "    1,\n",
        "    # an interior comment\n",
        "\n",
        "    2,\n",
        "]\n",
        "mapping = {\n",
        "    'a': 1,\n",
        "    'b': 2,\n",
        "}\n",
        "print(add(values[0],\n",
        "          values[1]))\n",
        "print(mapping['a'] +\n",
        "      mapping['b'])\n",
        "print(values[0:\n",
        "             2])\n",
    );
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"3\n3\n[1, 2]\n");
    drop(meter);
    dispose(&mut kernel, vm, program);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);

    let error = kernel
        .compile_root(root, "value = 1 +\n    2\n", CompileLimits::default())
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
}

#[test]
fn semicolon_separated_simple_statements_execute_in_order() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "x = 1; y = 2; print(x + y)", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"3\n");
    drop(meter);
    dispose(&mut kernel, vm, program);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn compiler_accepts_six_thousand_digit_literal() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_integer_bits: 20000,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let source = format!("result = {}\n", "9".repeat(6000));
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let result = vm
        .register(&program, "result")
        .and_then(sericite_core::value::Value::as_bigint)
        .unwrap();
    assert_eq!(meter.bigint(result).unwrap().bit_length(), 19932);
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn compile_work_has_an_exact_independent_boundary() {
    let source = "a = 40\nresult = a + 2\n";
    let mut baseline = Kernel::default();
    let root = baseline.root();
    let program = baseline
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let required = program.compile_work();
    let vm = RegisterVm::new(
        &program,
        &mut baseline.meter(baseline.route(&[root]).unwrap()),
    )
    .unwrap();
    dispose(&mut baseline, vm, program);

    let mut denied = Kernel::default();
    let error = denied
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
    assert_eq!(denied.account(root).unwrap().work_used(), 0);
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut accepted = Kernel::default();
    let program = accepted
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
    let vm = RegisterVm::new(
        &program,
        &mut accepted.meter(accepted.route(&[root]).unwrap()),
    )
    .unwrap();
    dispose(&mut accepted, vm, program);
}

#[test]
fn invalid_source_leaves_no_live_objects() {
    for source in ["result = (1 + 2\n", "print(1 2)\n"] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
        assert_eq!(kernel.account(root).unwrap().work_used(), 0);
    }
}

#[test]
fn undefined_names_fail_at_runtime_and_clean_up() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "result = missing + 1\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::NameError);
    drop(meter);
    dispose(&mut kernel, vm, program);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn addition_result_bit_limit_cleans_pending_job_and_program() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_integer_bits: 32,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "result = 4294967295 + 1\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::IntegerBits));
    drop(meter);
    dispose(&mut kernel, vm, program);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

fn add(left: &str, right: &str) -> String {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        max_integer_bits: 256,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let left = kernel.parse_decimal(root, left).unwrap();
    let right = kernel.parse_decimal(root, right).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = BigIntAddJob::new(left, right, &mut meter).unwrap();
    let output = loop {
        match job.step(&mut meter).unwrap() {
            Progress::Continue => {}
            Progress::Done(handle) => break handle,
        }
    };
    let result = meter.bigint(output).unwrap().to_hex();
    meter.release(output).unwrap();
    meter.release(left).unwrap();
    meter.release(right).unwrap();
    result
}

#[test]
fn every_bigint_add_slice_charges_at_most_one_work() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let left = kernel.parse_decimal(root, "12345678901234567890").unwrap();
    let right = kernel.parse_decimal(root, "-9876543210987654321").unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = BigIntAddJob::new(left, right, &mut meter).unwrap();
    let output = loop {
        let before = meter.account_work(root).unwrap();
        let progress = job.step(&mut meter).unwrap();
        assert!(meter.account_work(root).unwrap() - before <= 1);
        if let Progress::Done(handle) = progress {
            break handle;
        }
    };
    meter.release(output).unwrap();
    meter.release(left).unwrap();
    meter.release(right).unwrap();
}

#[test]
fn runtime_work_has_an_exact_boundary() {
    let source = "result = 123456789 + 987654321\n";
    let mut baseline = Kernel::default();
    let root = baseline.root();
    let program = baseline
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = baseline.route(&[root]).unwrap();
    let mut meter = baseline.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let required = meter.account_work(root).unwrap();
    drop(meter);
    dispose(&mut baseline, vm, program);

    let mut denied = Kernel::new(ResourceLimits {
        max_work: Some(required - 1),
        ..ResourceLimits::default()
    });
    let program = denied
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = denied.route(&[root]).unwrap();
    let mut meter = denied.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(meter.account_work(root).unwrap(), required - 1);
    drop(meter);
    dispose(&mut denied, vm, program);
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: Some(required),
        ..ResourceLimits::default()
    });
    let program = accepted
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = accepted.route(&[root]).unwrap();
    let mut meter = accepted.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(meter.account_work(root).unwrap(), required);
    drop(meter);
    dispose(&mut accepted, vm, program);
}

#[test]
fn integer_literal_limit_is_a_compile_resource_error_without_leaks() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_integer_bits: 32,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let error = kernel
        .compile_root(root, "result = 4294967296\n", CompileLimits::default())
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::IntegerBits));
    assert_eq!(kernel.account(root).unwrap().work_used(), 0);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn emitted_instruction_limit_cleans_constants_and_code_receipts() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let error = kernel
        .compile_root(
            root,
            "result = 1 + 2\n",
            CompileLimits {
                max_emitted_instructions: 1,
                ..CompileLimits::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::EmittedInstructions));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn signed_bigint_addition_matches_i128_on_deterministic_inputs() {
    let mut state = 0xd1b54a32d192ed03_u64;
    for _ in 0..1000 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let left = state as i64 as i128;
        let right = state.rotate_left(17) as i64 as i128;
        let expected = left + right;
        let expected_hex = if expected < 0 {
            format!("-{:x}", expected.unsigned_abs())
        } else {
            format!("{expected:x}")
        };
        assert_eq!(add(&left.to_string(), &right.to_string()), expected_hex);
    }
}

#[test]
fn signed_bigint_addition_covers_carry_borrow_and_cancellation() {
    let cases = [
        ("2", "3", "5"),
        ("2", "-3", "-1"),
        ("-2", "3", "1"),
        ("-2", "-3", "-5"),
        ("123456789", "-123456789", "0"),
        ("4294967295", "1", "100000000"),
        ("-4294967295", "-1", "-100000000"),
    ];
    for (left, right, expected) in cases {
        assert_eq!(add(left, right), expected, "{left} + {right}");
    }
}
