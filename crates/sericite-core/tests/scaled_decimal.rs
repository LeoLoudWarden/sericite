use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::job::Progress;
use sericite_core::scaled_decimal::ScaledDecimalJob;
use sericite_core::vm::RegisterVm;

fn scaled(source: &str, scale: i64) -> String {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let value = vm.register(&program, "value").unwrap();
    let mut job = ScaledDecimalJob::new(value, scale, &mut meter).unwrap();
    let output = loop {
        match job.step(&mut meter).unwrap() {
            Progress::Continue => {}
            Progress::Done(handle) => break handle,
        }
    };
    let result = meter.bigint(output).unwrap().to_hex();
    meter.release(output).unwrap();
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    result
}

#[test]
fn exact_scaling_and_ties_to_even_cover_float_and_integer_inputs() {
    let cases = [
        ("value = 1.0\n", 2, "64"),
        ("value = 0.125\n", 2, "c"),
        ("value = 0.00123\n", 3, "1"),
        ("value = 1.5\n", 0, "2"),
        ("value = 2.5\n", 0, "2"),
        ("value = -2.5\n", 0, "2"),
        ("value = 5e-324\n", 0, "0"),
        ("value = 125\n", -1, "c"),
        ("value = 135\n", -1, "e"),
        ("value = -135\n", -1, "e"),
        ("value = 0\n", 10, "0"),
    ];
    for (source, scale, expected) in cases {
        assert_eq!(scaled(source, scale), expected, "{source} scale {scale}");
    }
}

#[test]
fn large_integer_scaling_does_not_narrow_to_binary64() {
    let output = scaled("value = 2 ** 80\n", 2);
    assert_eq!(output, "6400000000000000000000");
}
