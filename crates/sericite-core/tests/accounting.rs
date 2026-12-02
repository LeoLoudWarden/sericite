use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::error::{ErrorKind, ResourceKind};
use sericite_core::output::VirtualStdout;

#[test]
fn shared_ancestors_are_charged_once() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let left = kernel
        .create_child(root, ResourceLimits::default())
        .unwrap();
    let right = kernel
        .create_child(root, ResourceLimits::default())
        .unwrap();
    let route = kernel.route(&[left, right]).unwrap();
    kernel.meter(route).work(7).unwrap();
    assert_eq!(kernel.account(root).unwrap().work_used(), 7);
    assert_eq!(kernel.account(left).unwrap().work_used(), 7);
    assert_eq!(kernel.account(right).unwrap().work_used(), 7);
}

#[test]
fn rejected_charge_does_not_partially_commit() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let child = kernel
        .create_child(
            root,
            ResourceLimits {
                max_work: Some(4),
                ..ResourceLimits::default()
            },
        )
        .unwrap();
    let route = kernel.route(&[child]).unwrap();
    let error = kernel.meter(route).work(5).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.account, Some(child));
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(kernel.account(root).unwrap().work_used(), 0);
    assert_eq!(kernel.account(child).unwrap().work_used(), 0);
}

#[test]
fn unlimited_work_still_accumulates() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    kernel.meter(route).work(12).unwrap();
    assert_eq!(kernel.account(root).unwrap().work_used(), 12);
}

#[test]
fn release_updates_live_but_not_cumulative_accounts() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let child = kernel
        .create_child(root, ResourceLimits::default())
        .unwrap();
    let handle = kernel.parse_decimal(child, "12345678901234567890").unwrap();
    assert!(kernel.account(child).unwrap().live_heap_bytes() > 0);
    assert_eq!(kernel.account(child).unwrap().heap_objects(), 1);
    let root_allocated = kernel.account(root).unwrap().allocation_bytes();
    let child_allocated = kernel.account(child).unwrap().allocation_bytes();
    assert_eq!(root_allocated, child_allocated);
    kernel.release(child, handle).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    assert_eq!(kernel.account(child).unwrap().live_heap_bytes(), 0);
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    assert_eq!(
        kernel.account(root).unwrap().allocation_bytes(),
        root_allocated
    );
    assert_eq!(
        kernel.account(child).unwrap().allocation_bytes(),
        child_allocated
    );
    let error = kernel.bigint(handle).unwrap_err();
    assert_eq!(error.kind, ErrorKind::InternalError);
}

#[test]
fn heap_object_limit_is_checked_before_allocation() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_heap_objects: 0,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let error = kernel.parse_decimal(root, "1").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::HeapObjects));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    assert_eq!(kernel.account(root).unwrap().work_used(), 1);
}

#[test]
fn stdout_charge_is_atomic_across_work_output_and_ancestors() {
    let mut denied = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: None,
        ..ResourceLimits::default()
    });
    let root = denied.root();
    let child = denied
        .create_child(
            root,
            ResourceLimits {
                max_work: None,
                max_output_octets: Some(0),
                ..ResourceLimits::default()
            },
        )
        .unwrap();
    let route = denied.route(&[child]).unwrap();
    let mut meter = denied.meter(route);
    let mut stdout = VirtualStdout::default();
    let error = meter.write_stdout(&mut stdout, b'x').unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::OutputOctets));
    assert!(stdout.is_empty());
    assert_eq!(meter.account_work(root).unwrap(), 0);
    assert_eq!(meter.account_work(child).unwrap(), 0);
    assert_eq!(meter.account_output_octets(root).unwrap(), 0);
    assert_eq!(meter.account_output_octets(child).unwrap(), 0);

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: None,
        max_output_octets: None,
        ..ResourceLimits::default()
    });
    let child = accepted
        .create_child(
            root,
            ResourceLimits {
                max_work: None,
                max_output_octets: Some(1),
                ..ResourceLimits::default()
            },
        )
        .unwrap();
    let route = accepted.route(&[child]).unwrap();
    let mut meter = accepted.meter(route);
    let mut stdout = VirtualStdout::default();
    meter.write_stdout(&mut stdout, b'x').unwrap();
    assert_eq!(stdout.bytes(), b"x");
    assert_eq!(meter.account_work(root).unwrap(), 1);
    assert_eq!(meter.account_work(child).unwrap(), 1);
    assert_eq!(meter.account_output_octets(root).unwrap(), 1);
    assert_eq!(meter.account_output_octets(child).unwrap(), 1);
}
