use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::heap::VmState;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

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
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
    result.map(|()| stdout)
}

#[test]
fn descendant_limit_zero_rejects_child_creation_without_leaks() {
    let error = execute_with_limits(
        "vm = VM('x = 1')\n",
        ResourceLimits {
            max_work: None,
            max_live_descendants: 0,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::LiveDescendants));
    assert_eq!(error.account, Some(0));
}

#[test]
fn nesting_depth_zero_and_one_have_distinct_boundaries() {
    let error = execute_with_limits(
        "vm = VM('x = 1')\n",
        ResourceLimits {
            max_work: None,
            max_nesting_depth: 0,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::NestingDepth));

    let error = execute_with_limits(
        "vm = VM(\"inner = VM('x = 1')\")\noutput = vm.run()\n",
        ResourceLimits {
            max_work: None,
            max_nesting_depth: 1,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::NestingDepth));
    assert_eq!(error.account, Some(0));
}

#[test]
fn disposing_a_child_releases_a_descendant_slot_for_a_sibling() {
    let stdout = execute_with_limits(
        "first = VM('x = 1')\nfirst.dispose()\nsecond = VM('x = 2')\nsecond.dispose()\nprint('ok')\n",
        ResourceLimits {
            max_work: None,
            max_live_descendants: 1,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "ok\n");
}

#[test]
fn failed_second_sibling_does_not_leak_the_first_or_a_slot() {
    let error = execute_with_limits(
        "first = VM('x = 1')\nsecond = VM('x = 2')\n",
        ResourceLimits {
            max_work: None,
            max_live_descendants: 1,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::LiveDescendants));
}

#[test]
fn failed_child_compilation_rolls_back_live_descendant_accounting() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        max_live_descendants: 1,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "vm = VM('value = (1')\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::SyntaxError);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn grandchild_counts_are_recursive_and_recursive_dispose_rolls_all_back() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM(\"inner = VM('x = 1')\")\noutput = vm.run()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let handle = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(handle).unwrap().child_account().unwrap();
    assert_eq!(meter.account_live_descendants(root).unwrap(), 2);
    assert_eq!(meter.account_live_descendants(child).unwrap(), 1);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
    assert_eq!(kernel.account(child).unwrap().live_descendants(), 0);
    assert!(!kernel.account(child).unwrap().is_live());
}

#[test]
fn terminate_ready_is_idempotent_and_run_returns_empty_output() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('print(1)')\nvm.terminate()\nvm.terminate()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let handle = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    assert_eq!(meter.vm(handle).unwrap().state(), VmState::Terminated);
    assert_eq!(meter.account_live_descendants(root).unwrap(), 1);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);

    let stdout = execute_with_limits(
        "vm = VM('x = 1')\nvm.terminate()\nprint(vm.run())\n",
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "\n");
}

#[test]
fn terminate_done_is_a_noop_but_disposed_handle_rejects_it() {
    let stdout = execute_with_limits(
        "vm = VM('x = 1')\noutput = vm.run()\nvm.terminate()\nprint('ok')\n",
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "ok\n");

    let error = execute_with_limits(
        "vm = VM('x = 1')\nvm.dispose()\nvm.terminate()\n",
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::RuntimeError);
}

#[test]
fn returned_stdout_has_an_exact_text_codepoint_boundary() {
    let child = "i = 0\nwhile i < 100:\n    print(i)\n    i = i + 1\n";
    let child_literal = format!("{child:?}");
    let source = format!("vm = VM({child_literal})\noutput = vm.run()\n");
    let source_limit = child_literal.chars().count() as u64;
    let output_codepoints = (0..100)
        .map(|value| value.to_string().len() as u64 + 1)
        .sum::<u64>();
    assert!(source_limit < output_codepoints);

    let error = execute_with_limits(
        &source,
        ResourceLimits {
            max_work: None,
            max_text_codepoints: source_limit,
            ..ResourceLimits::default()
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    assert_eq!(error.account, Some(0));

    let stdout = execute_with_limits(
        &source,
        ResourceLimits {
            max_work: None,
            max_text_codepoints: output_codepoints,
            ..ResourceLimits::default()
        },
    )
    .unwrap();
    assert_eq!(stdout, "");
}

#[test]
fn rejected_grandchild_does_not_partially_increment_ancestor_counts() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let child = kernel
        .create_child(
            root,
            ResourceLimits {
                max_live_descendants: 0,
                ..ResourceLimits::default()
            },
        )
        .unwrap();
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 1);
    let error = kernel
        .create_child(child, ResourceLimits::default())
        .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::LiveDescendants));
    assert_eq!(error.account, Some(child));
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 1);
    assert_eq!(kernel.account(child).unwrap().live_descendants(), 0);
}
