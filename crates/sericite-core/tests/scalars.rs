use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compare::CompareJob;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::isa::CompareOp;
use sericite_core::job::{Job, Progress};
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn kernel() -> Kernel {
    Kernel::new(ResourceLimits {
        max_work: None,
        max_integer_bits: 256,
        ..ResourceLimits::default()
    })
}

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
fn none_bool_and_not_follow_reference_truthiness() {
    let stdout = execute(
        "print(None)\nprint(True)\nprint(False)\nprint(not None)\nprint(not False)\nprint(not True)\nprint(not 0)\nprint(not 42)\nprint(not not 0)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "None\nTrue\nFalse\nTrue\nTrue\nFalse\nTrue\nFalse\nFalse\n"
    );
}

#[test]
fn scalar_equality_and_integer_ordering_match_reference_rules() {
    let stdout = execute(
        "print(None == None)\nprint(None != False)\nprint(True == True)\nprint(True != False)\nprint(True == 1)\nprint(False == 0)\nprint(1 == 1)\nprint(1 != 2)\nprint(1 < 2)\nprint(2 <= 2)\nprint(3 > 2)\nprint(3 >= 4)\nprint(not 1 + 1 == 2)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "True\nTrue\nTrue\nTrue\nFalse\nFalse\nTrue\nTrue\nTrue\nTrue\nTrue\nFalse\nFalse\n"
    );
}

#[test]
fn large_integer_comparisons_cover_multiple_limbs() {
    let stdout = execute(
        "left = 18446744073709551615\nright = left + 1\nprint(left < right)\nprint(right > left)\nprint(left <= left)\nprint(left == right)\nprint(left != right)\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nTrue\nTrue\nFalse\nTrue\n");
}

#[test]
fn bool_arithmetic_and_non_integer_ordering_are_type_errors() {
    for source in [
        "print(True + 1)\n",
        "print(None < None)\n",
        "print(True < False)\n",
        "print(1 < True)\n",
        "print(None >= 0)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
}

#[test]
fn chained_comparison_and_literal_assignment_are_syntax_errors_without_leaks() {
    for source in [
        "print(1 < 2 < 3)\n",
        "True = 1\n",
        "None = 0\n",
        "not = 1\n",
        "print(1 + not)\n",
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
fn immediate_constants_and_results_do_not_create_heap_objects() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "value = True\nprint(None)\nprint(not value)\n",
            CompileLimits::default(),
        )
        .unwrap();
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"None\nFalse\n");
    assert_eq!(meter.account_work(root).unwrap(), 31);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn bigint_comparison_has_an_exact_work_boundary() {
    let source =
        "left = 18446744073709551615\nright = left + 1\nresult = left == right\nprint(result)\n";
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
    assert_eq!(stdout, "False\n");
}

#[test]
fn every_bigint_comparison_slice_charges_at_most_one_work() {
    let mut kernel = kernel();
    let root = kernel.root();
    let left = kernel
        .parse_decimal(root, "123456789012345678901234567890")
        .unwrap();
    let right = kernel
        .parse_decimal(root, "123456789012345678901234567891")
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = CompareJob::new(
        Value::BigInt(left),
        Value::BigInt(right),
        CompareOp::Less,
        &mut meter,
    )
    .unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = job.step(&mut meter).unwrap();
        assert!(meter.account_work(root).unwrap() - before <= 1);
        if let Progress::Done(result) = progress {
            assert!(result);
            break;
        }
    }
    meter.release(left).unwrap();
    meter.release(right).unwrap();
}

#[test]
fn bigint_comparisons_match_i128_on_deterministic_signed_values() {
    let operations = [
        CompareOp::Equal,
        CompareOp::NotEqual,
        CompareOp::Less,
        CompareOp::LessEqual,
        CompareOp::Greater,
        CompareOp::GreaterEqual,
    ];
    let mut state = 0xd1b54a32d192ed03_u64;
    for _ in 0..200 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let left = state as i64 as i128;
        let right = state.rotate_left(17) as i64 as i128;
        let mut kernel = kernel();
        let root = kernel.root();
        let left_handle = kernel.parse_decimal(root, &left.to_string()).unwrap();
        let right_handle = kernel.parse_decimal(root, &right.to_string()).unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        for op in operations {
            let mut job = CompareJob::new(
                Value::BigInt(left_handle),
                Value::BigInt(right_handle),
                op,
                &mut meter,
            )
            .unwrap();
            let actual = loop {
                if let Progress::Done(result) = job.step(&mut meter).unwrap() {
                    break result;
                }
            };
            let expected = match op {
                CompareOp::Equal => left == right,
                CompareOp::NotEqual => left != right,
                CompareOp::Less => left < right,
                CompareOp::LessEqual => left <= right,
                CompareOp::Greater => left > right,
                CompareOp::GreaterEqual => left >= right,
            };
            assert_eq!(actual, expected, "{left} {op:?} {right}");
        }
        meter.release(left_handle).unwrap();
        meter.release(right_handle).unwrap();
    }
}

#[test]
fn empty_constructors_and_str_conversion_contract_remain_available() {
    let stdout = execute("print([int(), float(), str(), bool(), list(), tuple(), dict()])\nprint(str(12), str(None), repr(str()))\n").unwrap();
    assert_eq!(stdout, "[0, 0.0, '', False, [], (), {}]\n12 None ''\n");
    for source in ["str(1, 2)\n", "str(*[1, 2])\n"] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
}
