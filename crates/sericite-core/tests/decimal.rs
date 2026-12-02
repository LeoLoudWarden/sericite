use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::decimal::DecimalParseJob;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::job::{Job, Progress};

fn kernel_with_bits(bits: u32) -> Kernel {
    Kernel::new(ResourceLimits {
        max_work: None,
        max_integer_bits: bits,
        ..ResourceLimits::default()
    })
}

#[test]
fn parses_decimal_without_a_host_integer_conversion() {
    let cases = [
        ("0", "0", false, 0),
        ("-0", "0", false, 0),
        ("+42", "2a", false, 6),
        ("  -123\r\n", "-7b", true, 7),
        ("4294967296", "100000000", false, 33),
        ("18446744073709551615", "ffffffffffffffff", false, 64),
    ];
    for (input, hex, negative, bits) in cases {
        let mut kernel = kernel_with_bits(20000);
        let root = kernel.root();
        let handle = kernel.parse_decimal(root, input).unwrap();
        let value = kernel.bigint(handle).unwrap();
        assert_eq!(value.to_hex(), hex);
        assert_eq!(value.is_negative(), negative);
        assert_eq!(value.bit_length(), bits);
        kernel.release(root, handle).unwrap();
    }
}

#[test]
fn rejects_invalid_decimal_text() {
    for input in ["", " ", "+", "-", "1 2", "1x", "１２", "1.0"] {
        let mut kernel = kernel_with_bits(4096);
        let root = kernel.root();
        let error = kernel.parse_decimal(root, input).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ConversionError, "input {input:?}");
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
        assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    }
}

#[test]
fn parses_six_thousand_decimal_digits() {
    let input = "9".repeat(6000);
    let mut kernel = kernel_with_bits(20000);
    let root = kernel.root();
    let handle = kernel.parse_decimal(root, &input).unwrap();
    assert_eq!(kernel.bigint(handle).unwrap().bit_length(), 19932);
    assert_eq!(kernel.bigint(handle).unwrap().to_hex().len(), 4983);
    assert!(kernel.account(root).unwrap().work_used() > 6000);
    kernel.release(root, handle).unwrap();
}

#[test]
fn integer_bit_limit_uses_the_most_restrictive_account() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        max_integer_bits: 32,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let child = kernel
        .create_child(
            root,
            ResourceLimits {
                max_work: None,
                max_integer_bits: 64,
                ..ResourceLimits::default()
            },
        )
        .unwrap();
    let handle = kernel.parse_decimal(child, "4294967295").unwrap();
    kernel.release(child, handle).unwrap();
    let error = kernel.parse_decimal(child, "4294967296").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::IntegerBits));
    assert_eq!(error.account, Some(root));
    assert_eq!(kernel.account(child).unwrap().live_heap_bytes(), 0);
}

#[test]
fn every_resume_step_charges_at_most_one_work() {
    let mut kernel = kernel_with_bits(4096);
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = DecimalParseJob::new("123456789012345678901234567890", &mut meter).unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = job.step(&mut meter).unwrap();
        let after = meter.account_work(root).unwrap();
        assert!(after - before <= 1);
        if let Progress::Done(handle) = progress {
            meter.release(handle).unwrap();
            break;
        }
    }
}

#[test]
fn exact_work_budget_is_the_success_boundary() {
    let input = "123456789012345678901234567890";
    let mut baseline = kernel_with_bits(4096);
    let root = baseline.root();
    let handle = baseline.parse_decimal(root, input).unwrap();
    let required = baseline.account(root).unwrap().work_used();
    baseline.release(root, handle).unwrap();

    let mut denied = Kernel::new(ResourceLimits {
        max_work: Some(required - 1),
        ..ResourceLimits::default()
    });
    let error = denied.parse_decimal(root, input).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(denied.account(root).unwrap().work_used(), required - 1);
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: Some(required),
        ..ResourceLimits::default()
    });
    accepted.parse_decimal(root, input).unwrap();
    assert_eq!(accepted.account(root).unwrap().work_used(), required);
}

#[test]
fn deterministic_u64_values_match_native_debug_hex() {
    let mut state = 0x9e3779b97f4a7c15_u64;
    for _ in 0..1000 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        for value in [state, 0, u64::MAX] {
            let mut kernel = kernel_with_bits(64);
            let root = kernel.root();
            let handle = kernel.parse_decimal(root, &value.to_string()).unwrap();
            assert_eq!(
                kernel.bigint(handle).unwrap().to_hex(),
                format!("{value:x}")
            );
            assert_eq!(
                kernel.bigint(handle).unwrap().bit_length(),
                64 - value.leading_zeros()
            );
            kernel.release(root, handle).unwrap();
        }
    }
}

#[test]
fn exact_heap_budget_is_the_allocation_boundary() {
    let mut denied = Kernel::new(ResourceLimits {
        max_live_heap_bytes: 67,
        ..ResourceLimits::default()
    });
    let root = denied.root();
    let error = denied.parse_decimal(root, "1").unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);
    assert_eq!(denied.account(root).unwrap().allocation_bytes(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_live_heap_bytes: 68,
        ..ResourceLimits::default()
    });
    let handle = accepted.parse_decimal(root, "1").unwrap();
    assert_eq!(accepted.account(root).unwrap().live_heap_bytes(), 68);
    accepted.release(root, handle).unwrap();
}

#[test]
fn aborting_a_job_releases_its_live_object() {
    let mut kernel = kernel_with_bits(4096);
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = DecimalParseJob::new("12345678901234567890", &mut meter).unwrap();
    assert_eq!(job.step(&mut meter).unwrap(), Progress::Continue);
    job.abort(&mut meter).unwrap();
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
}
