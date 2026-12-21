use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind, ResourceKind};
use sericite_core::job::Progress;
use sericite_core::vm::RegisterVm;

fn limits() -> ResourceLimits {
    ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    }
}

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(source, limits()).map(|(stdout, _)| stdout)
}

fn execute_with_limits(source: &str, limits: ResourceLimits) -> Result<(String, u64), Error> {
    let mut kernel = Kernel::new(limits);
    let root = kernel.root();
    let program = kernel.compile_root(root, source, CompileLimits::default())?;
    let mut meter = kernel.meter(kernel.route(&[root])?);
    let mut vm = RegisterVm::new(&program, &mut meter)?;
    let result = vm.run(&program, &mut meter);
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    let work = meter.account_work(root)?;
    vm.dispose(&mut meter)?;
    program.dispose(&mut meter)?;
    assert_eq!(meter.live_heap_bytes(root)?, 0);
    result.map(|()| (stdout, work))
}

fn roots<'a>(
    program: &'a sericite_core::compiler::CompiledProgram,
    vm: &'a RegisterVm,
) -> EngineRoots<'a> {
    let mut roots = EngineRoots::default();
    roots.add_session(program, vm);
    roots
}

#[test]
fn nested_sequences_and_dicts_compare_structurally() {
    let stdout = execute(
        "print([1, {'x': (2, 3)}] == [1, {'x': (2, 3)}])\nprint([1, [2]] != [1, [3]])\nprint({} == {})\nprint({'a': 1, 'b': 2} == {'b': 2, 'a': 1})\nprint({'a': 1} == {'a': 2})\nprint({'a': 1} == {'b': 1})\nprint([1] == (1,))\nprint([1] == [1.0])\nnan = float('nan')\nitems = [nan]\nprint(nan == nan)\nprint(items == items)\nprint([nan] == [nan])\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "True\nTrue\nTrue\nTrue\nFalse\nFalse\nFalse\nTrue\nFalse\nTrue\nFalse\n"
    );
}

#[test]
fn independent_cyclic_graphs_terminate_with_structural_results() {
    let stdout = execute(
        "a = [0, 0]\na[0] = a\na[1] = 1\nb = [0, 0]\nb[0] = b\nb[1] = 1\nprint(a == b)\nb[1] = 2\nprint(a == b)\nc = {}\nc['self'] = c\nd = {}\nd['self'] = d\nprint(c == d)\nd['extra'] = 1\ne = {}\ne['self'] = e\ne['extra'] = 2\nprint(c == e)\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nFalse\nTrue\nFalse\n");
}

#[test]
fn membership_covers_deep_sequence_items_dict_keys_and_unicode_substrings() {
    let stdout = execute(
        "items = [[1], [2], (3, 4)]\nprint([1] in items)\nprint([5] in items)\nprint((3, 4) in items)\nprint(3 not in items)\nprint('绢🙂' in 'A绢🙂B')\nprint('🙂B' in 'A绢🙂B')\nprint('绢A' not in 'A绢🙂B')\nprint('' in 'abc')\nprint('bc' in 'ababc')\nprint('b' in {'b': 1})\nprint((1,) in {(1,): 'one'})\nprint(2 not in {1: 'one'})\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "True\nFalse\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\n"
    );
}

#[test]
fn membership_type_errors_are_owned_and_stable() {
    for source in [
        "print(1 in 1)\n",
        "print(1 in '123')\n",
        "print([1] in {'a': 1})\n",
        "print(1.0 in {1: 'one'})\n",
        "print((1.0,) in {(1,): 'one'})\n",
    ] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
    for source in ["in = 1\n", "print(in)\n"] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::SyntaxError);
    }
}

#[test]
fn dict_and_mixed_cycle_rendering_is_safe_and_ordered() {
    let stdout = execute(
        "print({'a': 1, 'b': [2, 'x\\n'], 'c': (3,)})\nvalues = {}\nvalues['self'] = values\nprint(values)\na = [0]\nd = {'a': a}\na[0] = d\nprint(a)\nprint(d)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "{'a': 1, 'b': [2, 'x\\n'], 'c': (3,)}\n{'self': {...}}\n[{'a': [...]}]\n{'a': [{...}]}\n"
    );
}

#[test]
fn deep_stack_grows_and_render_depth_has_a_safe_marker() {
    let stdout = execute(
        "a = 0\nb = 0\ni = 0\nwhile i < 70:\n    a = [a]\n    b = [b]\n    i = i + 1\nprint(a == b)\nprint(a)\n",
    )
    .unwrap();
    let mut lines = stdout.lines();
    assert_eq!(lines.next(), Some("True"));
    let rendered = lines.next().unwrap();
    assert!(rendered.contains("<max depth>"));
    assert!(rendered.starts_with('['));
    assert!(rendered.ends_with(']'));
}

