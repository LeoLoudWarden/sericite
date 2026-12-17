use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::arithmetic::{
    BigIntAddJob, BigIntDivModJob, BigIntJob, BigIntMultiplyJob, BigIntNegateJob, BigIntPowerJob,
    DivModKind,
};
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::{Job, Progress};
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
        max_integer_bits: 512,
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

#[derive(Debug, Clone, Copy)]
enum BinaryOperation {
    Add,
    Subtract,
    Multiply,
    FloorDivide,
    Modulo,
    Power,
}

fn make_job(
    left: sericite_core::heap::Handle,
    right: sericite_core::heap::Handle,
    operation: BinaryOperation,
    meter: &mut sericite_core::accounting::Meter<'_>,
) -> Result<BigIntJob, Error> {
    match operation {
        BinaryOperation::Add => Ok(BigIntJob::Add(BigIntAddJob::new(left, right, meter)?)),
        BinaryOperation::Subtract => {
            Ok(BigIntJob::Add(BigIntAddJob::subtract(left, right, meter)?))
        }
        BinaryOperation::Multiply => Ok(BigIntJob::Multiply(BigIntMultiplyJob::new(
            left, right, meter,
        )?)),
        BinaryOperation::FloorDivide => Ok(BigIntJob::DivMod(BigIntDivModJob::new(
            left,
            right,
            DivModKind::FloorDivide,
            meter,
        )?)),
        BinaryOperation::Modulo => Ok(BigIntJob::DivMod(BigIntDivModJob::new(
            left,
            right,
            DivModKind::Modulo,
            meter,
        )?)),
        BinaryOperation::Power => Ok(BigIntJob::Power(BigIntPowerJob::new(left, right, meter)?)),
    }
}

fn arithmetic(left: &str, right: &str, operation: BinaryOperation) -> String {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let left = kernel.parse_decimal(root, left).unwrap();
    let right = kernel.parse_decimal(root, right).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = make_job(left, right, operation, &mut meter).unwrap();
    let output = loop {
        match job
            .step(&mut meter)
            .unwrap_or_else(|error| panic!("{operation:?}: {error:?}"))
        {
            Progress::Continue => {}
            Progress::Done(handle) => break handle,
        }
    };
    let result = meter.bigint(output).unwrap().to_hex();
    meter.release(output).unwrap();
    meter.release(left).unwrap();
    meter.release(right).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    result
}

fn signed_hex(value: i128) -> String {
    if value < 0 {
        format!("-{:x}", value.unsigned_abs())
    } else {
        format!("{value:x}")
    }
}

#[test]
fn precedence_associativity_and_unary_minus_match_reference_semantics() {
    let stdout = execute(
        "print(1 + 2 * 3)\nprint(20 - 5 - 3)\nprint(100 // 10 // 2)\nprint(2 ** 3 ** 2)\nprint(-2 ** 2)\nprint((-2) ** 2)\nprint(- -5)\nprint(2 * -3 + 10)\n",
    )
    .unwrap();
    assert_eq!(stdout, "7\n12\n5\n512\n-4\n4\n5\n4\n");
}

#[test]
fn floor_division_and_modulo_cover_all_sign_combinations() {
    let stdout = execute(
        "print(7 // 3)\nprint(7 % 3)\nprint(-7 // 3)\nprint(-7 % 3)\nprint(7 // -3)\nprint(7 % -3)\nprint(-7 // -3)\nprint(-7 % -3)\nprint(-6 // 3)\nprint(-6 % 3)\nprint(1 // 2)\nprint(-1 // 2)\nprint(1 % -2)\nprint(-1 % 2)\n",
    )
    .unwrap();
    assert_eq!(stdout, "2\n1\n-3\n2\n-3\n-2\n2\n-1\n-2\n0\n0\n-1\n-1\n1\n");
}

#[test]
fn signed_arithmetic_matches_i128_on_deterministic_inputs() {
    let mut state = 0x4d595df4d0f33173_u64;
    for _ in 0..300 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let left = state as i64 as i128;
        let mut right = state.rotate_left(19) as i64 as i128;
        if right == 0 {
            right = 1;
        }
        let cases = [
            (BinaryOperation::Add, left + right),
            (BinaryOperation::Subtract, left - right),
            (BinaryOperation::Multiply, left * right),
            (BinaryOperation::FloorDivide, left / right),
            (BinaryOperation::Modulo, left % right),
        ];
        for (operation, expected) in cases {
            let truncated_quotient = left / right;
            let truncated_remainder = left % right;
            let floor_quotient = truncated_quotient
                + if truncated_remainder != 0 && (left < 0) != (right < 0) {
                    -1
                } else {
                    0
                };
            let expected = match operation {
                BinaryOperation::FloorDivide => floor_quotient,
                BinaryOperation::Modulo => left - floor_quotient * right,
                _ => expected,
            };
            assert_eq!(
                arithmetic(&left.to_string(), &right.to_string(), operation),
                signed_hex(expected),
                "{left} {operation:?} {right}"
            );
        }
    }
}

