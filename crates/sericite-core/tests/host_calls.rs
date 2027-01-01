use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::error::ErrorKind;
use sericite_core::host_value::{MAGIC, ValueDecoder, ValueEncoder};
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::snapshot::SnapshotState;
use sericite_core::value::Value;

fn response_bigint(value: u32) -> Vec<u8> {
    let mut response = MAGIC.to_vec();
    response.push(0);
    response.push(3);
    response.push(0);
    response.extend_from_slice(&4_u32.to_le_bytes());
    response.extend_from_slice(&value.to_le_bytes());
    response
}

fn response_none() -> Vec<u8> {
    let mut response = MAGIC.to_vec();
    response.push(0);
    response.push(0);
    response
}

#[test]
fn bigint_codec_round_trip_is_incremental() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let source = kernel.parse_decimal(root, "12345678901234567890").unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut encoder = ValueEncoder::new(&[Value::BigInt(source)]);
    while !encoder.step(&mut meter).unwrap() {}
    let response = encoder.finish();
    let mut decoder = ValueDecoder::new(&response).unwrap();
    while !decoder.step(&mut meter).unwrap() {}
    let (value, created) = decoder.finish(&mut meter).unwrap();
    let handle = value.as_bigint().unwrap();
    assert_eq!(meter.bigint(handle).unwrap().to_hex(), "ab54a98ceb1f0ad2");
    for handle in created {
        meter.release(handle).unwrap();
    }
    meter.release(source).unwrap();
}

#[test]
fn host_call_waits_without_work_and_resumes_by_call_id() {
    let mut session = HostSession::new(
        "from __addon__ import double\ndef accept(value: function) -> function:\n    return value\nresult = accept(double)(21)\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        true,
    )
    .unwrap();
    session.install_host_addon("double", 7).unwrap();
    session.resume().unwrap();
    let view = session.view().unwrap();
    let call = view.host_call.unwrap();
    assert_eq!(call.callback_id, 7);
    assert!(session.waiting_host_call());
    assert_eq!(
        session.snapshot().unwrap().state,
        SnapshotState::WaitingHostCall
    );
    let work = session.view().unwrap().work;
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().work, work);
    let error = session.complete_host_call(call.call_id + 1, &response_bigint(42));
    assert!(error.is_err());
    assert!(session.waiting_host_call());
    session
        .complete_host_call(call.call_id, &response_bigint(42))
        .unwrap();
    session.resume().unwrap();
    assert_eq!(session.debug_result().unwrap(), Some(("2a".to_owned(), 6)));
    assert!(session.dispose().is_ok());
}

#[test]
fn pending_host_call_can_be_disposed() {
    let mut session = HostSession::new(
        "from __addon__ import double\nresult = double(21)\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.install_host_addon("double", 7).unwrap();
    session.resume().unwrap();
    assert!(session.view().unwrap().host_call.is_some());
    assert!(session.dispose().is_ok());
}

#[test]
fn malformed_response_is_an_addon_error() {
    let mut session = HostSession::new(
        "from __addon__ import double\nresult = double(21)\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.install_host_addon("double", 7).unwrap();
    session.resume().unwrap();
    let call = session.view().unwrap().host_call.unwrap();
    let error = session
        .complete_host_call(call.call_id, b"invalid")
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::AddonError);
    assert!(session.dispose().is_ok());
}

#[test]
fn pending_progress_type_stays_distinct_from_done() {
    let mut session = HostSession::new(
        "from __addon__ import double\nresult = double(21)\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.install_host_addon("double", 7).unwrap();
    assert_eq!(session.step().unwrap(), Progress::Continue);
    assert!(!session.view().unwrap().done);
}

#[test]
fn host_exec_host_call_can_resume_without_completion_value_leaks() {
    let mut session = HostSession::new(
        "",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.install_host_addon("double", 7).unwrap();
    let view = session
        .exec("from __addon__ import double\nprint('before')\nresult = double(21)\nprint(result)\n")
        .unwrap();
    assert_eq!(view.stdout, b"before\n");
    let call = view.host_call.unwrap();
    session
        .complete_host_call(call.call_id, &response_bigint(42))
        .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"before\n42\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn result_else_resumes_at_the_same_chain_position_after_a_host_call() {
    let mut session = HostSession::new(
        "from __addon__ import suspend\ndef vacuum():\n    suspend()\n    return\ndef fallback():\n    print('fallback')\n    return 42\nresult = vacuum() else fallback()\nprint(result)\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.install_host_addon("suspend", 9).unwrap();
    session.resume().unwrap();
    let call = session.view().unwrap().host_call.unwrap();
    assert_eq!(call.callback_id, 9);
    session
        .complete_host_call(call.call_id, &response_bigint(0))
        .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"fallback\n42\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_addon_none_is_a_normal_result_else_value() {
    let mut session = HostSession::new(
        "from __addon__ import nothing\ndef wrong():\n    print('wrong')\n    return 42\nprint(nothing() else wrong())\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.install_host_addon("nothing", 10).unwrap();
    session.resume().unwrap();
    let call = session.view().unwrap().host_call.unwrap();
    session
        .complete_host_call(call.call_id, &response_none())
        .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"None\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn for_by_host_call_resumes_and_none_is_an_element() {
    let mut session = HostSession::new(
        "from __addon__ import produce\nfor item by produce:\n    print(item)\n    break\nelse:\n    print('wrong')\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.install_host_addon("produce", 11).unwrap();
    session.resume().unwrap();
    let call = session.view().unwrap().host_call.unwrap();
    assert_eq!(call.callback_id, 11);
    assert!(session.waiting_host_call());
    session
        .complete_host_call(call.call_id, &response_none())
        .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"None\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn host_addon_type_is_function() {
    let mut session = HostSession::new(
        "from __addon__ import double\nprint(type(double))\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        true,
    )
    .unwrap();
    session.install_host_addon("double", 7).unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"function\n");
}
