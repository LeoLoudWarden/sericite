use sericite_core::Kernel;
use sericite_core::accounting::ResourceLimits;
use sericite_core::compiler::CompileLimits;
use sericite_core::engine::EngineRoots;
use sericite_core::error::{Error, ErrorKind};
use sericite_core::job::Progress;
use sericite_core::session::HostSession;
use sericite_core::value::Value;
use sericite_core::vm::RegisterVm;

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
    assert_eq!(kernel.account(root)?.live_descendants(), 0);
    result.map(|()| (stdout, work))
}

fn execute(source: &str) -> Result<String, Error> {
    execute_with_limits(
        source,
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        },
    )
    .map(|(stdout, _)| stdout)
}

#[test]
fn writer_receives_each_complete_print_and_preserves_buffered_stdout() {
    let stdout = execute(
        "chunks = []\ndef forward(text):\n    global chunks\n    chunks += [text]\n    print(text, end='')\nvm = VM(\"print('a', end='')\\nprint('b')\", output_writer=forward)\nprint(vm.run(), end='')\nprint(chunks)\n",
    )
    .unwrap();
    assert_eq!(stdout, "ab\nab\n['a', 'b\\n']\n");
}

#[test]
fn unbuffered_writer_and_configuration_survive_exec() {
    let stdout = execute(
        "chunks = []\ndef forward(text):\n    global chunks\n    chunks += [text]\nvm = VM(\"print('first')\", output_writer=forward, buffer_output=False)\nprint(vm.run() == '')\nprint(vm.exec(\"print('second')\") == '')\nprint(vm.stdout() == '')\nprint(chunks)\n",
    )
    .unwrap();
    assert_eq!(stdout, "True\nTrue\nTrue\n['first\\n', 'second\\n']\n");
}

#[test]
fn writer_text_saved_by_parent_survives_child_disposal() {
    let mut session = HostSession::new(
        "received = []\ndef writer(text):\n    received.append(text)\nchild = VM(\"print('hello')\", output_writer=writer)\nchild.run()\nchild.dispose()\nprint(received)\n",
        ResourceLimits::default(),
        CompileLimits::default(),
        false,
    )
    .unwrap();
    session.resume().unwrap();
    assert_eq!(session.view().unwrap().stdout, b"['hello\\n']\n");
    assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
}

#[test]
fn nested_writers_chain_but_grandchildren_do_not_inherit() {
    let stdout = execute(
        "def layer_1_output(text):\n    print(text, end='')\nsub = VM(\"def layer_2_output(text):\\n    print(text, end='')\\ninner = VM('print(\\\"deep\\\")', output_writer=layer_2_output)\\nout = inner.run()\\nprint(out, end='')\", output_writer=layer_1_output)\nsub.run()\n",
    )
    .unwrap();
    assert_eq!(stdout, "deep\ndeep\n");

    let stdout = execute(
        "def forward(text):\n    print(text, end='')\nsub = VM(\"inner = VM('print(\\\"inner\\\")')\\ninner.run()\", output_writer=forward)\nsub.run()\n",
    )
    .unwrap();
    assert_eq!(stdout, "");
}

#[test]
fn writer_retains_closures_and_accepts_granted_functions() {
    let stdout = execute(
        "def make_writer(prefix):\n    def writer(text):\n        print(prefix + text, end='')\n    return writer\nsub = VM('print(\"child\")', output_writer=make_writer('[live] '))\nsub.run()\n",
    )
    .unwrap();
    assert_eq!(stdout, "[live] child\n");

    let stdout = execute(
        "def forward(text):\n    print(text, end='')\nsub = VM(\"from __addon__ import forward\\ninner = VM('print(\\\"host\\\")', output_writer=forward)\\ninner.run()\", addons={'forward': forward})\nsub.run()\n",
    )
    .unwrap();
    assert_eq!(stdout, "host\n");
}

