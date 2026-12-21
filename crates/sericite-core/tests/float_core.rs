use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::float::{
    CANONICAL_NAN, FloatFromIntegerJob, FloatToIntegerJob, NumericJob, NumericOperation, from_bits,
};
use sericite_core::float_parse::FloatParseJob;
use sericite_core::float_render::FloatRenderJob;
use sericite_core::job::{Job, Progress};
use sericite_core::value::Value;

fn kernel() -> Kernel {
    Kernel::new(ResourceLimits {
        max_work: None,
        max_integer_bits: 20000,
        ..ResourceLimits::default()
    })
}

fn parse(text: &str) -> u64 {
    let mut kernel = kernel();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = FloatParseJob::new(text, &mut meter).unwrap();
    let result = loop {
        match job.step(&mut meter) {
            Ok(Progress::Continue) => {}
            Ok(Progress::Done(bits)) => break bits,
            Err(error) => {
                job.abort(&mut meter).unwrap();
                panic!("{text:?}: {error:?}");
            }
        }
    };
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "{text:?}");
    result
}

fn render(bits: u64) -> String {
    let mut kernel = kernel();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = FloatRenderJob::new(bits, &mut meter).unwrap();
    let text = loop {
        match job.step(&mut meter) {
            Ok(Progress::Continue) => {}
            Ok(Progress::Done(text)) => break text,
            Err(error) => {
                job.abort(&mut meter).unwrap();
                panic!("{bits:016x}: {error:?}");
            }
        }
    };
    let result = String::from_utf8(text.as_bytes().to_vec()).unwrap();
    text.dispose(&mut meter);
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    result
}

fn convert_integer(text: &str) -> u64 {
    let mut kernel = kernel();
    let root = kernel.root();
    let input = kernel.parse_decimal(root, text).unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = FloatFromIntegerJob::new(input, &mut meter).unwrap();
    let result = loop {
        if let Progress::Done(bits) = job.step(&mut meter).unwrap() {
            break bits;
        }
    };
    meter.release(input).unwrap();
    result
}

fn to_integer(bits: u64) -> String {
    let mut kernel = kernel();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = FloatToIntegerJob::new(bits, &mut meter).unwrap();
    let output = loop {
        if let Progress::Done(handle) = job.step(&mut meter).unwrap() {
            break handle;
        }
    };
    let result = meter.bigint(output).unwrap().to_hex();
    meter.release(output).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    result
}

fn numeric(left: Value, right: Value, operation: NumericOperation) -> u64 {
    let mut kernel = kernel();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = NumericJob::new(left, right, operation, &mut meter).unwrap();
    loop {
        if let Progress::Done(bits) = job.step(&mut meter).unwrap() {
            return bits;
        }
    }
}

#[test]
fn float_rendering_uses_shortest_python_compatible_surface() {
    let cases = [
        (0.0, "0.0"),
        (-0.0, "-0.0"),
        (0.5, "0.5"),
        (1.0, "1.0"),
        (1000.0, "1000.0"),
        (1e15, "1000000000000000.0"),
        (1e16, "1e+16"),
        (1e-4, "0.0001"),
        (1e-5, "1e-05"),
        (f64::INFINITY, "inf"),
        (f64::NEG_INFINITY, "-inf"),
        (f64::NAN, "nan"),
        (f64::from_bits(1), "5e-324"),
        (f64::MAX, "1.7976931348623157e+308"),
        (0.1, "0.1"),
        (1.2345678901234567, "1.2345678901234567"),
    ];
    for (value, expected) in cases {
        assert_eq!(render(value.to_bits()), expected, "{value:?}");
    }
}

#[test]
fn rendered_floats_round_trip_on_deterministic_binary64_values() {
    let mut state = 0xd1b54a32d192ed03_u64;
    for _ in 0..150 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bits = state;
        if bits & 0x7ff0_0000_0000_0000 == 0x7ff0_0000_0000_0000 {
            continue;
        }
        let text = render(bits);
        assert_eq!(parse(&text), bits, "{bits:016x} rendered as {text}");
    }
}

