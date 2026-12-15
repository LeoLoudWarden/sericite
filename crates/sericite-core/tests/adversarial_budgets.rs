use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::ResourceKind;
use sericite_core::vm::RegisterVm;

const SOURCE: &str = "def calculate(values):\n    total = 0\n    for value in values:\n        total += value * value\n    return total\nitems = [value * value for value in range(8)]\ndata = {'items': items, 'total': calculate(items)}\nprint(data)\n";

#[test]
fn every_denied_runtime_budget_fails_cleanly_and_exact_budget_succeeds() {
    let mut baseline = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = baseline.root();
    let program = baseline
        .compile_root(root, SOURCE, CompileLimits::default())
        .unwrap();
    let route = baseline.route(&[root]).unwrap();
    let mut meter = baseline.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let required = meter.account_work(root).unwrap();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();

    for budget in 0..required {
        let mut kernel = Kernel::new(ResourceLimits {
            max_work: Some(budget),
            ..ResourceLimits::default()
        });
        let program = kernel
            .compile_root(root, SOURCE, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        match RegisterVm::new(&program, &mut meter) {
            Ok(mut vm) => {
                let error = vm.run(&program, &mut meter).unwrap_err();
                assert_eq!(error.resource, Some(ResourceKind::Work), "budget {budget}");
                vm.dispose(&mut meter).unwrap();
            }
            Err(error) => assert_eq!(error.resource, Some(ResourceKind::Work)),
        }
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.account_work(root).unwrap(), budget);
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "budget {budget}");
    }

    let mut accepted = Kernel::new(ResourceLimits {
        max_work: Some(required),
        ..ResourceLimits::default()
    });
    let program = accepted
        .compile_root(root, SOURCE, CompileLimits::default())
        .unwrap();
    let route = accepted.route(&[root]).unwrap();
    let mut meter = accepted.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(meter.account_work(root).unwrap(), required);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
