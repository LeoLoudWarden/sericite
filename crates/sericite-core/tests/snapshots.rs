use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::job::Progress;
use sericite_core::snapshot::{SafeValue, SnapshotInput, SnapshotJob, SnapshotState};
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

fn finish_snapshot(input: SnapshotInput, kernel: &mut Kernel) -> sericite_core::snapshot::Snapshot {
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut job = SnapshotJob::new(input);
    loop {
        match job.step(&mut meter).unwrap() {
            Progress::Continue => {}
            Progress::Done(snapshot) => return snapshot,
        }
    }
}

fn input(locals: Vec<(String, Value)>) -> SnapshotInput {
    SnapshotInput {
        state: SnapshotState::Ready,
        last_line: None,
        next_line: None,
        locals,
        stdout: String::new(),
        error: None,
        breakpoint: None,
        work: 0,
    }
}

#[test]
fn snapshot_copies_bigint_limbs_instead_of_sharing_storage() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let value = kernel.parse_decimal(root, "12345678901234567890").unwrap();
    let snapshot = {
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut job = sericite_core::snapshot::SafeValueJob::new(Value::BigInt(value));
        loop {
            match job.step(&mut meter).unwrap() {
                Progress::Continue => {}
                Progress::Done(value) => break value,
            }
        }
    };
    let SafeValue::BigInt { limbs, negative } = snapshot else {
        panic!("expected bigint")
    };
    assert!(!negative);
    assert!(!limbs.is_empty());
    kernel.release(root, value).unwrap();
}

#[test]
fn cyclic_values_become_placeholders_not_gc_roots() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let list = meter
        .allocate_sequence(sericite_core::value::SequenceKind::List, 1)
        .unwrap();
    let mut append =
        sericite_core::sequence::ListAppendJob::new(list, Value::List(list), &mut meter).unwrap();
    loop {
        if let Progress::Done(_) = append.step(&mut meter).unwrap() {
            break;
        }
    }
    drop(meter);
    let snapshot = finish_snapshot(
        input(vec![("cycle".to_owned(), Value::List(list))]),
        &mut kernel,
    );
    let SafeValue::List(values) = &snapshot.locals[0].1 else {
        panic!("expected list")
    };
    assert_eq!(values.len(), 1);
    assert!(matches!(&values[0], SafeValue::Display(text) if text == "[...]"));
}

#[test]
fn script_snapshot_uses_the_closed_native_method_path() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM(\"x = (1, 'a')\")\nchild.run()\nscene = child.snapshot()\nvalues = {scene['locals']['x']: 'ok'}\nprint(scene['state'], values[(1, 'a')])\n",
        sericite_core::accounting::ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"done ok\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn paused_snapshot_releases_materialized_graph_after_resume() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM('x = 1\\nprint(x)')\nchild.add_breakpoint(2)\nchild.run()\nprint(child.snapshot()['state'], child.snapshot()['breakpoint'])\nprint(child.run(), end='')\n",
        sericite_core::accounting::ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(
        session.view().unwrap().stdout,
        b"paused {'line': 2, 'path': None}\n1\n"
    );
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn target_error_survives_cross_vm_sanitization_for_its_own_snapshot() {
    let mut session = sericite_core::session::HostSession::new(
        "child = VM(\"int('bad')\")\ntry:\n    child.run()\nexcept conversion_error:\n    pass\nprint(child.snapshot()['error']['kind'])\n",
        sericite_core::accounting::ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"conversion_error\n");
    session.dispose().unwrap();
}

#[test]
fn failed_snapshot_materialization_releases_created_graph() {
    let mut kernel = Kernel::new(sericite_core::accounting::ResourceLimits {
        max_work: Some(1),
        ..sericite_core::accounting::ResourceLimits::default()
    });
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let error = SafeValue::List(vec![SafeValue::String("abc".to_owned())])
        .into_value(&mut meter)
        .unwrap_err();
    assert_eq!(
        error.kind,
        sericite_core::error::ErrorKind::ResourceExhausted
    );
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn failed_dict_table_initialization_releases_the_container() {
    let mut kernel = Kernel::new(sericite_core::accounting::ResourceLimits {
        max_work: Some(2),
        ..sericite_core::accounting::ResourceLimits::default()
    });
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let error = SafeValue::Dict(vec![(SafeValue::None, SafeValue::None)])
        .into_value(&mut meter)
        .unwrap_err();
    assert_eq!(
        error.kind,
        sericite_core::error::ErrorKind::ResourceExhausted
    );
    drop(meter);
    assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
}

#[test]
fn register_vm_snapshot_has_real_state_lines_locals_and_work() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, "x = 1\nprint(x)\n", CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    let input = vm.snapshot(&program, &mut meter).unwrap();
    drop(meter);
    let snapshot = finish_snapshot(input, &mut kernel);
    assert_eq!(snapshot.state, SnapshotState::Done);
    assert_eq!(snapshot.next_line, None);
    assert_eq!(snapshot.last_line, Some(2));
    assert_eq!(snapshot.stdout, "1\n");
    assert!(snapshot.work > 0);
    let SafeValue::BigInt { limbs, .. } = &snapshot.locals[0].1 else {
        panic!("expected integer local")
    };
    assert_eq!(limbs, &[1]);
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}