#[test]
fn multiplication_and_division_cover_limb_boundaries() {
    let cases = [
        (
            "4294967295",
            "4294967295",
            BinaryOperation::Multiply,
            "fffffffe00000001",
        ),
        (
            "18446744073709551616",
            "18446744073709551616",
            BinaryOperation::Multiply,
            "100000000000000000000000000000000",
        ),
        (
            "-18446744073709551616",
            "4294967295",
            BinaryOperation::Multiply,
            "-ffffffff0000000000000000",
        ),
        (
            "340282366920938463463374607431768211455",
            "18446744073709551615",
            BinaryOperation::FloorDivide,
            "10000000000000001",
        ),
        (
            "340282366920938463463374607431768211455",
            "18446744073709551615",
            BinaryOperation::Modulo,
            "0",
        ),
        (
            "-340282366920938463463374607431768211455",
            "18446744073709551615",
            BinaryOperation::FloorDivide,
            "-10000000000000001",
        ),
        (
            "-340282366920938463463374607431768211455",
            "18446744073709551615",
            BinaryOperation::Modulo,
            "0",
        ),
    ];
    for (left, right, operation, expected) in cases {
        assert_eq!(arithmetic(left, right, operation), expected);
    }
}

#[test]
fn nonnegative_power_matches_checked_i128_exponentiation() {
    let cases = [
        ("0", "0", "1"),
        ("0", "19", "0"),
        ("1", "9999999999999999999999999999999999999999", "1"),
        ("-1", "9999999999999999999999999999999999999999", "-1"),
        ("-1", "10000000000000000000000000000000000000000", "1"),
        ("2", "10", "400"),
        ("-2", "9", "-200"),
        ("-2", "10", "400"),
        ("7", "8", "57f6c1"),
    ];
    for (base, exponent, expected) in cases {
        assert_eq!(arithmetic(base, exponent, BinaryOperation::Power), expected);
    }

    let mut state = 0x9e3779b97f4a7c15_u64;
    for _ in 0..100 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let base = (state % 21) as i128 - 10;
        let exponent = (state.rotate_left(23) % 9) as u32;
        let expected = base.checked_pow(exponent).unwrap();
        assert_eq!(
            arithmetic(
                &base.to_string(),
                &exponent.to_string(),
                BinaryOperation::Power
            ),
            signed_hex(expected)
        );
    }
}

#[test]
fn every_integer_arithmetic_slice_charges_at_most_one_work() {
    let cases = [
        (
            "123456789012345678901234567890",
            "-98765432109876543210",
            BinaryOperation::Subtract,
        ),
        (
            "12345678901234567890",
            "98765432109876543210",
            BinaryOperation::Multiply,
        ),
        (
            "123456789012345678901234567890",
            "9876543210987654321",
            BinaryOperation::FloorDivide,
        ),
        (
            "123456789012345678901234567890",
            "9876543210987654321",
            BinaryOperation::Modulo,
        ),
        ("7", "31", BinaryOperation::Power),
    ];
    for (left, right, operation) in cases {
        let mut kernel = Kernel::new(limits());
        let root = kernel.root();
        let left = kernel.parse_decimal(root, left).unwrap();
        let right = kernel.parse_decimal(root, right).unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut job = make_job(left, right, operation, &mut meter).unwrap();
        let output = loop {
            let before = meter.account_work(root).unwrap();
            let progress = job
                .step(&mut meter)
                .unwrap_or_else(|error| panic!("{operation:?}: {error:?}"));
            assert!(
                meter.account_work(root).unwrap() - before <= 1,
                "{operation:?} charged an unbounded slice"
            );
            if let Progress::Done(handle) = progress {
                break handle;
            }
        };
        meter.release(output).unwrap();
        meter.release(left).unwrap();
        meter.release(right).unwrap();
    }

    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let input = kernel.parse_decimal(root, "12345678901234567890").unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = BigIntNegateJob::new(input, &mut meter).unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = job.step(&mut meter).unwrap();
        assert!(meter.account_work(root).unwrap() - before <= 1);
        if let Progress::Done(output) = progress {
            meter.release(output).unwrap();
            break;
        }
    }
    meter.release(input).unwrap();
}