#[test]
fn writer_errors_are_catchable_at_the_triggering_print() {
    let stdout = execute(
        "def forward(text):\n    if text == 'bad\\n':\n        raise 'boom'\nsub = VM(\"try:\\n    print('bad')\\nexcept raise_error:\\n    print('caught')\", output_writer=forward)\nprint(sub.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "bad\ncaught\n");

    let stdout = execute(
        "def forward(text):\n    if text == 'bad\\n':\n        raise 'boom'\nsub = VM(\"try:\\n    print('bad')\\nexcept raise_error as error:\\n    for frame in error.frames:\\n        print(frame.function, frame.line)\", output_writer=forward)\nprint(sub.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "bad\n<module> 2\noutput_writer None\n");
}

#[test]
fn writer_cannot_suspend_the_triggering_print() {
    let stdout = execute(
        "def waiting(text):\n    if text == 'x\\n':\n        input()\nsub = VM(\"try:\\n    print('x')\\nexcept runtime_error:\\n    print('synchronous')\", output_writer=waiting)\nprint(sub.run(), end='')\n",
    )
    .unwrap();
    assert_eq!(stdout, "x\nsynchronous\n");
}

#[test]
fn writer_must_be_a_function_and_runs_under_the_child_quota() {
    let error = execute("vm = VM('', output_writer=42)\n").unwrap_err();
    assert_eq!(error.kind, ErrorKind::TypeError);

    let error = execute(
        "def busy(text):\n    i = 0\n    while i < 1000:\n        i += 1\nsub = VM('print(\"x\")', output_writer=busy, max_work=200)\nsub.run()\n",
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
}

#[test]
fn writer_applies_to_entry_files_and_exec_before_the_first_run() {
    let stdout = execute(
        "chunks = []\ndef forward(text):\n    global chunks\n    chunks += [text]\nfs = VFS()\nfs.write_file('/main', \"print('entry')\")\nvm = VM(entry_file='/main', fs=fs, output_writer=forward)\nvm.run()\nother = VM('pass', output_writer=forward)\nother.exec(\"print('exec')\")\nnone = VM('', output_writer=None)\nnone.run()\nprint(chunks)\n",
    )
    .unwrap();
    assert_eq!(stdout, "['entry\\n', 'exec\\n']\n");
}

#[test]
fn writer_execution_has_an_exact_work_boundary() {
    let source = "def forward(text):\n    print(text, end='')\nvm = VM(\"print('绢🙂')\", output_writer=forward)\nvm.run()\n";
    let unlimited = ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    };
    let (_, required) = execute_with_limits(source, unlimited).unwrap();
    let error = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required - 1),
            ..unlimited
        },
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    let (_, actual) = execute_with_limits(
        source,
        ResourceLimits {
            max_work: Some(required),
            ..unlimited
        },
    )
    .unwrap();
    assert_eq!(actual, required);
}

#[test]
fn rejected_output_preserves_the_prefix_without_calling_writer() {
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: None,
        ..ResourceLimits::default()
    });
    let root = kernel.root();
    let program = kernel
        .compile_root(
            root,
            "chunks = []\ndef forward(text):\n    global chunks\n    chunks += [text]\nvm = VM(\"print('abc')\", output_writer=forward, max_output_octets=2)\nvm.run()\n",
            CompileLimits::default(),
        )
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    let error = vm.run(&program, &mut meter).unwrap_err();
    assert_eq!(error.kind, ErrorKind::ResourceExhausted);
    let chunks = vm
        .register(&program, "chunks")
        .and_then(Value::as_sequence)
        .unwrap()
        .0;
    assert!(meter.sequence(chunks).unwrap().elements().is_empty());
    let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
    let child = meter.vm(target).unwrap().child_account().unwrap();
    assert_eq!(meter.account_output_octets(child).unwrap(), 2);
    assert!(vm.stdout().is_empty());
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn writer_text_and_frames_survive_collection_at_every_slice() {
    let source = "def make(prefix):\n    def writer(text):\n        print(prefix + text, end='')\n    return writer\nvm = VM(\"print('绢🙂' * 30)\", output_writer=make('live:'))\nout = vm.run()\nprint(len(out))\n";
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    loop {
        let progress = vm.step(&program, &mut meter).unwrap();
        drop(meter);
        let mut roots = EngineRoots::default();
        roots.add_session(&program, &vm);
        kernel.run_collection(&roots).unwrap();
        meter = kernel.meter(kernel.route(&[root]).unwrap());
        if progress == Progress::Done(()) {
            break;
        }
    }
    let stdout = String::from_utf8(vm.stdout().bytes()).unwrap();
    assert!(stdout.ends_with("61\n"), "{stdout:?}");
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
    assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
}

#[test]
fn disposal_during_output_or_writer_execution_releases_every_object() {
    let source = "def writer(text):\n    i = 0\n    while i < 3:\n        i += 1\n    print(text, end='')\nvm = VM(\"print('abcdef', end='')\\nprint('next')\", output_writer=writer)\nvm.run()\n";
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
        let disposed = session.dispose().unwrap_or_else(|error| {
            panic!("slice {slices}: {error:?}");
        });
        assert_eq!(disposed.live_heap_bytes, 0, "slice {slices}");
    }
}