#[test]
fn decimal_float_parsing_matches_binary64_oracle_on_boundaries() {
    let cases = [
        "0",
        "-0",
        ".5",
        "1.",
        "1e3",
        "1e-3",
        "1e-3 \t",
        "\u{a0}+1e3\u{2000}",
        "\u{85}-1e-3\u{3000}",
        "0.1",
        "0.2",
        "0.3",
        "2.2250738585072014e-308",
        "5e-324",
        "4e-324",
        "2.4703282292062327e-324",
        "2.4703282292062328e-324",
        "1.7976931348623157e308",
        "1.7976931348623159e308",
        "9007199254740991",
        "9007199254740992",
        "9007199254740993",
        "9007199254740995",
        "1.00000000000000011102230246251565404236316680908203125",
        "1.00000000000000011102230246251565404236316680908203126",
    ];
    for text in cases {
        let expected = text.trim().parse::<f64>().unwrap().to_bits();
        assert_eq!(parse(text), expected, "{text:?}");
    }
}

#[test]
fn special_float_text_is_owned_and_normalized() {
    assert_eq!(parse("  NaN  "), CANONICAL_NAN);
    assert_eq!(parse("\u{2000}NaN\u{a0}"), CANONICAL_NAN);
    assert_eq!(parse("-Infinity"), f64::NEG_INFINITY.to_bits());
    assert_eq!(parse("\u{a0}-Infinity\u{85}"), f64::NEG_INFINITY.to_bits());
    assert_eq!(parse("+inf"), f64::INFINITY.to_bits());
    assert_eq!(parse("\u{2000}+inf\u{3000}"), f64::INFINITY.to_bits());
    assert_eq!(parse("1e999999999999999999999"), f64::INFINITY.to_bits());
    assert_eq!(parse("-1e-999999999999999999999"), (-0.0_f64).to_bits());
    for text in [
        "",
        "\u{a0}\u{3000}",
        "--1",
        "1e",
        "1e+",
        "1e+ ",
        "1e- ",
        "1e+\u{a0}",
        "1e-\u{85}",
        "1e+\u{2000}",
        "1e-\u{3000}",
        ".",
        "nonsense",
        "1 2",
        "1\u{a0}2",
        "\u{661}",
    ] {
        let mut kernel = kernel();
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut job = FloatParseJob::new(text, &mut meter).unwrap();
        let error = loop {
            match job.step(&mut meter) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(_)) => panic!("{text:?} unexpectedly parsed"),
                Err(error) => break error,
            }
        };
        assert_eq!(
            error.kind(),
            sericite_core::error::ErrorKind::ConversionError
        );
        job.abort(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}

#[test]
fn decimal_float_parsing_matches_oracle_on_deterministic_patterns() {
    let mut state = 0x9e3779b97f4a7c15_u64;
    for _ in 0..300 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let text = format!(
            "{}.{}e{}",
            state,
            state.rotate_left(13),
            (state % 640) as i32 - 320
        );
        assert_eq!(
            parse(&text),
            text.parse::<f64>().unwrap().to_bits(),
            "{text}"
        );
    }
}

#[test]
fn integer_to_float_uses_round_to_nearest_ties_to_even() {
    let cases = [
        "0",
        "1",
        "-1",
        "9007199254740991",
        "9007199254740992",
        "9007199254740993",
        "9007199254740994",
        "9007199254740995",
        "18446744073709551615",
        "340282366920938463463374607431768211455",
    ];
    for text in cases {
        let expected = if let Some(text) = text.strip_prefix('-') {
            -(text.parse::<u128>().unwrap() as f64)
        } else {
            text.parse::<u128>().unwrap() as f64
        };
        assert_eq!(convert_integer(text), expected.to_bits(), "{text}");
    }
}

#[test]
fn float_to_integer_truncates_toward_zero_across_binary_exponents() {
    for value in [
        0.0_f64,
        -0.0,
        0.5,
        -0.5,
        1.9,
        -1.9,
        4294967295.5,
        1e30,
        -1e30,
    ] {
        let expected = value.trunc();
        let expected = if expected == 0.0 {
            "0".to_owned()
        } else if expected < 0.0 {
            format!("-{:x}", -(expected as i128))
        } else {
            format!("{:x}", expected as i128)
        };
        assert_eq!(to_integer(value.to_bits()), expected, "{value}");
    }
}

