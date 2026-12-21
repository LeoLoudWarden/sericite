use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::vm::RegisterVm;

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(source, limits()).map(|(stdout, _)| stdout)
}

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
        max_integer_bits: 20000,
        ..ResourceLimits::default()
    }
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
fn float_literals_and_special_values_render_with_owned_rules() {
    let stdout = execute(
        "print(.5)\nprint(1.)\nprint(1e3)\nprint(-0.0)\nprint(1e-5)\nprint(1e16)\nprint(float('nan'))\nprint(float('-inf'))\nprint(float(' INFINITY '))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "0.5\n1.0\n1000.0\n-0.0\n1e-05\n1e+16\nnan\n-inf\ninf\n"
    );
}

#[test]
fn small_decimal_powers_render_without_carry_panics() {
    let source = (1..=24)
        .map(|exponent| format!("print(1e-{exponent})\n"))
        .collect::<String>();
    let expected = (1..=24)
        .map(|exponent| match exponent {
            1 => "0.1\n".to_owned(),
            2 => "0.01\n".to_owned(),
            3 => "0.001\n".to_owned(),
            4 => "0.0001\n".to_owned(),
            _ => format!("1e-{exponent:02}\n"),
        })
        .collect::<String>();
    assert_eq!(execute(&source).unwrap(), expected);
}

#[test]
fn mixed_arithmetic_division_and_power_match_reference() {
    let stdout = execute(
        "print(1 + 0.5)\nprint(7 / 2)\nprint(-7.0 // 2)\nprint(-7.0 % 2)\nprint(2 ** -2)\nprint(4 ** 0.5)\nprint(2 ** 0.5)\nprint(2.0 ** 3)\nprint(3 * 0.25)\nprint(5.5 - 2)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "1.5\n3.5\n-4.0\n1.0\n0.25\n2.0\n1.4142135623730951\n8.0\n0.75\n3.5\n"
    );
}

#[test]
fn numeric_constructors_cover_defaults_scalars_and_text() {
    let stdout = execute(
        "print(int())\nprint(float())\nprint(bool())\nprint(int('  -42  '))\nprint(int(3.9))\nprint(int(-3.9))\nprint(int(True))\nprint(float('0.5'))\nprint(float(2))\nprint(float(False))\nprint(bool(0.0))\nprint(bool(-0.0))\nprint(bool(float('nan')))\nprint(bool(''))\nprint(bool('x'))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "0\n0.0\nFalse\n-42\n3\n-3\n1\n0.5\n2.0\n0.0\nFalse\nFalse\nTrue\nFalse\nTrue\n"
    );
}

#[test]
fn numeric_text_uses_string_whitespace_at_both_ends() {
    let stdout = execute(
        "print(int('\\u00a0+42\\u0085'))\nprint(int('\\u2000-7\\u3000'))\nprint(float('\\u00a0+1.25e+2\\u0085'))\nprint(float('\\u2000-2.5e-2\\u3000'))\nprint(float('\\u00a0+Infinity\\u2000'))\nprint(float('\\u0085-inf\\u3000'))\nprint(float('\\u2000NaN\\u00a0'))\n",
    )
    .unwrap();
    assert_eq!(stdout, "42\n-7\n125.0\n-0.025\ninf\n-inf\nnan\n");
}

#[test]
fn numeric_text_rejects_missing_digits_internal_whitespace_and_non_ascii_digits() {
    for source in [
        "print(int('\\u00a0\\u0085'))\n",
        "print(float('\\u2000\\u3000'))\n",
        "print(float('\\u00a0.\\u3000'))\n",
        "print(int('1\\u00a02'))\n",
        "print(float('1\\u00852'))\n",
        "print(float('1.\\u20002'))\n",
        "print(int('\\u0661'))\n",
        "print(float('\\uff11'))\n",
        "print(int('1_0'))\n",
        "print(float('1_0'))\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ConversionError, "{source:?}");
    }
}

#[test]
fn float_exponent_requires_a_digit_before_any_trailing_whitespace() {
    for (sign, whitespace) in [
        ("+", " "),
        ("-", " "),
        ("+", "\\u00a0"),
        ("-", "\\u0085"),
        ("+", "\\u2000"),
        ("-", "\\u3000"),
    ] {
        let source = format!("print(float('1e{sign}{whitespace}'))\n");
        let error = execute(&source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ConversionError, "{source:?}");
    }
}

#[test]
fn float_binary_decomposition_preserves_raw_binary64_fields() {
    let stdout = execute(
        "print(tuple.from_float(0.0))\nprint(tuple.from_float(-0.0))\nprint(tuple.from_float(1.0))\nprint(tuple.from_float(-2.5))\nprint(tuple.from_float(5e-324))\nprint(tuple.from_float(float('inf')))\nprint(tuple.from_float(float('-inf')))\nprint(tuple.from_float(float('nan')))\nprint(tuple.from_float(value=1.0))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "(0, 0, 0)\n(1, 0, 0)\n(0, 1023, 0)\n(1, 1024, 1125899906842624)\n(0, 0, 1)\n(0, 2047, 0)\n(1, 2047, 0)\n(0, 2047, 2251799813685248)\n(0, 1023, 0)\n"
    );
}

#[test]
fn decomposed_float_fields_are_stable_structural_dict_keys() {
    let stdout = execute(
        "values = {}\nvalues[tuple.from_float(0.0)] = 'positive zero'\nvalues[tuple.from_float(-0.0)] = 'negative zero'\nnan = float('nan')\nvalues[tuple.from_float(nan)] = 'nan'\nprint(len(values))\nprint(values[tuple.from_float(0.0)])\nprint(values[tuple.from_float(-0.0)])\nprint(values[tuple.from_float(float('nan'))])\nprint(0.0 == -0.0)\nprint(nan == nan)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "3\npositive zero\nnegative zero\nnan\nTrue\nFalse\n"
    );
}

