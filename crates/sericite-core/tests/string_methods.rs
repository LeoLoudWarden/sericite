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
    let route = kernel.route(&[root])?;
    let mut meter = kernel.meter(route);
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
fn strip_variants_use_fixed_whitespace_and_character_sets() {
    let stdout = execute(
        "text = '  alpha beta  '\nprint(text.strip())\nprint(text.lstrip())\nprint(text.rstrip())\nprint('abba'.strip('ab'), 'abba'.lstrip('ab'), 'abba'.rstrip('ab'))\nprint('abc'.strip(''), 'abc'.strip('xyz'))\nprint('\\u00a0\\u3000x\\u205f'.strip())\nprint('  '.strip(), '  '.lstrip(), '  '.rstrip())\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "alpha beta\nalpha beta  \n  alpha beta\n  \nabc abc\nx\n  \n"
    );
}

#[test]
fn split_supports_whitespace_separator_and_maxsplit() {
    let stdout = execute(
        "print('a,b,,c'.split(','))\nprint('  a  b  '.split())\nprint('  a  b  '.split(None, 1))\nprint('  a  '.split(None, 0))\nprint(''.split(), '   '.split(), ''.split(','))\nprint('a,b,c'.split(',', 0))\nprint('a,b,c'.split(',', 1))\nprint('a,b,c'.split(',', -1))\nprint('aaa'.split('aa'))\nprint('aaa'.split('aa', 1))\nprint('a,b'.split(',', 9223372036854775808))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "['a', 'b', '', 'c']\n['a', 'b']\n['a', 'b  ']\n['a  ']\n[] [] ['']\n['a,b,c']\n['a', 'b,c']\n['a', 'b', 'c']\n['', 'a']\n['', 'a']\n['a', 'b']\n"
    );
}

#[test]
fn splitlines_recognizes_all_fixed_boundaries_and_crlf() {
    let stdout = execute(
        "text = 'a\\nb\\r\\nc\\vd\\fe\\x1cf\\x1dg\\x1eh\\x85i\\u2028j\\u2029k'\nprint(text.splitlines())\nprint('a\\nb\\r\\nc'.splitlines(True))\nprint(''.splitlines(), '\\n'.splitlines())\nprint('a\\r'.splitlines(True), 'a\\rb'.splitlines(True))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k']\n['a\\n', 'b\\r\\n', 'c']\n[] ['']\n['a\\r'] ['a\\r', 'b']\n"
    );
}

#[test]
fn join_accepts_all_closed_sources_and_validates_before_writing() {
    let stdout = execute(
        "print('-'.join(['a', 'b', 'c']))\nprint(','.join({'a': 1, 'b': 2}))\nprint('-'.join('a绢🙂'))\nprint('x'.join([]), 'x'.join(['only']))\nprint(''.join(()), '--'.join(('a', 'b')))\n",
    )
    .unwrap();
    assert_eq!(stdout, "a-b-c\na,b\na-绢-🙂\n only\n a--b\n");
}

#[test]
fn find_normalizes_bounds_and_handles_empty_needles() {
    let stdout = execute(
        "text = 'abcabc'\nprint(text.find('bc'), text.find('x'), text.find('bc', 2))\nprint(text.find('bc', 0, 2), text.find('', 100), text.find('', -100))\nprint(text.find('', 2, 1), text.find('', 6), text.find('a', -100, 100))\nprint('a绢🙂b'.find('🙂'), 'a绢🙂b'.find('绢b'))\n",
    )
    .unwrap();
    assert_eq!(stdout, "1 -1 4\n-1 -1 0\n-1 6 0\n2 -1\n");
}

#[test]
fn replace_handles_nonempty_empty_and_arbitrary_precision_counts() {
    let stdout = execute(
        "print('aaa'.replace('a', 'xy'))\nprint('aaa'.replace('a', 'xy', 2))\nprint('ab'.replace('', '-'), 'ab'.replace('', '-', 2))\nprint('abc'.replace('x', 'y'), 'abc'.replace('a', 'x', 0))\nprint('aaa'.replace('a', 'b', 9223372036854775808))\nprint('aaa'.replace('a', 'b', -9223372036854775809))\nprint('ab'.replace('', '-', 9223372036854775808))\nprint('aaaa'.replace('aa', 'b'), 'aaa'.replace('aa', 'x'))\nprint('abc'.replace('', ''))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "xyxyxy\nxyxya\n-a-b- -a-b\nabc abc\nbbb\nbbb\n-a-b-\nbb xa\nabc\n"
    );
}