#[test]
fn float_parse_render_and_numeric_slices_charge_at_most_one_work() {
    let mut kernel = kernel();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut parse_job = FloatParseJob::new(
        "123456789012345678901234567890.12345678901234567890e-20",
        &mut meter,
    )
    .unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = parse_job.step(&mut meter).unwrap();
        let used = meter.account_work(root).unwrap() - before;
        if used > 1 {
            panic!("parse slice used {used}: {parse_job:?}");
        }
        if let Progress::Done(_) = progress {
            break;
        }
    }

    let mut render_job = FloatRenderJob::new(f64::MAX.to_bits(), &mut meter).unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = render_job.step(&mut meter).unwrap();
        let used = meter.account_work(root).unwrap() - before;
        if used > 1 {
            panic!("render slice used {used}: {render_job:?}");
        }
        if let Progress::Done(text) = progress {
            text.dispose(&mut meter);
            break;
        }
    }

    let mut numeric_job = NumericJob::new(
        Value::Float(2.0_f64.to_bits()),
        Value::Float(0.3_f64.to_bits()),
        NumericOperation::Power,
        &mut meter,
    )
    .unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = numeric_job.step(&mut meter).unwrap();
        assert!(meter.account_work(root).unwrap() - before <= 1);
        if let Progress::Done(_) = progress {
            break;
        }
    }
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn aborting_float_parse_and_render_releases_all_temporary_storage() {
    let mut kernel = kernel();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut parse_job = FloatParseJob::new("12345.6789e-100", &mut meter).unwrap();
    for _ in 0..20 {
        parse_job.step(&mut meter).unwrap();
    }
    parse_job.abort(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

    let mut render_job = FloatRenderJob::new(f64::MAX.to_bits(), &mut meter).unwrap();
    for _ in 0..20 {
        render_job.step(&mut meter).unwrap();
    }
    render_job.abort(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn float_modulo_matches_fmod_with_reference_sign_correction() {
    let mut state = 0x4d595df4d0f33173_u64;
    for _ in 0..200 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let left = f64::from_bits(state & 0x7fef_ffff_ffff_ffff);
        let right = f64::from_bits(state.rotate_left(21) & 0x7fef_ffff_ffff_ffff);
        if !left.is_finite() || !right.is_finite() || right == 0.0 {
            continue;
        }
        let mut expected = left % right;
        if expected != 0.0 && expected.is_sign_negative() != right.is_sign_negative() {
            expected += right;
        } else if expected == 0.0 {
            expected = if right.is_sign_negative() { -0.0 } else { 0.0 };
        }
        let actual = numeric(
            Value::Float(left.to_bits()),
            Value::Float(right.to_bits()),
            NumericOperation::Modulo,
        );
        assert_eq!(
            from_bits(actual).to_bits(),
            expected.to_bits(),
            "{left} % {right}"
        );
    }
}

#[test]
fn numeric_arithmetic_and_integer_powers_use_binary64() {
    let cases: [(f64, f64, NumericOperation, f64); 7] = [
        (1.0, 0.5, NumericOperation::Add, 1.5),
        (7.0, 2.0, NumericOperation::Divide, 3.5),
        (-7.0, 2.0, NumericOperation::FloorDivide, -4.0),
        (-7.0, 2.0, NumericOperation::Modulo, 1.0),
        (2.0, -2.0, NumericOperation::Power, 0.25),
        (4.0, 0.5, NumericOperation::Power, 2.0),
        (2.0, 3.0, NumericOperation::Power, 8.0),
    ];
    for (left, right, operation, expected) in cases {
        let actual = numeric(
            Value::Float(left.to_bits()),
            Value::Float(right.to_bits()),
            operation,
        );
        assert_eq!(
            from_bits(actual).to_bits(),
            expected.to_bits(),
            "{left} {operation:?} {right}"
        );
    }
}
