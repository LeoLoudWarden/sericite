use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::{CompileLimits, CompiledProgram};
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::output::{DecimalPrintJob, VirtualStdout};
use sericite_core::vm::RegisterVm;

fn dispose(kernel: &mut Kernel, vm: RegisterVm, program: CompiledProgram) {
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

fn instructions_before_print(program: &CompiledProgram) -> u64 {
    program
        .code
        .instructions
        .iter()
        .position(|instruction| {
            matches!(instruction, sericite_core::isa::Instruction::Print { .. })
        })
        .unwrap() as u64
}

fn kernel() -> Kernel {
    Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: None,
        max_integer_bits: 20000,
        ..ResourceLimits::default()
    })
}

#[test]
fn decimal_print_covers_zero_signs_and_base_boundaries() {
    let cases = [
        ("0", "0\n", 4),
        ("-0", "0\n", 4),
        ("42", "42\n", 7),
        ("-42", "-42\n", 8),
        ("999999999", "999999999\n", 14),
        ("1000000000", "1000000000\n", 17),
        ("1000000001", "1000000001\n", 17),
        ("18446744073709551615", "18446744073709551615\n", 32),
        ("-9223372036854775808", "-9223372036854775808\n", 32),
    ];
    for (input, expected, expected_work) in cases {
        let mut kernel = kernel();
        let root = kernel.root();
        let handle = kernel.parse_decimal(root, input).unwrap();
        let before = kernel.account(root).unwrap().work_used();
        let mut stdout = VirtualStdout::default();
        kernel.print_decimal(root, handle, &mut stdout).unwrap();
        assert_eq!(stdout.bytes(), expected.as_bytes(), "input {input}");
        assert_eq!(stdout.len(), expected.len());
        assert_eq!(
            kernel.account(root).unwrap().work_used() - before,
            expected_work,
            "input {input}"
        );
        assert_eq!(
            kernel.account(root).unwrap().output_octets_used(),
            expected.len() as u64
        );
        kernel.release(root, handle).unwrap();
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}

#[test]
fn decimal_print_round_trips_six_thousand_digits() {
    let input = "9".repeat(6000);
    let mut kernel = kernel();
    let root = kernel.root();
    let handle = kernel.parse_decimal(root, &input).unwrap();
    let before = kernel.account(root).unwrap().work_used();
    let mut stdout = VirtualStdout::default();
    kernel.print_decimal(root, handle, &mut stdout).unwrap();
    assert_eq!(stdout.bytes(), format!("{input}\n").as_bytes());
    assert!(kernel.account(root).unwrap().work_used() - before > 6000);
    assert_eq!(kernel.account(root).unwrap().output_octets_used(), 6001);
    kernel.release(root, handle).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn decimal_print_matches_host_oracle_on_deterministic_i64_values() {
    let mut state = 0x9e3779b97f4a7c15_u64;
    for _ in 0..200 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        for value in [state as i64, i64::MIN, i64::MAX, 0] {
            let input = value.to_string();
            let mut kernel = kernel();
            let root = kernel.root();
            let handle = kernel.parse_decimal(root, &input).unwrap();
            let mut stdout = VirtualStdout::default();
            kernel.print_decimal(root, handle, &mut stdout).unwrap();
            assert_eq!(stdout.bytes(), format!("{value}\n").as_bytes());
            kernel.release(root, handle).unwrap();
        }
    }
}

#[test]
fn every_decimal_print_slice_charges_at_most_one_work() {
    let mut kernel = kernel();
    let root = kernel.root();
    let handle = kernel
        .parse_decimal(root, "123456789012345678901234567890")
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut stdout = VirtualStdout::default();
    let mut job = DecimalPrintJob::new(handle, &mut meter).unwrap();
    loop {
        let before = meter.account_work(root).unwrap();
        let progress = job.step(&mut stdout, &mut meter).unwrap();
        assert!(meter.account_work(root).unwrap() - before <= 1);
        if progress == Progress::Done(()) {
            break;
        }
    }
    drop(meter);
    kernel.release(root, handle).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn abort_during_render_or_output_releases_temporary_storage() {
    for output_before_abort in [false, true] {
        let mut kernel = kernel();
        let root = kernel.root();
        let handle = kernel
            .parse_decimal(root, "123456789012345678901234567890")
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut stdout = VirtualStdout::default();
        let mut job = DecimalPrintJob::new(handle, &mut meter).unwrap();
        loop {
            job.step(&mut stdout, &mut meter).unwrap();
            if output_before_abort {
                if !stdout.is_empty() {
                    break;
                }
            } else {
                break;
            }
        }
        job.abort(&mut meter).unwrap();
        drop(meter);
        kernel.release(root, handle).unwrap();
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
        assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    }
}

#[test]
fn output_octets_have_an_exact_boundary_and_committed_prefix_is_retained() {
    let required = 5;
    let mut denied = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: Some(required - 1),
        ..ResourceLimits::default()
    });
    let root = denied.root();
    let handle = denied.parse_decimal(root, "1234").unwrap();
    let mut stdout = VirtualStdout::default();
    let error = denied.print_decimal(root, handle, &mut stdout).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
    assert_eq!(stdout.bytes(), b"1234");
    assert_eq!(
        denied.account(root).unwrap().output_octets_used(),
        required - 1
    );
    denied.release(root, handle).unwrap();
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: Some(required),
        ..ResourceLimits::default()
    });
    let handle = accepted.parse_decimal(root, "1234").unwrap();
    let mut stdout = VirtualStdout::default();
    accepted.print_decimal(root, handle, &mut stdout).unwrap();
    assert_eq!(stdout.bytes(), b"1234\n");
    assert_eq!(
        accepted.account(root).unwrap().output_octets_used(),
        required
    );
    accepted.release(root, handle).unwrap();
}

