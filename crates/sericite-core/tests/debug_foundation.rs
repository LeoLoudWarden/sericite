use sericite_core::Kernel;
use sericite_core::compiler::CompileLimits;
use sericite_core::debug::DebugPosition;
use sericite_core::error::ErrorKind;
use sericite_core::isa::{CodeUnit, Instruction};
use sericite_core::job::Progress;
use sericite_core::vm::RegisterVm;

fn compile(kernel: &mut Kernel, source: &str) -> sericite_core::compiler::CompiledProgram {
    let root = kernel.root();
    kernel
        .compile_root(root, source, CompileLimits::default())
        .unwrap()
}

fn dispose(kernel: &mut Kernel, vm: RegisterVm, program: sericite_core::compiler::CompiledProgram) {
    let root = kernel.root();
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    vm.dispose(&mut meter).unwrap();
    program.dispose(&mut meter).unwrap();
}

#[test]
fn statement_starts_identify_real_entries_not_line_changes() {
    let mut kernel = Kernel::default();
    let program = compile(&mut kernel, "x = 1\npass\n# comment\nx += 1\nprint(x)\n");
    let entries: Vec<usize> = (0..program.code.instructions.len())
        .filter(|&pc| program.code.is_statement_start(pc))
        .collect();
    let lines: Vec<u32> = entries
        .iter()
        .map(|&pc| program.code.source_lines[pc])
        .collect();
    assert_eq!(lines, [1, 4, 5]);
    assert_eq!(
        program.code.source_lines.len(),
        program.code.instructions.len()
    );
    assert!(program.code.statement_starts.capacity() > 0);
    let vm = RegisterVm::new(
        &program,
        &mut kernel.meter(kernel.route(&[kernel.root()]).unwrap()),
    )
    .unwrap();
    dispose(&mut kernel, vm, program);
}

#[test]
fn empty_pass_and_function_bodies_do_not_create_false_entries() {
    let mut kernel = Kernel::default();
    let program = compile(
        &mut kernel,
        "def identity(value):\n    pass\n    return value\nresult = identity(1)\n",
    );
    let root_entries: Vec<u32> = (0..program.code.instructions.len())
        .filter(|&pc| program.code.is_statement_start(pc))
        .map(|pc| program.code.source_lines[pc])
        .collect();
    assert_eq!(root_entries, [1, 4]);
    let function = &program.functions[0].code;
    let function_entries: Vec<u32> = (0..function.instructions.len())
        .filter(|&pc| function.is_statement_start(pc))
        .map(|pc| function.source_lines[pc])
        .collect();
    assert_eq!(function_entries, [3]);
    let vm = RegisterVm::new(
        &program,
        &mut kernel.meter(kernel.route(&[kernel.root()]).unwrap()),
    )
    .unwrap();
    dispose(&mut kernel, vm, program);
}

#[test]
fn paused_step_preserves_pc_work_and_retirement_until_resume() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = compile(&mut kernel, "x = 1\nx += 1\n");
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.pause_at(DebugPosition::new(1, None));
    let work = meter.account_work(root).unwrap();
    let retired = vm.instructions_retired();
    assert_eq!(vm.step(&program, &mut meter).unwrap(), Progress::Continue);
    assert_eq!(meter.account_work(root).unwrap(), work);
    assert_eq!(vm.instructions_retired(), retired);
    assert_eq!(vm.resume_from_pause(), Some(DebugPosition::new(1, None)));
    assert!(!vm.paused());
    vm.step(&program, &mut meter).unwrap();
    assert_eq!(vm.instructions_retired(), retired + 1);
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn only_uncaught_errors_become_terminal_diagnostics() {
    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = compile(&mut kernel, "int('bad')\n");
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    while vm.step(&program, &mut meter).is_ok() {}
    assert_eq!(
        vm.terminal_error().unwrap().kind,
        ErrorKind::ConversionError
    );
    drop(meter);
    dispose(&mut kernel, vm, program);

    let mut kernel = Kernel::default();
    let root = kernel.root();
    let program = compile(
        &mut kernel,
        "try:\n    int('bad')\nexcept conversion_error:\n    pass\n",
    );
    let route = kernel.route(&[root]).unwrap();
    let mut meter = kernel.meter(route);
    let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
    vm.run(&program, &mut meter).unwrap();
    assert!(vm.terminal_error().is_none());
    drop(meter);
    dispose(&mut kernel, vm, program);
}

#[test]
fn statement_origins_are_distinct_from_diagnostic_lines() {
    let mut kernel = Kernel::default();
    let program = compile(&mut kernel, "pass");
    assert_eq!(program.code.source_lines, [1]);
    assert_eq!(program.code.statement_lines, [None]);
    assert!(!program.code.is_statement_start(0));
    let vm = RegisterVm::new(
        &program,
        &mut kernel.meter(kernel.route(&[kernel.root()]).unwrap()),
    )
    .unwrap();
    dispose(&mut kernel, vm, program);

    let source = "pass\ndef f():\n    pass\ni = 0\nwhile i < 1:\n    i += 1\n    pass\nfor value in [1]:\n    pass\ntry:\n    pass\nfinally:\n    pass\nresult = f()\n";
    let program = compile(&mut kernel, source);
    let pass_lines = [1, 3, 7, 9, 11, 13];
    let check_unit = |unit: &CodeUnit| {
        assert_eq!(unit.statement_lines.len(), unit.instructions.len());
        assert_eq!(unit.source_lines.len(), unit.instructions.len());
        for (pc, instruction) in unit.instructions.iter().enumerate() {
            assert!(!pass_lines.contains(&unit.statement_line(pc).unwrap_or(0)));
            if unit.is_statement_start(pc) {
                assert!(unit.statement_line(pc).is_some());
            }
            if matches!(
                instruction,
                Instruction::Jump { .. }
                    | Instruction::IterDrop { .. }
                    | Instruction::EnterFinally { .. }
                    | Instruction::FinishFinally { .. }
                    | Instruction::Return { .. }
                    | Instruction::Stop
            ) {
                assert_eq!(unit.statement_line(pc), None, "pc {pc}");
            }
        }
    };
    check_unit(&program.code);
    for function in &program.functions {
        check_unit(&function.code);
    }
    let function = &program.functions[0].code;
    assert_eq!(
        function.instructions,
        [Instruction::Return { source: None }]
    );
    assert_eq!(function.source_lines, [3]);
    assert_eq!(function.statement_lines, [None]);
    let vm = RegisterVm::new(
        &program,
        &mut kernel.meter(kernel.route(&[kernel.root()]).unwrap()),
    )
    .unwrap();
    dispose(&mut kernel, vm, program);
}