#[test]
fn float_binary_decomposition_rejects_other_types_and_respects_limits() {
    for source in [
        "tuple.from_float()\n",
        "tuple.from_float(1)\n",
        "tuple.from_float(True)\n",
        "tuple.from_float(None)\n",
        "tuple.from_float(1.0, 2.0)\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
    let error = execute_with_limits(
        "result = tuple.from_float(1.5)\n",
        ResourceLimits {
            max_integer_bits: 10,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::IntegerBits));
    let error = execute_with_limits(
        "result = tuple.from_float(1.5)\n",
        ResourceLimits {
            max_sequence_length: 2,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
}

#[test]
fn mixed_comparison_does_not_round_large_integers() {
    let stdout = execute(
        "print(1 == 1.0)\nprint(9007199254740992 == 9007199254740992.0)\nprint(9007199254740993 == 9007199254740992.0)\nprint(9007199254740993 > 9007199254740992.0)\nprint(0.5 < 1)\nprint(-0.5 > -1)\nprint(-0.0 == 0)\nnan = float('nan')\nprint(nan == nan)\nprint(nan != nan)\nprint(nan < 1)\nprint(float('inf') > 999999999999999999999999999999)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "True\nTrue\nFalse\nTrue\nTrue\nTrue\nTrue\nFalse\nTrue\nFalse\nTrue\n"
    );
}

#[test]
fn negative_huge_integer_powers_keep_unit_parity_and_signed_zero() {
    let huge = "9999999999999999999999999999999999999999";
    let even = "10000000000000000000000000000000000000000";
    let source = format!(
        "print(1 ** -{huge})\nprint((-1) ** -{huge})\nprint((-1) ** -{even})\nprint(2 ** -{huge})\nprint((-2) ** -{huge})\n"
    );
    assert_eq!(execute(&source).unwrap(), "1.0\n-1.0\n1.0\n0.0\n-0.0\n");
}

#[test]
fn numeric_errors_have_stable_owned_kinds() {
    for (source, kind) in [
        ("print(1 / 0)\n", ErrorKind::ZeroDivision),
        ("print(1.0 // 0)\n", ErrorKind::ZeroDivision),
        ("print(1.0 % 0.0)\n", ErrorKind::ZeroDivision),
        ("print(0 ** -1)\n", ErrorKind::ZeroDivision),
        ("print(0.0 ** -1)\n", ErrorKind::ZeroDivision),
        ("print((-1) ** 0.5)\n", ErrorKind::TypeError),
        ("print(2.0 ** 10000)\n", ErrorKind::ConversionError),
        ("print(int(float('nan')))\n", ErrorKind::ConversionError),
        ("print(int(float('inf')))\n", ErrorKind::ConversionError),
        ("print(int('12x'))\n", ErrorKind::ConversionError),
        ("print(float('12x'))\n", ErrorKind::ConversionError),
        ("print(int(None))\n", ErrorKind::TypeError),
        ("print(float(None))\n", ErrorKind::TypeError),
        ("print(True + 1.0)\n", ErrorKind::TypeError),
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, kind, "{source:?}");
    }
}

#[test]
fn float_programs_have_exact_runtime_work_boundaries() {
    for source in [
        "print(0.1 + 0.2)\n",
        "print(2.0 ** 10)\n",
        "print(int('12345678901234567890'))\n",
        "print(float('2.2250738585072014e-308'))\n",
        "print(int(1e30))\n",
        "print(tuple.from_float(1.5))\n",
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
        assert_eq!(error.resource, Some(ResourceKind::Work), "{source:?}");
        let (stdout, accepted) = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required),
                ..limits()
            },
        )
        .unwrap();
        assert_eq!(accepted, required, "{source:?}");
        assert!(!stdout.is_empty());
    }
}

#[test]
fn float_results_and_work_are_deterministic() {
    let source = "value = 1.2345678901234567e-200 ** 0.3\nprint(value)\nprint(float('9007199254740993'))\nprint(int(value))\n";
    let first = execute_with_limits(source, limits()).unwrap();
    let second = execute_with_limits(source, limits()).unwrap();
    assert_eq!(first, second);
}

#[test]
fn float_stdout_has_an_exact_octet_boundary() {
    let source = "print(1.7976931348623157e308)\n";
    let stdout = execute(source).unwrap();
    let output = stdout.len() as u64;
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_output_octets: Some(output - 1),
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
    let (accepted, _) = execute_with_limits(
        source,
        ResourceLimits {
            max_output_octets: Some(output),
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(accepted, stdout);
}

#[test]
fn nested_float_work_charges_child_and_ancestors() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('print(0.1 + 0.2)')\noutput = vm.run()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(String::from_utf8(vm.stdout().bytes()).unwrap(), "");
    let handle = vm
        .register(&program, "vm")
        .and_then(sericite_core::value::Value::as_vm)
        .unwrap();
    let child = meter.vm(handle).unwrap().child_account().unwrap();
    let child_work = meter.account_work(child).unwrap();
    assert!(child_work > 0);
    assert!(meter.account_work(root).unwrap() > child_work);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn conversion_failure_during_a_pending_call_releases_all_live_objects() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: Some(20),
        ..limits()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "value = float('12345678901234567890.5')\nprint(value)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
