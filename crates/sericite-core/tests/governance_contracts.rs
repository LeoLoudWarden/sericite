use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::{ErrorKind, ResourceKind};

#[test]
fn nested_local_compile_limit_preserves_parent_and_retires_child() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let error = kernel
        .meter(route)
        .compile_nested(
            "value = 1\n",
            CompileLimits {
                max_compile_work: 1,
                ..CompileLimits::default()
            },
            ResourceLimits::default(),
        )
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    assert_eq!(error.resource, Some(ResourceKind::Work));
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
    assert!(kernel.account(root).unwrap().work_used() < 1_000_000);
}
