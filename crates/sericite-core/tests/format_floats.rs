use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::format_float::FloatFormatJob;
use sericite_core::format_spec::FormatSpec;
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn format_bits(bits: u64, presentation: u8, precision: Option<u64>) -> String {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = FloatFormatJob::new(
        Value::Float(bits),
        FormatSpec {
            presentation,
            precision,
            ..FormatSpec::default()
        },
        &mut meter,
    )
    .unwrap();
    let output = loop {
        match job.step(&mut meter).unwrap() {
            Progress::Continue => {}
            Progress::Done(handle) => break handle,
        }
    };
    let text = String::from_utf8(meter.string(output).unwrap().as_bytes().to_vec()).unwrap();
    meter.release(output).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    text
}

fn session(source: &str, work: Option<u64>) -> HostSession {
    HostSession::new(
        source,
        ResourceLimits {
            max_work: work,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap()
}

fn execute(source: &str) -> String {
    let mut session = session(source, None);
    session.resume().unwrap();
    let output = String::from_utf8(session.view().unwrap().stdout).unwrap();
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    output
}

#[test]
fn float_format_has_an_exact_runtime_work_boundary() {
    let source = "value = 3.14159\nwidth = 10\nresult = f\"{value:{width}.2f}\"\nprint(result)\n";
    let mut baseline = session(source, None);
    baseline.resume().unwrap();
    let required = baseline.view().unwrap().work;
    assert_eq!(baseline.view().unwrap().stdout, b"      3.14\n");
    baseline.dispose().unwrap();

    let mut denied = session(source, Some(required - 1));
    let error = denied.resume().unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);

    let mut accepted = session(source, Some(required));
    accepted.resume().unwrap();
    assert_eq!(accepted.view().unwrap().work, required);
    assert_eq!(accepted.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn common_float_formats_fit_exact_result_limits() {
    let cases = [
        ("result = f\"{1.0:f}\"\nprint(result)\n", "1.000000\n"),
        ("result = f\"{1.0:e}\"\nprint(result)\n", "1.000000e+00\n"),
        ("result = f\"{1.25:.2}\"\nprint(result)\n", "1.2\n"),
        ("result = f\"{0.00123:.0g}\"\nprint(result)\n", "0.001\n"),
        (
            "result = f\"{1234.5:011,.2f}\"\nprint(result)\n",
            "0,001,234.50\n",
        ),
    ];
    for (source, expected) in cases {
        let text_limit = expected.len() as u64 - 1;
        let mut accepted = HostSession::new(
            source,
            ResourceLimits {
                max_text_codepoints: text_limit,
                ..ResourceLimits::default()
            },
            CompileLimits::default(),
            false,
        )
        .unwrap();
        accepted.resume().unwrap();
        assert_eq!(accepted.view().unwrap().stdout, expected.as_bytes());
        accepted.dispose().unwrap();

        let mut denied = HostSession::new(
            source,
            ResourceLimits {
                max_text_codepoints: text_limit - 1,
                ..ResourceLimits::default()
            },
            CompileLimits::default(),
            false,
        )
        .unwrap();
        let error = denied.resume().unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
        assert_eq!(denied.dispose().unwrap().live_heap_bytes, 0);
    }
}

#[test]
fn float_format_work_scales_with_actual_padding_width() {
    let mut work = Vec::new();
    for width in [10, 1000] {
        let source = format!("value = 1.25\nresult = f\"{{value:{width}.2f}}\"\nprint(result)\n");
        let mut session = session(&source, None);
        session.resume().unwrap();
        assert_eq!(session.view().unwrap().stdout.len(), width + 1);
        work.push(session.view().unwrap().work);
        session.dispose().unwrap();
    }
    assert!(work[1] > work[0]);
}

#[test]
fn carry_normalization_survives_collection_between_instructions() {
    let source =
        "value = 99.9\nwidth = 8\nresult = f\"pre{value:{width}.2g}post\"\nprint(result)\n";
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        assert_eq!(kernel.engine_scratch_used(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(vm.stdout().bytes(), b"pre   1e+02post\n");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_float_format_prefix_releases_live_state() {
    let source =
        "value = 99.9\nwidth = 8\nresult = f\"pre{value:{width}.2g}post\"\nprint(result)\n";
    let mut completed = session(source, None);
    let mut steps = 0;
    loop {
        steps += 1;
        if completed.step().unwrap() == Progress::Done(()) {
            break;
        }
    }
    assert_eq!(completed.dispose().unwrap().live_heap_bytes, 0);
    for slices in 0..=steps {
        let mut session = session(source, None);
        for _ in 0..slices {
            if session.step().unwrap() == Progress::Done(()) {
                break;
            }
        }
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }
}

#[test]
fn float_grouping_accepts_underscore_and_groups_numeric_zeroes() {
    let source = concat!(
        "print(f\"{1234.5:012,.2f}|{1234.5:012_.2f}\")\n",
        "print(f\"{1234.5:011,.2f}|{1234.5:08,}\")\n",
        "print(f\"{-1234.5:013,.2f}|{1234.5:+013_.2f}\")\n",
        "print(f\"{1234.5:*=12,.2f}|{1234.5:012_.2e}\")\n",
        "print(f\"{float('inf'):#_}|{float('nan'):#_}\")\n",
    );
    assert_eq!(
        execute(source),
        concat!(
            "0,001,234.50|0_001_234.50\n",
            "0,001,234.50|01,234.5\n",
            "-0,001,234.50|+0_001_234.50\n",
            "****1,234.50|0_001.23e+03\n",
            "inf|nan\n",
        )
    );
}

#[test]
fn empty_float_presentation_matches_general_and_alternate_shortest_has_a_point() {
    let source = concat!(
        "print(f\"{1.5:.0}|{1.5:.0g}|{1.5:.0G}\")\n",
        "print(f\"{0.00123:.0}|{0.00123:.0g}|{1234.5:.0}|{1234.5:.0g}\")\n",
        "print(f\"{1e100:#}|{1e-7:#}\")\n",
        "print(f\"{1.0:#}|{1.5:#}|{0.0:#}\")\n",
        "print(f\"{1.0:#.3}|{1.0:#.3g}|{1.25:#.3}|{1.25:#.3g}\")\n",
    );
    assert_eq!(
        execute(source),
        concat!(
            "2|2|2\n",
            "0.001|0.001|1e+03|1e+03\n",
            "1.e+100|1.e-07\n",
            "1.0|1.5|0.0\n",
            "1.00|1.00|1.25|1.25\n",
        )
    );
}

#[test]
fn minus_sign_option_and_z_restore_the_requested_nonnegative_sign() {
    let source = concat!(
        "print(f\"{1:-.1f}|{0:-.1f}|{-1:-.1f}\")\n",
        "print(f\"{float('inf'):-f}|{float('nan'):-f}\")\n",
        "print(f\"{-0.005:z.1f}|{-0.005:-z.1f}\")\n",
        "print(f\"{-0.005:+z.1f}|{-0.005: z.1f}\")\n",
        "print(f\"{-0.0:+zf}|{-0.0: zf}|{-0.0:-zf}\")\n",
        "print(f\"{-0.00001:+z.2%}|{-0.00001: z.2%}\")\n",
    );
    assert_eq!(
        execute(source),
        concat!(
            "1.0|0.0|-1.0\n",
            "inf|nan\n",
            "0.0|0.0\n",
            "+0.0| 0.0\n",
            "+0.000000| 0.000000|0.000000\n",
            "+0.00%| 0.00%\n",
        )
    );
}

#[test]
fn percent_scales_the_exact_value_once_before_rounding_and_then_applies_z() {
    let source = concat!(
        "print(f\"{0.005:.0%}|{0.015:.0%}|{0.125:.1%}\")\n",
        "print(f\"{-0.00001:.2%}|{-0.00001:z.2%}\")\n",
        "print(f\"{10 ** 30:.0%}\")\n",
        "print(f\"{10 ** 1000:.2e}\")\n",
    );
    assert_eq!(
        execute(source),
        concat!(
            "1%|1%|12.5%\n",
            "-0.00%|0.00%\n",
            "100000000000000000000000000000000%\n",
            "1.00e+1000\n",
        )
    );
}

#[test]
fn integer_float_presentations_do_not_narrow_through_binary64() {
    let source = "print(f\"{10 ** 30:.0f}\")\nprint(f\"{2 ** 80 + 1:.0f}\")\nprint(f\"{-(10 ** 30):.0f}\")\n";
    let mut session = session(source, None);
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        b"1000000000000000000000000000000\n1208925819614629174706177\n-1000000000000000000000000000000\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn scientific_precision_ladder_uses_exact_binary64_rounding() {
    let cases = [
        // Below 1e-7.
        (
            0x3e7ad7f29abcaf47,
            &[
                ("1e-07", "1e-07"),
                ("1.0e-07", "1e-07"),
                ("1.00e-07", "1e-07"),
                ("1.000e-07", "1e-07"),
                ("1.0000e-07", "1e-07"),
                ("1.00000e-07", "1e-07"),
                ("1.000000e-07", "1e-07"),
                ("1.0000000e-07", "1e-07"),
                ("1.00000000e-07", "1e-07"),
                ("1.000000000e-07", "1e-07"),
                ("1.0000000000e-07", "1e-07"),
                ("1.00000000000e-07", "1e-07"),
                ("1.000000000000e-07", "1e-07"),
                ("1.0000000000000e-07", "1e-07"),
                ("1.00000000000000e-07", "1e-07"),
                ("9.999999999999998e-08", "1e-07"),
                ("9.9999999999999982e-08", "9.999999999999998e-08"),
                ("9.99999999999999822e-08", "9.9999999999999982e-08"),
                ("9.999999999999998224e-08", "9.99999999999999822e-08"),
                ("9.9999999999999982240e-08", "9.999999999999998224e-08"),
                ("9.99999999999999822399e-08", "9.999999999999998224e-08"),
            ],
        ),
        // The shortest text 1e-07 is above the exact binary64 value.
        (
            0x3e7ad7f29abcaf48,
            &[
                ("1e-07", "1e-07"),
                ("1.0e-07", "1e-07"),
                ("1.00e-07", "1e-07"),
                ("1.000e-07", "1e-07"),
                ("1.0000e-07", "1e-07"),
                ("1.00000e-07", "1e-07"),
                ("1.000000e-07", "1e-07"),
                ("1.0000000e-07", "1e-07"),
                ("1.00000000e-07", "1e-07"),
                ("1.000000000e-07", "1e-07"),
                ("1.0000000000e-07", "1e-07"),
                ("1.00000000000e-07", "1e-07"),
                ("1.000000000000e-07", "1e-07"),
                ("1.0000000000000e-07", "1e-07"),
                ("1.00000000000000e-07", "1e-07"),
                ("1.000000000000000e-07", "1e-07"),
                ("9.9999999999999995e-08", "1e-07"),
                ("9.99999999999999955e-08", "9.9999999999999995e-08"),
                ("9.999999999999999547e-08", "9.99999999999999955e-08"),
                ("9.9999999999999995475e-08", "9.999999999999999547e-08"),
                ("9.99999999999999954748e-08", "9.9999999999999995475e-08"),
            ],
        ),
        // Above 1e-7.
        (
            0x3e7ad7f29abcaf49,
            &[
                ("1e-07", "1e-07"),
                ("1.0e-07", "1e-07"),
                ("1.00e-07", "1e-07"),
                ("1.000e-07", "1e-07"),
                ("1.0000e-07", "1e-07"),
                ("1.00000e-07", "1e-07"),
                ("1.000000e-07", "1e-07"),
                ("1.0000000e-07", "1e-07"),
                ("1.00000000e-07", "1e-07"),
                ("1.000000000e-07", "1e-07"),
                ("1.0000000000e-07", "1e-07"),
                ("1.00000000000e-07", "1e-07"),
                ("1.000000000000e-07", "1e-07"),
                ("1.0000000000000e-07", "1e-07"),
                ("1.00000000000000e-07", "1e-07"),
                ("1.000000000000000e-07", "1e-07"),
                ("1.0000000000000001e-07", "1e-07"),
                ("1.00000000000000009e-07", "1.0000000000000001e-07"),
                ("1.000000000000000087e-07", "1.00000000000000009e-07"),
                ("1.0000000000000000871e-07", "1.000000000000000087e-07"),
                ("1.00000000000000008710e-07", "1.0000000000000000871e-07"),
            ],
        ),
        // The shortest text 1e+23 is above the exact binary64 value.
        (
            0x44b52d02c7e14af6,
            &[
                ("1e+23", "1e+23"),
                ("1.0e+23", "1e+23"),
                ("1.00e+23", "1e+23"),
                ("1.000e+23", "1e+23"),
                ("1.0000e+23", "1e+23"),
                ("1.00000e+23", "1e+23"),
                ("1.000000e+23", "1e+23"),
                ("1.0000000e+23", "1e+23"),
                ("1.00000000e+23", "1e+23"),
                ("1.000000000e+23", "1e+23"),
                ("1.0000000000e+23", "1e+23"),
                ("1.00000000000e+23", "1e+23"),
                ("1.000000000000e+23", "1e+23"),
                ("1.0000000000000e+23", "1e+23"),
                ("1.00000000000000e+23", "1e+23"),
                ("9.999999999999999e+22", "1e+23"),
                ("9.9999999999999992e+22", "9.999999999999999e+22"),
                ("9.99999999999999916e+22", "9.9999999999999992e+22"),
                ("9.999999999999999161e+22", "9.99999999999999916e+22"),
                ("9.9999999999999991611e+22", "9.999999999999999161e+22"),
                ("9.99999999999999916114e+22", "9.9999999999999991611e+22"),
            ],
        ),
        // Above 1e23.
        (
            0x44b52d02c7e14af7,
            &[
                ("1e+23", "1e+23"),
                ("1.0e+23", "1e+23"),
                ("1.00e+23", "1e+23"),
                ("1.000e+23", "1e+23"),
                ("1.0000e+23", "1e+23"),
                ("1.00000e+23", "1e+23"),
                ("1.000000e+23", "1e+23"),
                ("1.0000000e+23", "1e+23"),
                ("1.00000000e+23", "1e+23"),
                ("1.000000000e+23", "1e+23"),
                ("1.0000000000e+23", "1e+23"),
                ("1.00000000000e+23", "1e+23"),
                ("1.000000000000e+23", "1e+23"),
                ("1.0000000000000e+23", "1e+23"),
                ("1.00000000000000e+23", "1e+23"),
                ("1.000000000000000e+23", "1e+23"),
                ("1.0000000000000001e+23", "1e+23"),
                ("1.00000000000000008e+23", "1.0000000000000001e+23"),
                ("1.000000000000000084e+23", "1.00000000000000008e+23"),
                ("1.0000000000000000839e+23", "1.000000000000000084e+23"),
                ("1.00000000000000008389e+23", "1.0000000000000000839e+23"),
            ],
        ),
        // Carry from 99.9 at low precisions.
        (
            0x4058f9999999999a,
            &[
                ("1e+02", "1e+02"),
                ("1.0e+02", "1e+02"),
                ("9.99e+01", "1e+02"),
                ("9.990e+01", "99.9"),
                ("9.9900e+01", "99.9"),
                ("9.99000e+01", "99.9"),
                ("9.990000e+01", "99.9"),
                ("9.9900000e+01", "99.9"),
                ("9.99000000e+01", "99.9"),
                ("9.990000000e+01", "99.9"),
                ("9.9900000000e+01", "99.9"),
                ("9.99000000000e+01", "99.9"),
                ("9.990000000000e+01", "99.9"),
                ("9.9900000000000e+01", "99.9"),
                ("9.99000000000000e+01", "99.9"),
                ("9.990000000000001e+01", "99.9"),
                ("9.9900000000000006e+01", "99.90000000000001"),
                ("9.99000000000000057e+01", "99.900000000000006"),
                ("9.990000000000000568e+01", "99.9000000000000057"),
                ("9.9900000000000005684e+01", "99.90000000000000568"),
                ("9.99000000000000056843e+01", "99.900000000000005684"),
            ],
        ),
        // Carry at the exact upper binary64 neighbor of one.
        (
            0x3fefffffffffffff,
            &[
                ("1e+00", "1"),
                ("1.0e+00", "1"),
                ("1.00e+00", "1"),
                ("1.000e+00", "1"),
                ("1.0000e+00", "1"),
                ("1.00000e+00", "1"),
                ("1.000000e+00", "1"),
                ("1.0000000e+00", "1"),
                ("1.00000000e+00", "1"),
                ("1.000000000e+00", "1"),
                ("1.0000000000e+00", "1"),
                ("1.00000000000e+00", "1"),
                ("1.000000000000e+00", "1"),
                ("1.0000000000000e+00", "1"),
                ("1.00000000000000e+00", "1"),
                ("9.999999999999999e-01", "1"),
                ("9.9999999999999989e-01", "0.9999999999999999"),
                ("9.99999999999999889e-01", "0.99999999999999989"),
                ("9.999999999999998890e-01", "0.999999999999999889"),
                ("9.9999999999999988898e-01", "0.999999999999999889"),
                ("9.99999999999999888978e-01", "0.99999999999999988898"),
            ],
        ),
        // Minimum positive subnormal.
        (
            0x0000000000000001,
            &[
                ("5e-324", "5e-324"),
                ("4.9e-324", "5e-324"),
                ("4.94e-324", "4.9e-324"),
                ("4.941e-324", "4.94e-324"),
                ("4.9407e-324", "4.941e-324"),
                ("4.94066e-324", "4.9407e-324"),
                ("4.940656e-324", "4.94066e-324"),
                ("4.9406565e-324", "4.940656e-324"),
                ("4.94065646e-324", "4.9406565e-324"),
                ("4.940656458e-324", "4.94065646e-324"),
                ("4.9406564584e-324", "4.940656458e-324"),
                ("4.94065645841e-324", "4.9406564584e-324"),
                ("4.940656458412e-324", "4.94065645841e-324"),
                ("4.9406564584125e-324", "4.940656458412e-324"),
                ("4.94065645841247e-324", "4.9406564584125e-324"),
                ("4.940656458412465e-324", "4.94065645841247e-324"),
                ("4.9406564584124654e-324", "4.940656458412465e-324"),
                ("4.94065645841246544e-324", "4.9406564584124654e-324"),
                ("4.940656458412465442e-324", "4.94065645841246544e-324"),
                ("4.9406564584124654418e-324", "4.940656458412465442e-324"),
                ("4.94065645841246544177e-324", "4.9406564584124654418e-324"),
            ],
        ),
        // Maximum finite binary64.
        (
            0x7fefffffffffffff,
            &[
                ("2e+308", "2e+308"),
                ("1.8e+308", "2e+308"),
                ("1.80e+308", "1.8e+308"),
                ("1.798e+308", "1.8e+308"),
                ("1.7977e+308", "1.798e+308"),
                ("1.79769e+308", "1.7977e+308"),
                ("1.797693e+308", "1.79769e+308"),
                ("1.7976931e+308", "1.797693e+308"),
                ("1.79769313e+308", "1.7976931e+308"),
                ("1.797693135e+308", "1.79769313e+308"),
                ("1.7976931349e+308", "1.797693135e+308"),
                ("1.79769313486e+308", "1.7976931349e+308"),
                ("1.797693134862e+308", "1.79769313486e+308"),
                ("1.7976931348623e+308", "1.797693134862e+308"),
                ("1.79769313486232e+308", "1.7976931348623e+308"),
                ("1.797693134862316e+308", "1.79769313486232e+308"),
                ("1.7976931348623157e+308", "1.797693134862316e+308"),
                ("1.79769313486231571e+308", "1.7976931348623157e+308"),
                ("1.797693134862315708e+308", "1.79769313486231571e+308"),
                ("1.7976931348623157081e+308", "1.797693134862315708e+308"),
                ("1.79769313486231570815e+308", "1.7976931348623157081e+308"),
            ],
        ),
    ];
    for (bits, expected) in cases {
        for (precision, &(expected_e, expected_g)) in expected.iter().enumerate() {
            let precision = Some(precision as u64);
            let scientific = format_bits(bits, b'e', precision);
            assert_eq!(
                scientific, expected_e,
                "bits=0x{bits:016x} precision={precision:?} presentation=e"
            );
            assert_eq!(
                format_bits(bits, b'E', precision),
                scientific.to_uppercase(),
                "bits=0x{bits:016x} precision={precision:?} presentation=E"
            );
            let general = format_bits(bits, b'g', precision);
            assert_eq!(
                general, expected_g,
                "bits=0x{bits:016x} precision={precision:?} presentation=g"
            );
            assert_eq!(
                format_bits(bits, b'G', precision),
                general.to_uppercase(),
                "bits=0x{bits:016x} precision={precision:?} presentation=G"
            );
            assert_eq!(
                format_bits(bits, 0, precision),
                general,
                "bits=0x{bits:016x} precision={precision:?} empty presentation"
            );
        }
    }
}

#[test]
fn integer_scientific_and_general_formats_use_exact_integer_rounding() {
    let source = concat!(
        "print(f\"{10 ** 30 + 1:.30e}\")\n",
        "print(f\"{2 ** 80 + 1:.24e}\")\n",
        "print(f\"{2 ** 80 + 1:.25g}\")\n",
        "print(f\"{2 ** 80 + 1:.17g}\")\n",
        "print(f\"{10 ** 31 - 1:.3e}\")\n",
        "print(f\"{9999:.3g}\")\n",
        "print(f\"{999:.3g}\")\n",
        "print(f\"{-(2 ** 80 + 1):.24e}\")\n",
        "print(f\"{10 ** 101:.2e}\")\n",
        "print(f\"{250:.0e}\")\n",
        "print(f\"{350:.0e}\")\n",
    );
    let mut session = session(source, None);
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        concat!(
            "1.000000000000000000000000000001e+30\n",
            "1.208925819614629174706177e+24\n",
            "1208925819614629174706177\n",
            "1.2089258196146292e+24\n",
            "1.000e+31\n",
            "1e+04\n",
            "999\n",
            "-1.208925819614629174706177e+24\n",
            "1.00e+101\n",
            "2e+02\n",
            "4e+02\n",
        )
        .as_bytes()
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn reported_shortest_power_samples_use_the_exact_value_end_to_end() {
    let source = concat!(
        "print(f\"{1e-7:.17e}\")\n",
        "print(f\"{1e-7:.16e}\")\n",
        "print(f\"{1e-7:.17g}\")\n",
        "print(f\"{1e-7:.17}\")\n",
        "print(f\"{1e-6:.17e}\")\n",
        "print(f\"{1e-20:.15e}\")\n",
        "print(f\"{1e23:.16e}\")\n",
    );
    let mut session = session(source, None);
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        concat!(
            "9.99999999999999955e-08\n",
            "9.9999999999999995e-08\n",
            "9.9999999999999995e-08\n",
            "9.9999999999999995e-08\n",
            "9.99999999999999955e-07\n",
            "9.999999999999999e-21\n",
            "9.9999999999999992e+22\n",
        )
        .as_bytes()
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}