#[test]
fn every_deep_and_membership_pending_slice_charges_at_most_one_work() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "a = [0, 0]\na[0] = a\na[1] = [1, 2, 3]\nb = [0, 0]\nb[0] = b\nb[1] = [1, 2, 3]\nprint(a == b)\nprint([1, 2] in [[0], [1, 2]])\nprint('绢🙂' in 'A绢🙂B')\nprint(a)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let pending = vm.has_pending();
        let before = meter.account_work(root).unwrap();
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        let charged = meter.account_work(root).unwrap() - before;
        if pending {
            assert!(
                charged <= 1,
                "pending slice ({} retired, next {:?}) charged {charged} work",
                vm.instructions_retired(),
                program
                    .code
                    .instructions
                    .get(vm.instructions_retired() as usize)
            );
        }
        if done {
            break;
        }
    }
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn deep_comparison_membership_and_rendering_have_exact_work_boundaries() {
    for source in [
        "a = [1, {'x': [2, 3]}]\nb = [1, {'x': [2, 3]}]\nprint(a == b)\n",
        "print([1, 2] in [[0], [1, 2]])\n",
        "print('绢🙂' in 'A绢🙂B')\n",
        "a = {}\na['self'] = a\nprint(a)\n",
    ] {
        let (_, required) = execute_with_limits(source, limits()).unwrap();
        let error = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required - 1),
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::Work), "{source:?}");
        let (_, accepted) = execute_with_limits(
            source,
            ResourceLimits {
                max_work: Some(required),
                ..limits()
            },
        )
        .unwrap();
        assert_eq!(accepted, required);
    }
}

#[test]
fn collection_at_every_deep_slice_preserves_all_frames_and_jobs() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "a = [0]\na[0] = a\nb = [0]\nb[0] = b\nprint(a == b)\nprint([1] in [[0], [1]])\nprint(a)\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let mut total_reclaimed = 0;
    loop {
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        drop(meter);
        let report = kernel.run_collection(&roots(&program, &vm)).unwrap();
        if vm.has_pending() {
            assert_eq!(report.reclaimed(), 0);
        }
        total_reclaimed += report.reclaimed();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(total_reclaimed, 4);
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "True\nTrue\n[[...]]\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn deep_results_rendering_and_work_are_deterministic() {
    let source = "a = {'x': [1, 2], 'y': (3,)}\nb = {'y': (3,), 'x': [1, 2]}\nprint(a == b)\nprint({'x': [1]} in [{'x': [0]}, {'x': [1]}])\nprint(a)\n";
    assert_eq!(
        execute_with_limits(source, limits()).unwrap(),
        execute_with_limits(source, limits()).unwrap()
    );
}

#[test]
fn str_and_repr_share_safe_rendering_without_writing_stdout() {
    let stdout = execute(
        "print(repr('a\\n'))\nprint(str('a\\n'))\nprint(str({'a': [1, 'x\\n']}))\nprint(repr({'a': (1,)}))\na = {}\na['self'] = a\ntext = repr(a)\nprint(text)\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "'a\\n'\na\n\n{'a': [1, 'x\\n']}\n{'a': (1,)}\n{'self': {...}}\n"
    );
    let stdout = execute_with_limits(
        "text = repr('a\\n')\n",
        ResourceLimits {
            max_output_octets: Some(0),
            ..limits()
        },
    )
    .unwrap()
    .0;
    assert_eq!(stdout, "");
}

#[test]
fn rendered_text_growth_limits_arity_and_cleanup_are_enforced() {
    let error = execute_with_limits(
        "text = repr('ab')\n",
        ResourceLimits {
            max_text_codepoints: 2,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    for source in ["text = repr()\n", "text = str(1, 2)\n"] {
        assert_eq!(execute(source).unwrap_err().kind, ErrorKind::TypeError);
    }
    for source in [
        "text = repr('a' * 100)\nprint(len(text))\n",
        "text = str({'a': [1, 2, 3]})\nprint(text)\n",
    ] {
        let (_, required) = execute_with_limits(source, limits()).unwrap();
        assert!(
            execute_with_limits(
                source,
                ResourceLimits {
                    max_work: Some(required - 1),
                    ..limits()
                }
            )
            .is_err()
        );
        assert_eq!(
            execute_with_limits(
                source,
                ResourceLimits {
                    max_work: Some(required),
                    ..limits()
                }
            )
            .unwrap()
            .1,
            required
        );
    }
}
