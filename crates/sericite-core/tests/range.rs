use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::vm::RegisterVm;

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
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

#[test]
fn range_forms_defaults_keywords_and_compositions_match_reference() {
    let stdout = execute(
        "print(range(5))\nprint(range(2, 7))\nprint(range(2, 9, 3))\nprint(range(9, 2, -3))\nprint(range(2, 9, -1))\nprint(range(9, 2, 1))\nprint(range(0))\nprint(range(-3))\nprint(range(stop=3))\nprint(range(start=3, stop=0, step=-1))\nprint(range(2, stop=8, step=2))\nprint([x * x for x in range(5) if x % 2])\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "[0, 1, 2, 3, 4]\n[2, 3, 4, 5, 6]\n[2, 5, 8]\n[9, 6, 3]\n[]\n[]\n[]\n[]\n[0, 1, 2]\n[3, 2, 1]\n[2, 4, 6]\n[1, 9]\n"
    );
}

#[test]
fn range_rejects_invalid_arity_types_and_zero_step() {
    for source in [
        "range()\n",
        "range(1, 2, 3, 4)\n",
        "range(start=2)\n",
        "range(1, step=2)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ArityError, "{source:?}");
    }
    for source in [
        "range(True)\n",
        "range(1.0)\n",
        "range(1, None)\n",
        "range(1, 2, True)\n",
        "range(1, 2, 0)\n",
        "range(3, 0, -0)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "{source:?}");
    }
}

#[test]
fn range_uses_arbitrary_precision_values_and_lengths() {
    let stdout = execute(
        "huge = 10 ** 100\nprint(range(huge, huge + 2))\nprint(range(huge, huge - 3, -1))\nprint(range(-huge, -huge + 5, 2))\nprint(range(0, 10, huge))\nprint(range(huge, huge, huge))\n",
    )
    .unwrap();
    let huge = "1".to_owned() + &"0".repeat(100);
    let huge_plus_one = "1".to_owned() + &"0".repeat(99) + "1";
    let huge_minus_one = "9".repeat(100);
    let huge_minus_two = "9".repeat(99) + "8";
    let negative_huge = "-".to_owned() + &huge;
    let negative_huge_plus_two = "-".to_owned() + &("9".repeat(99) + "8");
    let negative_huge_plus_four = "-".to_owned() + &("9".repeat(99) + "6");
    assert_eq!(
        stdout,
        format!(
            "[{huge}, {huge_plus_one}]\n[{huge}, {huge_minus_one}, {huge_minus_two}]\n[{negative_huge}, {negative_huge_plus_two}, {negative_huge_plus_four}]\n[0]\n[]\n"
        )
    );
    for source in ["range(0, 10 ** 100)\n", "range(10 ** 100, 0, -1)\n"] {
        let error = execute(source).unwrap_err();
        assert_eq!(
            error.resource,
            Some(ResourceKind::SequenceLength),
            "{source:?}"
        );
    }
}

#[test]
fn range_checks_result_length_before_generating_elements() {
    let source = "values = range(1, 8, 2)\nprint(values)\n";
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 3,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
    let (stdout, _) = execute_with_limits(
        source,
        ResourceLimits {
            max_sequence_length: 4,
            ..limits()
        },
    )
    .unwrap();
    assert_eq!(stdout, "[1, 3, 5, 7]\n");
}

#[test]
fn range_has_exact_work_boundaries_and_deterministic_results() {
    for source in [
        "print(range(6))\n",
        "print(range(9, 1, -2))\n",
        "print(range(10 ** 40, 10 ** 40 + 3))\n",
    ] {
        let first = execute_with_limits(source, limits()).unwrap();
        let second = execute_with_limits(source, limits()).unwrap();
        assert_eq!(first, second, "{source:?}");
        let required = first.1;
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required - 1),
                ..limits()
            },
        )
        .unwrap_err();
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
fn range_pending_values_survive_collection_between_every_slice() {
    let source = "values = range(12, 2, -3)\nprint(values)\n";
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "[12, 9, 6, 3]\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_range_prefix_releases_all_temporary_and_created_values() {
    for source in [
        "values = range(12, 2, -3)\nprint(values)\n",
        "values = range(10 ** 80, 10 ** 80 + 20)\nprint(values)\n",
        "values = range(0, 10 ** 100)\n",
    ] {
        for steps in 0..100 {
            let mut kernel = Kernel::new(limits());
            let root = kernel.root();
            let program = kernel
                .compile_root(root, source, CompileLimits::default())
                .unwrap();
            let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
            let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
            for _ in 0..steps {
                if vm.step(&program, &mut meter).is_err() {
                    break;
                }
            }
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(
                meter.live_heap_bytes(root).unwrap(),
                0,
                "{source:?} / {steps}"
            );
        }
    }
}

#[test]
fn range_runs_inside_a_nested_vm() {
    let stdout = execute(
        "child = VM(\"for value in range(3, 0, -1):\\n    print(value)\")\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "3\n2\n1\n");
}
