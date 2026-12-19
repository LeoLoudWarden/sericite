use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::{EngineError, EngineRoots};
use sericite_core::job::Progress;
use sericite_core::observation::{HostEventData, StateReason};
use sericite_core::session::HostSession;
use sericite_core::vm::RegisterVm;

fn nested_source(depth: usize) -> String {
    let mut source = "value = [1, 2, 3]\n".to_owned();
    for _ in 0..depth {
        source = format!("child = VM({source:?})\noutput = child.run()\n");
    }
    format!("parent = VM({source:?})\noutput = parent.run()\nparent = 0\n")
}

fn roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

fn prepare_tree(depth: usize) -> (Kernel, sericite_core::compiler::CompiledProgram, RegisterVm) {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &nested_source(depth), CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    drop(meter);
    (kernel, program, vm)
}

#[test]
fn deep_vm_tree_charges_every_disposed_object_and_finishes_cleanly() {
    let depth = 5;
    let (mut kernel, program, vm) = prepare_tree(depth);
    assert_eq!(
        kernel.account(kernel.root()).unwrap().live_descendants(),
        depth as u64 + 1
    );
    let roots = roots(&program, &vm);
    let mut job = kernel.begin_collection(&roots);
    let report = loop {
        let before = kernel.engine_work_used();
        match job.step(&mut kernel).unwrap() {
            Progress::Continue => assert!(kernel.engine_work_used() - before <= 1),
            Progress::Done(report) => break report,
        }
    };
    assert!(report.reclaimed() >= depth);
    assert!(report.work() >= report.reclaimed() as u64);
    let events = kernel.take_events().unwrap();
    let disposed: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.data {
            HostEventData::Disposed { reason, state } => Some((event.account_id, *reason, *state)),
            _ => None,
        })
        .collect();
    assert_eq!(disposed.len(), depth + 1);
    assert_eq!(
        disposed
            .iter()
            .map(|(account, _, _)| *account)
            .collect::<Vec<_>>(),
        (1..=depth + 1).rev().collect::<Vec<_>>()
    );
    assert!(
        disposed
            .iter()
            .all(|(_, reason, state)| *reason == StateReason::Gc
                && *state == sericite_core::heap::VmState::Done)
    );
    assert_eq!(kernel.account(kernel.root()).unwrap().live_descendants(), 0);
    let root = kernel.root();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn deep_disposal_resumes_after_repeated_engine_budget_exhaustion() {
    let (mut kernel, program, vm) = prepare_tree(4);
    let roots = roots(&program, &vm);
    let mut job = kernel.begin_collection(&roots);
    let mut denied = 0;
    let mut allowance = 1;
    let report = loop {
        kernel.set_engine_work_limit(Some(kernel.engine_work_used() + allowance));
        let before = kernel.engine_work_used();
        match job.step(&mut kernel) {
            Ok(Progress::Continue) => {
                assert!(kernel.engine_work_used() - before <= 1);
            }
            Ok(Progress::Done(report)) => break report,
            Err(EngineError::WorkLimitExceeded) => {
                denied += 1;
                kernel.set_engine_work_limit(None);
            }
            Err(error) => panic!("unexpected collection error: {error:?}"),
        }
        allowance = 1 - allowance;
    };
    assert!(denied > 0);
    assert!(report.work() >= report.reclaimed() as u64);
    assert_eq!(kernel.account(kernel.root()).unwrap().live_descendants(), 0);
    let root = kernel.root();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn pending_sequence_conversion_in_running_vm_cleans_every_created_object() {
    let child_source = "value = list('123456789012345678901234567890')\n";
    let source = format!("child = VM({child_source:?})\noutput = child.run()\n");
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, &source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let child_handle = loop {
        if let Some(child) = vm.register(&program, "child") {
            break child.as_vm().unwrap();
        }
        vm.step(&program, &mut meter).unwrap();
    };
    for _ in 0..1000 {
        if meter.vm(child_handle).unwrap().state() == sericite_core::heap::VmState::Running {
            break;
        }
        vm.step(&program, &mut meter).unwrap();
    }
    assert_eq!(
        meter.vm(child_handle).unwrap().state(),
        sericite_core::heap::VmState::Running
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
}

#[test]
fn pending_jobs_do_not_release_borrowed_program_constants() {
    let sources = [
        "left = 18446744073709551616\nright = 18446744073709551617\nresult = left < right\n",
        "print('borrowed', end='')\n",
        "def writer(text):\n    i = 0\n    while i < 3:\n        i += 1\n    print(text, end='')\nvm = VM(\"print('abcdef', end='')\\nprint('next')\", output_writer=writer)\nvm.run()\n",
    ];
    for source in sources {
        for slices in 0..256 {
            let mut session = HostSession::new(
                source,
                ResourceLimits::default(),
                CompileLimits::default(),
                false,
            )
            .unwrap();
            for _ in 0..slices {
                if session.view().unwrap().done {
                    break;
                }
                session.step().unwrap();
            }
            let disposed = session
                .dispose()
                .unwrap_or_else(|error| panic!("source {source:?}, slice {slices}: {error:?}"));
            assert_eq!(
                disposed.live_heap_bytes, 0,
                "source {source:?}, slice {slices}"
            );
        }
    }
}

const NESTED_ENTRY_SOURCE: &str = "
n = int(read_file('/depth'))
if n == 0:
    print('leaf')
else:
    fs = VFS()
    fs.write_file('/main', read_file('/main'))
    fs.write_file('/depth', str(n - 1))
    child = VM(entry_file='/main', fs=fs)
    print(child.run(), end='')
";

fn nested_entry_session(depth: usize) -> HostSession {
    let depth_text = depth.to_string();
    HostSession::new_with_files(
        None,
        Some("/main"),
        &[("/main", NESTED_ENTRY_SOURCE), ("/depth", &depth_text)],
        ResourceLimits {
            max_work: None,
            max_nesting_depth: 256,
            max_live_descendants: 512,
            ..ResourceLimits::default()
        },
        CompileLimits::default(),
        false,
    )
    .unwrap()
}

#[test]
fn active_drive_stack_supports_incremental_disposal() {
    for slices in [0, 16, 64, 256, 1024] {
        let mut session = nested_entry_session(32);
        for _ in 0..slices {
            if session.view().unwrap().done {
                break;
            }
            session.step().unwrap();
        }
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0, "{slices}");
    }
}
