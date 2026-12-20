use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::ErrorKind;
use sericite_core::heap::{Handle, Object};
use sericite_core::isa::CONSTANT_SLOT_BYTES;
use sericite_core::value::Value;

#[test]
fn immediate_values_do_not_touch_heap_accounts() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    meter.release_value(Value::None).unwrap();
    meter.release_value(Value::Bool(false)).unwrap();
    meter.release_value(Value::Bool(true)).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    assert_eq!(kernel.account(root).unwrap().allocation_bytes(), 0);
    assert_eq!(kernel.account(root).unwrap().work_used(), 0);
    assert_eq!(Value::None.as_handle(), None);
    assert_eq!(Value::Bool(true).as_bigint(), None);
}

#[test]
fn every_value_variant_has_one_generic_handle_mapping() {
    let handle = Handle::new(7, 11);
    let handles = [
        Value::BigInt(handle),
        Value::String(handle),
        Value::List(handle),
        Value::Tuple(handle),
        Value::Dict(handle),
        Value::Function(handle),
        Value::Schema(handle),
        Value::Record(handle),
        Value::Module(handle),
        Value::Vm(handle),
        Value::Vfs(handle),
    ];
    for value in handles {
        assert_eq!(value.as_handle(), Some(handle));
    }
    for value in [Value::None, Value::Bool(false), Value::Float(0)] {
        assert_eq!(value.as_handle(), None);
    }
}

#[test]
fn heap_objects_have_a_generic_object_view_and_uniform_release() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let handle = kernel.parse_decimal(root, "42").unwrap();
    match kernel.object(handle).unwrap() {
        Object::BigInt(value) => assert_eq!(value.to_hex(), "2a"),
        _ => panic!("expected a bigint object"),
    }
    let value = Value::BigInt(handle);
    assert_eq!(value.as_handle(), Some(handle));
    assert_eq!(value.as_bigint(), Some(handle));
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    meter.release_value(value).unwrap();
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    assert_eq!(
        kernel.object(handle).unwrap_err().kind,
        ErrorKind::InternalError
    );
}

#[test]
fn code_constants_use_value_slots() {
    assert_eq!(CONSTANT_SLOT_BYTES, size_of::<Value>() as u64);
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "result = 42\n", CompileLimits::default())
        .unwrap();
    let constant = program.code.constants[0];
    let handle = constant.as_bigint().unwrap();
    assert_eq!(kernel.bigint(handle).unwrap().to_hex(), "2a");
    let route = kernel.route(&[root]).unwrap();
    program.dispose(&mut kernel.meter(route)).unwrap();
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}