#[test]
fn register_vm_prints_expressions_and_multiple_lines() {
    let source =
        "a = 1000000000\nresult = a + 1\nprint(result)\nprint(0)\nprint(a)\nprint(40 + 2)\n";
    let mut kernel = kernel();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    assert!(
        program.code.instructions.iter().any(|instruction| matches!(
            instruction,
            sericite_core::isa::Instruction::Print { .. }
        ))
    );
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"1000000001\n0\n1000000000\n42\n");
    assert_eq!(
        vm.instructions_retired(),
        program.code.instructions.len() as u64
    );
    assert_eq!(
        meter.account_output_octets(root).unwrap(),
        vm.stdout().len() as u64
    );
    drop(meter);
    dispose(&mut kernel, vm, program);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn vm_output_limit_preserves_prefix_and_does_not_retire_print() {
    let source = "result = 1234\nprint(result)\n";
    let mut denied = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: Some(4),
        ..ResourceLimits::default()
    });
    let root = denied.root();
    let program = denied
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = denied.route(&[root]).unwrap();
    let mut meter = denied.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
    assert_eq!(vm.stdout().bytes(), b"1234");
    assert_eq!(
        vm.instructions_retired(),
        instructions_before_print(&program)
    );
    assert_eq!(meter.account_output_octets(root).unwrap(), 4);
    drop(meter);
    dispose(&mut denied, vm, program);
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: Some(5),
        ..ResourceLimits::default()
    });
    let program = accepted
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = accepted.route(&[root]).unwrap();
    let mut meter = accepted.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"1234\n");
    assert_eq!(meter.account_output_octets(root).unwrap(), 5);
    drop(meter);
    dispose(&mut accepted, vm, program);
}

#[test]
fn vm_print_work_has_an_exact_boundary_and_failure_cleans_up() {
    let source = "result = 1234\nprint(result)\n";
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

    let mut interrupted = Kernel::new(ResourceLimits {
        max_work: Some(required - 2),
        ..ResourceLimits::default()
    });
    let program = interrupted
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = interrupted.route(&[root]).unwrap();
    let mut meter = interrupted.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(vm.stdout().bytes(), b"1234");
    assert_eq!(
        vm.instructions_retired(),
        instructions_before_print(&program)
    );
    drop(meter);
    dispose(&mut interrupted, vm, program);
    assert_eq!(interrupted.account(root).unwrap().live_heap_bytes(), 0);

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
    assert_eq!(vm.stdout().bytes(), b"1234\n");
    drop(meter);
    dispose(&mut accepted, vm, program);
}

#[test]
fn scalar_print_uses_the_same_exact_output_boundary() {
    let source = "print(True)\n";
    let mut denied = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: Some(4),
        ..ResourceLimits::default()
    });
    let root = denied.root();
    let program = denied
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = denied.route(&[root]).unwrap();
    let mut meter = denied.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
    assert_eq!(vm.stdout().bytes(), b"True");
    assert_eq!(meter.account_output_octets(root).unwrap(), 4);
    drop(meter);
    dispose(&mut denied, vm, program);
    assert_eq!(denied.account(root).unwrap().live_heap_bytes(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: Some(5),
        ..ResourceLimits::default()
    });
    let program = accepted
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = accepted.route(&[root]).unwrap();
    let mut meter = accepted.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(vm.stdout().bytes(), b"True\n");
    assert_eq!(meter.account_output_octets(root).unwrap(), 5);
    drop(meter);
    dispose(&mut accepted, vm, program);
}

