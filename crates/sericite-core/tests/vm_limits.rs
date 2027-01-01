use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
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
    assert_eq!(kernel.account(root)?.live_descendants(), 0);
    result.map(|()| stdout)
}

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            max_allocation_bytes: None,
            max_output_octets: None,
            ..ResourceLimits::default()
        },
    )
}

#[test]
fn every_custom_limit_is_installed_on_the_child_account() {
    let source = "vm = VM('', max_work=123, max_frames=7, max_live_heap_bytes=1000000, max_allocation_bytes=2000000, max_heap_objects=1000, max_integer_bits=128, max_text_codepoints=1000, max_sequence_length=1000, max_mapping_entries=1000, max_nesting_depth=3, max_live_descendants=4, max_output_octets=99, max_workspace_files=10, max_workspace_file_octets=100, max_workspace_octets=10000)\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    let limits = meter.account_limits(child).unwrap();
    assert_eq!(limits.max_work, Some(123));
    assert_eq!(limits.max_frames, 7);
    assert_eq!(limits.max_live_heap_bytes, 1_000_000);
    assert_eq!(limits.max_allocation_bytes, Some(2_000_000));
    assert_eq!(limits.max_heap_objects, 1000);
    assert_eq!(limits.max_integer_bits, 128);
    assert_eq!(limits.max_text_codepoints, 1000);
    assert_eq!(limits.max_sequence_length, 1000);
    assert_eq!(limits.max_mapping_entries, 1000);
    assert_eq!(limits.max_nesting_depth, 3);
    assert_eq!(limits.max_live_descendants, 4);
    assert_eq!(limits.max_output_octets, Some(99));
    assert_eq!(limits.max_workspace_files, 10);
    assert_eq!(limits.max_workspace_file_octets, 100);
    assert_eq!(limits.max_workspace_octets, 10000);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn workspace_limits_can_be_relaxed_and_default_independently_per_vm() {
    let source = "relaxed = VM('', max_workspace_files=3, max_workspace_file_octets=400, max_workspace_octets=5000)\ndefaulted = VM('')\n";
    let mut kernel = Kernel::new(ResourceLimits {
        max_workspace_files: 1,
        max_workspace_file_octets: 2,
        max_workspace_octets: 3,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();

    let target = vm
        .register(&program, "relaxed")
        .and_then(Value::as_vm)
        .unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    let limits = meter.account_limits(child).unwrap();
    assert_eq!(limits.max_workspace_files, 3);
    assert_eq!(limits.max_workspace_file_octets, 400);
    assert_eq!(limits.max_workspace_octets, 5000);

    let target = vm
        .register(&program, "defaulted")
        .and_then(Value::as_vm)
        .unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    assert_eq!(
        meter.account_limits(child).unwrap(),
        ResourceLimits {
            max_workspace_files: 1000,
            max_workspace_file_octets: 1024 * 1024,
            max_workspace_octets: 64 * 1024 * 1024,
            ..ResourceLimits::default()
        }
    );

    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn limits_only_tighten_and_unlimited_requests_inherit_the_ceiling() {
    let source = "vm = VM('', max_work=-1, max_allocation_bytes=-1, max_output_octets=-1, max_integer_bits=2**100)\n";
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: Some(1_000_000),
        max_allocation_bytes: None,
        max_output_octets: None,
        max_integer_bits: 4096,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    let limits = meter.account_limits(child).unwrap();
    assert_eq!(limits.max_work, Some(1_000_000));
    assert_eq!(limits.max_allocation_bytes, None);
    assert_eq!(limits.max_output_octets, None);
    assert_eq!(limits.max_integer_bits, 4096);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn finite_unlimited_defaults_accept_explicit_finite_limits() {
    let source = "vm = VM('i = 0\\nwhile i < 100:\\n    i = i + 1', max_work=20, max_allocation_bytes=-1, max_output_octets=-1)\nvm.run()\n";
    let error = execute(source).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(error.account, Some(1));
}

#[test]
fn entry_file_uses_custom_limits_and_zero_child_work_does_not_include_compilation() {
    let error = execute(
        "fs = VFS()\nfs.write_file('/main', \"print('x')\")\nvm = VM(entry_file='/main', fs=fs, max_output_octets=0)\nvm.run()\n",
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
    assert_eq!(error.account, Some(1));

    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "vm = VM('x = 1', max_work=0)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    assert_eq!(meter.account_limits(child).unwrap().max_work, Some(0));
    assert_eq!(meter.account_work(child).unwrap(), 0);
    assert!(meter.account_work(root).unwrap() > 0);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn invalid_limit_values_and_unknown_options_fail_without_lifecycle_leaks() {
    for source in [
        "vm = VM('', max_work=-2)\n",
        "vm = VM('', max_work=True)\n",
        "vm = VM('', max_frames=-1)\n",
        "vm = VM('', max_live_heap_bytes=-1)\n",
        "vm = VM('', max_output_octets=1.0)\n",
        "vm = VM('', max_instructions=1)\n",
    ] {
        let error = execute(source).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "source {source:?}");
    }
}

#[test]
fn custom_depth_and_workspace_limits_are_enforced_in_nested_operations() {
    let error =
        execute("vm = VM('', max_live_descendants=0)\ninner = vm.exec(\"child = VM('')\")\n")
            .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::LiveDescendants));
    assert_eq!(error.account, Some(1));

    let stdout = execute(
        "vm = VM(\"write_file('/ok', 'x')\", max_workspace_file_octets=1)\nvm.run()\nprint(vm.take_fs().read_file('/ok'))\n",
    )
    .unwrap();
    assert_eq!(stdout, "x\n");
}

#[test]
fn compile_session_initialization_failure_retires_the_new_account() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let error = meter
        .compile_nested(
            "x = 1",
            CompileLimits {
                max_source_octets: 0,
                ..CompileLimits::default()
            },
            ResourceLimits::default(),
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn nested_compile_entry_points_enforce_target_literal_limits() {
    let cases = [
        (
            "vm = VM('value = 256', max_integer_bits=8)\n",
            ResourceKind::IntegerBits,
        ),
        (
            "vm = VM(\"value = '12345678901'\", max_text_codepoints=10)\n",
            ResourceKind::TextCodepoints,
        ),
        (
            "fs = VFS()\nfs.write_file('/main', 'value = 256')\nvm = VM(entry_file='/main', fs=fs, max_integer_bits=8)\n",
            ResourceKind::IntegerBits,
        ),
        (
            "fs = VFS()\nfs.write_file('/main', \"value = '12345678901'\")\nvm = VM(entry_file='/main', fs=fs, max_text_codepoints=10)\n",
            ResourceKind::TextCodepoints,
        ),
        (
            "vm = VM('value = 0', max_integer_bits=8)\nvm.exec('value = 256')\n",
            ResourceKind::IntegerBits,
        ),
        (
            "vm = VM('value = 0', max_text_codepoints=10)\nvm.exec(\"value = '12345678901'\")\n",
            ResourceKind::TextCodepoints,
        ),
        (
            "fs = VFS()\nfs.write_file('/main', 'import bad')\nfs.write_file('/bad.sericite', 'value = 256')\nvm = VM(entry_file='/main', fs=fs, max_integer_bits=8)\nvm.run()\n",
            ResourceKind::IntegerBits,
        ),
    ];
    for (source, resource) in cases {
        let error = execute(source).unwrap_err();
        assert_eq!(
            error.kind,
            ErrorKind::CompileResourceExhausted,
            "source {source:?}"
        );
        assert_eq!(error.resource, Some(resource), "source {source:?}");
        assert_eq!(error.account, None, "source {source:?}");
    }
}

#[test]
fn nested_literal_limits_accept_the_boundary_and_preserve_failed_operation_state() {
    let stdout = execute(
        "vm = VM(\"\"\"value = 255\ntext = '1234567890'\nprint(value)\nprint(text)\"\"\", max_integer_bits=8, max_text_codepoints=10)\nprint(vm.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "255\n1234567890\n");

    let stdout = execute(
        "fs = VFS()\nfs.write_file('/main', 'value = 256')\ntry:\n    vm = VM(entry_file='/main', fs=fs, max_integer_bits=8)\nexcept compile_resource_exhausted:\n    print(fs.read_file('/main'))\n",
    )
    .unwrap();
    assert_eq!(stdout, "value = 256\n");

    let stdout = execute(
        "vm = VM('value = 7', max_integer_bits=8)\nvm.run()\ntry:\n    vm.exec('value = 256')\nexcept compile_resource_exhausted:\n    pass\nprint(vm.exec('print(value)'), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "7\n");
}

#[test]
fn foreign_caller_cannot_compile_a_child_literal_above_the_requested_target_limit() {
    let error = execute(
        "def make_child():\n    return VM('value = 256', max_integer_bits=8)\nvm = VM('', addons={'make_child': make_child})\nvm.exec(\"\"\"from __addon__ import make_child\nmake_child()\"\"\")\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::IntegerBits));
    assert_eq!(error.account, None);
}

#[test]
fn root_literal_limits_keep_the_existing_target_policy() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_integer_bits: 8,
        max_text_codepoints: 10,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    for (source, resource) in [
        ("value = 256\n", ResourceKind::IntegerBits),
        ("value = '12345678901'\n", ResourceKind::TextCodepoints),
    ] {
        let error = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
        assert_eq!(error.resource, Some(resource));
        assert_eq!(error.account, None);
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}