#[test]
fn partition_and_rpartition_return_independent_three_string_tuples() {
    let stdout = execute(
        "print('a=b=c'.partition('='))\nprint('a=b=c'.rpartition('='))\nprint('abc'.partition('x'))\nprint('abc'.rpartition('x'))\nprint(''.partition('x'), ''.rpartition('x'))\nprint('ababa'.rpartition('ba'))\n",
    )
    .unwrap();
    assert_eq!(
        stdout,
        "('a', '=', 'b=c')\n('a=b', '=', 'c')\n('abc', '', '')\n('', '', 'abc')\n('', '', '') ('', '', '')\n('aba', 'ba', '')\n"
    );
}

#[test]
fn bound_string_methods_share_the_normal_receiver_capture_path() {
    let stdout = execute(
        "strip = '  a  '.strip\njoin = ','.join\nreplace = 'aaa'.replace\npartition = 'a=b'.partition\nprint(strip(), join(['a', 'b']))\nprint(replace('a', 'x', 2))\nprint(partition('='))\n",
    )
    .unwrap();
    assert_eq!(stdout, "a a,b\nxxa\n('a', '=', 'b')\n");

    let stdout = execute(
        "replace = 'aaa'.replace\ndef leak():\n    return replace\nchild = VM(\"from __addon__ import leak\\nreplace = leak()\\nprint(replace('a', 'x', 2))\", addons={'leak': leak})\nprint(child.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "xxa\n");
}

#[test]
fn string_method_arity_types_and_closed_names_match_the_manual() {
    for source in [
        "'a'.strip(1, 2)",
        "'a'.lstrip(1, 2)",
        "'a'.rstrip(1, 2)",
        "'a'.split(',', 1, 2)",
        "'a'.splitlines(True, False)",
        "'a'.join()",
        "'a'.join([], [])",
        "'a'.find()",
        "'a'.find('a', 0, 1, 2)",
        "'a'.replace('a')",
        "'a'.replace('a', 'b', 1, 2)",
        "'a'.partition()",
        "'a'.rpartition('=', 1)",
    ] {
        let error = execute(&format!("result = {source}\n")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ArityError, "{source:?}: {error:?}");
    }
    for source in [
        "'a'.strip(1)",
        "'a'.split(1)",
        "'a'.split('')",
        "'a'.split(None, True)",
        "'a'.splitlines(1)",
        "'a'.join(1)",
        "'a'.join(['a', 1])",
        "'a'.join({'a': 1, 2: 3})",
        "'a'.find(1)",
        "'a'.find('a', False)",
        "'a'.replace(1, 'x')",
        "'a'.replace('a', 1)",
        "'a'.replace('a', 'b', False)",
        "'a'.partition('')",
        "'a'.rpartition(1)",
        "'a'.strip(chars='x')",
    ] {
        let error = execute(&format!("result = {source}\n")).unwrap_err();
        assert_eq!(error.kind, ErrorKind::TypeError, "{source:?}");
    }
    assert_eq!(
        execute("result = 'a'.upper()\n").unwrap_err().kind,
        ErrorKind::AttributeError
    );
}

#[test]
fn string_method_work_boundaries_are_exact_and_deterministic() {
    for source in [
        "print('  a  '.strip())\n",
        "print('ababa'.lstrip('ab'))\n",
        "print('a,b,,c'.split(','))\n",
        "print('  a  b '.split(None, 1))\n",
        "print('a\\nb\\r\\nc'.splitlines(True))\n",
        "print('--'.join('a绢🙂'))\n",
        "print('abcabc'.find('bc', 1))\n",
        "print('aaaa'.replace('aa', 'xy'))\n",
        "print('ab'.replace('', '-'))\n",
        "print('a=b=c'.partition('='))\n",
        "print('a=b=c'.rpartition('='))\n",
    ] {
        let first = execute_with_limits(source, limits()).unwrap();
        let second = execute_with_limits(source, limits()).unwrap();
        assert_eq!(first, second, "{source:?}");
        let required = first.1;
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
        assert_eq!(accepted, required, "{source:?}");
    }
}

#[test]
fn string_results_enforce_sequence_text_and_heap_limits() {
    for source in ["'a,b'.split(',')", "'a\\nb'.splitlines()"] {
        let error = execute_with_limits(
            &format!("result = {source}\n"),
            ResourceLimits {
                max_sequence_length: 1,
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
    }
    for source in ["'-'.join(['ab', 'cd'])", "'aa'.replace('a', 'xyz')"] {
        let error = execute_with_limits(
            &format!("result = {source}\n"),
            ResourceLimits {
                max_text_codepoints: 4,
                ..limits()
            },
        )
        .unwrap_err();
        assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
    }
    let error = execute_with_limits(
        "result = 'a,b'.partition(',')\n",
        ResourceLimits {
            max_sequence_length: 2,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::SequenceLength));
    let error = execute_with_limits(
        "result = 'a'.replace('a', 'b')\n",
        ResourceLimits {
            max_live_heap_bytes: 0,
            ..limits()
        },
    )
    .unwrap_err();
    assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
}

const GOVERNANCE_SOURCE: &str = "print('  abba  '.strip(' ab'))\nprint('a,b,,c'.split(','))\nprint('  a  b '.split(None, 1))\nprint('a\\nb\\r\\nc'.splitlines(True))\nprint('--'.join('a绢🙂'))\nprint('abcabc'.find('bc'))\nprint('aaaa'.replace('aa', 'xy'))\nprint('ab'.replace('', '-'))\nprint('a=b=c'.partition('='))\nprint('a=b=c'.rpartition('='))\n";

#[test]
fn pending_string_values_survive_collection_between_every_slice() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(root, GOVERNANCE_SOURCE, CompileLimits::default())
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let pending = vm.has_pending();
        let before = meter.account_work(root).unwrap();
        let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
        let charged = meter.account_work(root).unwrap() - before;
        if pending {
            assert!(charged <= 4, "pending slice charged {charged} work");
        }
        drop(meter);
        kernel.run_collection(&roots(&program, &vm)).unwrap();
        assert_eq!(kernel.engine_scratch_used(), 0);
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if done {
            break;
        }
    }
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "\n['a', 'b', '', 'c']\n['a', 'b ']\n['a\\n', 'b\\r\\n', 'c']\na--绢--🙂\n1\nxyxy\n-a-b-\n('a', '=', 'b=c')\n('a=b', '=', 'c')\n"
    );
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposing_any_string_method_prefix_releases_all_execution_state() {
    for steps in 0..500 {
        let mut kernel = Kernel::new(limits());
        let root = kernel.root();
        let program = kernel
            .compile_root(root, GOVERNANCE_SOURCE, CompileLimits::default())
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        for _ in 0..steps {
            if vm.step(&program, &mut meter).is_err() {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "steps {steps}");
    }
}

#[test]
fn nested_string_methods_charge_child_and_ancestor_accounts() {
    let mut kernel = Kernel::new(limits());
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "child = VM(\"\"\"print('a,b,c'.split(','))\nprint('ab'.replace('', '-'))\"\"\")\noutput = child.run()\nprint(output, end='')\n",
            CompileLimits::default(),
        )
        .unwrap();
    let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert_eq!(
        String::from_utf8(vm.stdout().bytes()).unwrap(),
        "['a', 'b', 'c']\n-a-b-\n"
    );
    let child = vm
        .register(&program, "child")
        .and_then(|value| value.as_vm())
        .and_then(|handle| meter.vm(handle).ok()?.child_account())
        .unwrap();
    assert!(meter.account_work(child).unwrap() > 0);
    assert!(meter.account_work(root).unwrap() > meter.account_work(child).unwrap());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}