fn execute(source: &str, limits: ResourceLimits) -> Result<(Vec<u8>, u64), Error> {
    let mut kernel = Kernel::new(limits);
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    let result = vm.run(&program, &mut meter);
    let stdout = vm.stdout().bytes();
    let work = meter.account_work(root).unwrap();
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    result.map(|()| (stdout, work))
}

#[test]
fn general_print_supports_values_options_and_expression_results() {
    let (stdout, _) = execute(
        "print()\nprint(1, 'x', True, [2])\nprint('a', 'b', sep='绢', end='!')\nprint('c', end='')\nresult = print('d', sep='', end='')\nprint(result)\n",
        ResourceLimits {
            max_work: None,
            max_output_octets: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "\n1 x True [2]\na绢b!cdNone\n".as_bytes());
}

#[test]
fn general_print_validates_keywords_and_text_options() {
    for source in [
        "print(1, sep=2)\n",
        "print(1, end=None)\n",
        "print(1, other=2)\n",
        "print('bad', **{'other': 1})\n",
        "print('bad', **{1: 2})\n",
        "print(*'abc', sep=1)\n",
        "print(*'abc', **{'other': 1})\n",
    ] {
        let error = execute(source, ResourceLimits::default()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
    let duplicate = execute(
        "print('bad', sep=' ', **{'sep': '-'})\n",
        ResourceLimits::default(),
    )
    .unwrap_err();
    assert_eq!(duplicate.kind, ErrorKind::ArityError);
    for source in ["print(1, sep='-', sep='.')\n", "print(1, end='', 2)\n"] {
        let error = execute(source, ResourceLimits::default()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::SyntaxError, "source {source:?}");
    }
}

#[test]
fn general_print_output_limit_preserves_the_committed_prefix() {
    let source = "print('ab', 'cd', sep='绢', end='!')\n";
    let error = execute(
        source,
        ResourceLimits {
            max_work: None,
            max_output_octets: Some(7),
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));

    let mut denied = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: Some(7),
        ..ResourceLimits::default()
    });
    let root = denied.root();
    let program = denied
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = denied.route(&[root]).unwrap();
    let mut meter = denied.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    assert!(vm.run(&program, &mut meter).is_err());
    assert_eq!(vm.stdout().bytes(), "ab绢cd".as_bytes());
    assert_eq!(
        vm.instructions_retired(),
        instructions_before_print(&program)
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

    let (stdout, _) = execute(
        source,
        ResourceLimits {
            max_work: None,
            max_output_octets: Some(8),
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "ab绢cd!".as_bytes());
}

#[test]
fn general_print_has_an_exact_work_boundary() {
    let source = "print(12345678901234567890, '绢', [1, 2], sep='..', end='!')\n";
    let (_, required) = execute(
        source,
        ResourceLimits {
            max_work: None,
            max_output_octets: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    let error = execute(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            max_output_octets: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::Work));
    let (_, actual) = execute(
        source,
        ResourceLimits {
            max_work: Some(required),
            max_output_octets: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(actual, required);
}

#[test]
fn general_print_collects_sequence_and_mapping_expansion_before_output() {
    let (stdout, _) = execute(
        "print(*[1, 2], **{'sep': '-', 'end': '!'})\nprint(*'绢🙂', sep='', end='')\n",
        ResourceLimits {
            max_work: None,
            max_output_octets: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "1-2!绢🙂".as_bytes());
}

#[test]
fn every_general_print_slice_charges_at_most_one_work() {
    let mut kernel = kernel();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "print(*[12345678901234567890, '绢'], **{'sep': '..', 'end': '!'})\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    while vm.instructions_retired() < instructions_before_print(&program) {
        vm.step(&program, &mut meter).unwrap();
    }
    let mut slice = 0_u32;
    loop {
        slice += 1;
        let before = meter.account_work(root).unwrap();
        let progress = vm.step(&program, &mut meter).unwrap();
        let charged = meter.account_work(root).unwrap() - before;
        assert!(
            charged <= 1,
            "charged {charged} at slice {slice} retired {} with {progress:?}",
            vm.instructions_retired()
        );
        if progress == Progress::Done(()) {
            break;
        }
    }
    assert_eq!(vm.stdout().bytes(), "12345678901234567890..绢!".as_bytes());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn shared_values_expand_independently_while_only_cycles_use_placeholders() {
    let source = "shared = [1, 2]\nprint(shared, shared)\nprint([shared, shared])\ncycle = [0]\ncycle[0] = cycle\nprint(cycle)\n";
    let mut kernel = kernel();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(
        vm.stdout().bytes(),
        b"[1, 2] [1, 2]\n[[1, 2], [1, 2]]\n[[...]]\n"
    );
    drop(meter);
    dispose(&mut kernel, vm, program);
}