#[test]
fn every_arithmetic_instruction_has_an_exact_runtime_work_boundary() {
    let sources = [
        "result = 123456789 - 23456789\n",
        "result = -12345678901234567890\n",
        "result = 123456789 * 987654321\n",
        "result = -12345678901234567890 // 987654321\n",
        "result = -12345678901234567890 % 987654321\n",
        "result = 7 ** 10\n",
    ];
    for source in sources {
        let (_, required) = execute_with_limits(source, limits()).unwrap();
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required - 1),
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted, "{source:?}");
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
fn integer_bit_limits_reject_products_and_powers_without_leaks() {
    for source in [
        "result = 4294967295 * 4294967295\n",
        "result = 2 ** 33\n",
        "result = 3 ** 3\n",
        "result = 2 ** 9999999999999999999999999999999999999999\n",
    ] {
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_integer_bits: if source.contains("3 ** 3") {
                    4
                } else if source.contains("999999") {
                    160
                } else {
                    32
                },
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted, "{source:?}");
        assert_eq!(
            error.resource,
            Some(ResourceKind::IntegerBits),
            "{source:?}"
        );
    }
    let (stdout, _) = execute_with_limits(
        "print(3 ** 3)\nprint(1 ** 9999999999999999999999999999999999999999)\nprint(0 ** 9999999999999999999999999999999999999999)\n",
        ResourceLimits {
            max_integer_bits: 160,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "27\n1\n0\n");
}

#[test]
fn zero_division_negative_power_and_operand_types_have_stable_errors() {
    for (source, kind) in [
        ("print(1 // 0)\n", ErrorKind::ZeroDivision),
        ("print(1 % 0)\n", ErrorKind::ZeroDivision),
        ("print(-True)\n", ErrorKind::TypeError),
        ("print(True * 2)\n", ErrorKind::TypeError),
        ("print('2' // 2)\n", ErrorKind::TypeError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
    assert_eq!(execute("print(2 ** -1)\n").unwrap(), "0.5\n");
}

#[test]
fn pending_arithmetic_jobs_release_all_temporary_objects_on_abort() {
    for (left, right, operation) in [
        (
            "12345678901234567890",
            "98765432109876543210",
            BinaryOperation::Subtract,
        ),
        (
            "12345678901234567890",
            "98765432109876543210",
            BinaryOperation::Multiply,
        ),
        (
            "123456789012345678901234567890",
            "9876543210987654321",
            BinaryOperation::FloorDivide,
        ),
        (
            "123456789012345678901234567890",
            "9876543210987654321",
            BinaryOperation::Modulo,
        ),
        ("7", "31", BinaryOperation::Power),
    ] {
        let mut kernel = Kernel::new(limits());
        let root = kernel.root();
        let left = kernel.parse_decimal(root, left).unwrap();
        let right = kernel.parse_decimal(root, right).unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut job = make_job(left, right, operation, &mut meter).unwrap();
        for _ in 0..3 {
            if matches!(job.step(&mut meter).unwrap(), Progress::Done(_)) {
                panic!("test operation finished before abort");
            }
        }
        job.abort(&mut meter).unwrap();
        meter.release(left).unwrap();
        meter.release(right).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "{operation:?}");
    }
}

#[test]
fn unary_and_power_recursion_respect_the_compile_nesting_limit() {
    for source in [
        format!("result = {}1\n", "-".repeat(9)),
        "result = 1 ** 1 ** 1 ** 1 ** 1 ** 1\n".to_owned(),
    ] {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let error = kernel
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
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn nested_integer_arithmetic_charges_child_and_all_ancestors() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('result = 123456789 * 987654321')\noutput = vm.run()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let handle = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(handle).unwrap().child_account().unwrap();
    let child_work = meter.account_work(child).unwrap();
    let root_work = meter.account_work(root).unwrap();
    assert!(child_work > 0);
    assert!(root_work > child_work);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn identical_integer_programs_have_identical_results_and_work() {
    let source = "a = 12345678901234567890\nb = 987654321\nresult = -(a * b) + 2 ** 31\nprint(result // b)\nprint(result % b)\n";
    let first = execute_with_limits(source, limits()).unwrap();
    let second = execute_with_limits(source, limits()).unwrap();
    assert_eq!(first, second);
}
