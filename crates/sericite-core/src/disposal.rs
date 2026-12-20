use std::rc::Rc;

use crate::Kernel;
use crate::accounting::{AccountId, AllocationReceipt, Meter};
use crate::compiler::CompiledProgram;
use crate::engine::{EngineError, EngineScratch, EngineScratchReceipt};
use crate::error::Error;
use crate::heap::{Handle, VmState};
use crate::input::VirtualInput;
use crate::iteration::NextJob;
use crate::job::Progress;
use crate::module::ModuleEnvironment;
use crate::native::VmRunJob;
use crate::observation::StateReason;
use crate::output::VirtualStdout;
use crate::vm::{PendingOperation, RegisterVm};

#[derive(Debug, Default)]
pub(crate) struct DisposalQueue {
    parts: Vec<DisposalPart>,
    receipts: Vec<EngineScratchReceipt>,
    scratch: Option<Rc<EngineScratch>>,
    failure: Option<EngineError>,
}

#[derive(Debug)]
enum DisposalPart {
    Object(Handle),
    Program(Box<CompiledProgram>),
    Execution(Box<RegisterVm>),
    VmRun(Box<VmRunJob>),
    Module(ModuleEnvironment),
    Input(VirtualInput),
    Stdout(VirtualStdout),
    Scratch(AllocationReceipt),
    Retire {
        account: AccountId,
        handle: Handle,
        state: VmState,
        reason: StateReason,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DisposalReport {
    pub objects: usize,
    pub bytes: u64,
}

#[derive(Debug)]
pub struct DisposalJob {
    queue: DisposalQueue,
    initial: Option<Handle>,
    retain_tombstone: bool,
    reason: StateReason,
    control_account: Option<AccountId>,
    pending_disposals: Vec<(AccountId, Handle, VmState, StateReason)>,
    report: DisposalReport,
}

impl DisposalQueue {
    fn push_part(&mut self, part: DisposalPart) -> Result<(), EngineError> {
        if self.parts.len() == self.parts.capacity() {
            let additional = self.parts.capacity().max(1);
            let receipt = self
                .scratch
                .as_ref()
                .map(|scratch| scratch.reserve((additional * size_of::<DisposalPart>()) as u64))
                .transpose()?;
            self.parts
                .try_reserve_exact(additional)
                .map_err(|_| EngineError::ScratchLimitExceeded)?;
            if let Some(receipt) = receipt {
                self.receipts.push(receipt);
            }
        }
        self.parts.push(part);
        Ok(())
    }

    fn ensure_spare(&mut self, spare: usize) -> Result<(), EngineError> {
        let required = self.parts.len().saturating_add(spare);
        if self.parts.capacity() >= required {
            return Ok(());
        }
        let additional = required - self.parts.capacity();
        let receipt = self
            .scratch
            .as_ref()
            .map(|scratch| scratch.reserve((additional * size_of::<DisposalPart>()) as u64))
            .transpose()?;
        self.parts
            .try_reserve_exact(additional)
            .map_err(|_| EngineError::ScratchLimitExceeded)?;
        if let Some(receipt) = receipt {
            self.receipts.push(receipt);
        }
        Ok(())
    }

    pub(crate) fn defer_receipt(&mut self, receipt: AllocationReceipt) {
        if self.failure.is_some() {
            return;
        }
        if let Err(error) = self.push_part(DisposalPart::Scratch(receipt)) {
            self.failure = Some(error);
        }
    }

    fn take_failure(&mut self) -> Result<(), EngineError> {
        if let Some(error) = self.failure.take() {
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn object(&mut self, handle: Handle) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Object(handle))
    }

    fn program(&mut self, program: Box<CompiledProgram>) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Program(program))
    }

    fn execution(&mut self, execution: Box<RegisterVm>) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Execution(execution))
    }

    fn vm_run(&mut self, job: Box<VmRunJob>) -> Result<(), EngineError> {
        self.push_part(DisposalPart::VmRun(job))
    }

    fn input(&mut self, input: VirtualInput) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Input(input))
    }

    fn module(&mut self, module: ModuleEnvironment) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Module(module))
    }

    fn stdout(&mut self, stdout: VirtualStdout) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Stdout(stdout))
    }

    fn retire(
        &mut self,
        account: AccountId,
        handle: Handle,
        state: VmState,
        reason: StateReason,
    ) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Retire {
            account,
            handle,
            state,
            reason,
        })
    }
}

impl DisposalJob {
    pub fn new(handle: Handle, retain_tombstone: bool) -> Self {
        Self {
            queue: DisposalQueue::default(),
            initial: Some(handle),
            retain_tombstone,
            reason: if retain_tombstone {
                StateReason::Dispose
            } else {
                StateReason::Gc
            },
            control_account: None,
            pending_disposals: Vec::new(),
            report: DisposalReport::default(),
        }
    }

    pub fn with_reason(mut self, reason: StateReason) -> Self {
        self.reason = reason;
        self
    }

    fn release_object(&mut self, handle: Handle, meter: &mut Meter<'_>) -> Result<(), EngineError> {
        if !meter.is_live(handle) {
            return Ok(());
        }
        if matches!(meter.heap.object(handle)?, crate::heap::Object::Home(_)) {
            if let Some(root) = self.control_account {
                let account = meter.heap.home(handle)?.state().borrow().account;
                if !meter.ledger.controls_account(root, account)? {
                    return Ok(());
                }
            }
            let parts = meter.detach_home(handle)?;
            self.report.bytes += parts.released_bytes;
            self.report.objects += 1;
            for (_, value) in parts.addon_values {
                if let Some(handle) = value.as_handle() {
                    self.queue.object(handle)?;
                }
            }
            if let Some(writer) = parts.output_writer {
                self.queue.object(writer.function)?;
                self.queue.object(writer.name)?;
            }
            for function in parts.owned_functions {
                self.queue.object(function)?;
            }
            for output in parts.owned_output {
                self.queue.object(output)?;
            }
            for module in parts.modules {
                self.queue.object(module.handle)?;
            }
            if let Some(receipt) = parts.module_root_receipt {
                self.queue.defer_receipt(receipt);
            }
            self.queue.module(parts.module)?;
            self.queue.input(parts.input)?;
            self.queue.stdout(parts.stdout)?;
            if let Some(workspace) = parts.workspace {
                self.queue.object(workspace)?;
            }
            return Ok(());
        }
        if matches!(meter.heap.object(handle)?, crate::heap::Object::Module(_)) {
            let parts = meter.detach_module(handle)?;
            self.report.bytes += parts.released_bytes;
            self.report.objects += 1;
            self.queue.module(parts.environment)?;
            if let Some(program) = parts.program {
                self.queue.program(meter.take_program(program)?)?;
            }
            if let Some(parent) = parts.parent {
                self.queue.object(parent)?;
            }
            return Ok(());
        }
        if matches!(meter.heap.object(handle)?, crate::heap::Object::Vm(_)) {
            let mut state = meter.vm(handle)?.state();
            if state == VmState::Disposed && self.retain_tombstone {
                return Ok(());
            }
            if state != VmState::Disposed {
                if self.reason == StateReason::Dispose
                    && matches!(
                        state,
                        VmState::Ready | VmState::WaitingInput | VmState::Paused
                    )
                {
                    meter.heap.vm_with_receipt_mut(handle)?.0.state = VmState::Terminated;
                    meter.emit_vm_state(
                        handle,
                        state,
                        VmState::Terminated,
                        StateReason::Dispose,
                        None,
                        None,
                    )?;
                    state = VmState::Terminated;
                }
                let parts = meter.detach_vm(handle)?;
                self.report.bytes += parts.released_bytes;
                let retirement = parts
                    .child_account
                    .map(|account| (account, state, self.reason));
                for (_, value) in parts.addon_values {
                    if let Some(handle) = value.as_handle() {
                        self.queue.object(handle)?;
                    }
                }
                if let Some(writer) = parts.output_writer {
                    self.queue.object(writer.function)?;
                    self.queue.object(writer.name)?;
                }
                if let Some(program) = parts.program {
                    self.queue.program(meter.take_program(program)?)?;
                }
                self.queue.input(parts.input)?;
                if let Some(workspace) = parts.workspace {
                    self.queue.object(workspace)?;
                }
                if let Some(execution) = parts.execution {
                    self.queue.execution(execution)?;
                }
                if let Some((account, state, reason)) = retirement {
                    let event_state =
                        if reason == StateReason::Dispose && state != VmState::Allocated {
                            VmState::Terminated
                        } else {
                            state
                        };
                    self.queue.retire(account, handle, event_state, reason)?;
                }
            }
            if !self.retain_tombstone {
                self.report.bytes += meter.remove_detached(handle)?;
                self.report.objects += 1;
            }
            return Ok(());
        }
        let bytes = meter.heap.allocation_size(handle)?;
        meter.release(handle)?;
        self.report.objects += 1;
        self.report.bytes += bytes;
        Ok(())
    }

    fn release_receipt(&mut self, receipt: AllocationReceipt, meter: &mut Meter<'_>) {
        self.report.bytes += receipt.bytes;
        meter.release_scratch(receipt);
    }

    fn disassemble_next(&mut self, job: NextJob, meter: &mut Meter<'_>) -> Result<(), EngineError> {
        let queue = &mut self.queue;
        job.abort(&mut meter.reborrow_deferred(queue))?;
        self.queue.take_failure()
    }

    fn disassemble_pending(
        &mut self,
        pending: PendingOperation,
        meter: &mut Meter<'_>,
    ) -> Result<(), EngineError> {
        match pending {
            PendingOperation::Arithmetic(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Concat(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Deep(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Contains(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Import(mut pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
                for (handle, program) in pending.job.take_retired() {
                    if let Some(handle) = handle {
                        self.queue.object(handle)?;
                    }
                    if let Some(program) = program {
                        self.queue.program(meter.take_program(program)?)?;
                    }
                }
            }
            PendingOperation::ModuleAttribute(_) => {}
            PendingOperation::Native(mut pending) => {
                if let Some(created) = pending.job.take_created() {
                    for handle in created.handles {
                        self.queue.object(handle)?;
                    }
                    if let Some(receipt) = created.receipt {
                        self.queue.defer_receipt(receipt);
                    }
                }
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Sequence(mut pending) => {
                if let Some(created) = pending.job.take_created() {
                    for handle in created.handles {
                        self.queue.object(handle)?;
                    }
                    if let Some(receipt) = created.receipt {
                        self.queue.defer_receipt(receipt);
                    }
                }
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::FunctionBuild(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::SchemaBuild(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Attribute(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Contract(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue));
                self.queue.take_failure()?;
            }
            PendingOperation::Call(job) => {
                let queue = &mut self.queue;
                job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::FrameReturn(job) => {
                let queue = &mut self.queue;
                job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::ListAppend(job) => {
                let queue = &mut self.queue;
                job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::DictAccess(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::DictBuild(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Iteration(pending) => {
                self.disassemble_next(pending.job, meter)?;
            }
            PendingOperation::Unpack(pending) => {
                self.disassemble_next(pending.job, meter)?;
            }
            PendingOperation::Print(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Compare(_)
            | PendingOperation::Numeric(_)
            | PendingOperation::Index(_)
            | PendingOperation::Raise(_)
            | PendingOperation::BareRaise(_)
            | PendingOperation::Capture(_) => {}
            PendingOperation::ExceptionRecord(pending) => {
                let queue = &mut self.queue;
                pending.job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
        }
        Ok(())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<DisposalReport>, EngineError> {
        if let Some(handle) = self.initial.take() {
            if let Ok(crate::heap::Object::Vm(vm)) = meter.heap.object(handle) {
                self.control_account = vm.child_account;
            }
            self.release_object(handle, meter)?;
            return Ok(Progress::Continue);
        }
        let Some(part) = self.queue.parts.pop() else {
            for (account, handle, state, reason) in self.pending_disposals.drain(..).rev() {
                meter.emit_vm_disposed(account, handle, state, reason)?;
            }
            meter.process_pending_retirements();
            return Ok(Progress::Done(self.report));
        };
        match part {
            DisposalPart::Object(handle) => self.release_object(handle, meter)?,
            DisposalPart::Program(mut program) => {
                if let Some(value) = program.pop_constant() {
                    if let Some(handle) = value.as_handle() {
                        self.queue.object(handle)?;
                    }
                    if program.has_constants() || program.has_receipts() || program.has_history() {
                        self.queue.program(program)?;
                    }
                } else if let Some(receipt) = program.pop_receipt() {
                    self.release_receipt(receipt, meter);
                    if program.has_receipts() || program.has_history() {
                        self.queue.program(program)?;
                    }
                } else if let Some(history) = program.pop_program() {
                    self.queue.program(program)?;
                    self.queue.program(meter.take_program(history)?)?;
                }
            }
            DisposalPart::VmRun(job) => {
                let queue = &mut self.queue;
                job.abort(&mut meter.reborrow_deferred(queue))?;
                self.queue.take_failure()?;
            }
            DisposalPart::Execution(mut execution) => {
                if let Some(task) = execution.pop_drive_task() {
                    self.queue.execution(execution)?;
                    self.queue.vm_run(task)?;
                } else if let Some(writer) = execution.take_output_writer() {
                    self.queue.execution(execution)?;
                    let queue = &mut self.queue;
                    writer.abort(&mut meter.reborrow_deferred(queue))?;
                    self.queue.take_failure()?;
                } else if let Some((handle, program)) = execution.pop_retired_import() {
                    self.queue.execution(execution)?;
                    if let Some(handle) = handle {
                        self.queue.object(handle)?;
                    }
                    if let Some(program) = program {
                        self.queue.program(meter.take_program(program)?)?;
                    }
                } else if let Some(pending) = execution.take_pending() {
                    self.queue.execution(execution)?;
                    self.disassemble_pending(pending, meter)?;
                } else if let Some(job) = execution.take_unwind_discard() {
                    self.queue.execution(execution)?;
                    self.disassemble_pending(PendingOperation::FrameReturn(job), meter)?;
                } else if let Some(job) = execution.pop_iterator() {
                    self.queue.execution(execution)?;
                    self.disassemble_next(job, meter)?;
                } else if let Some(handle) = execution.pop_owned() {
                    self.queue.execution(execution)?;
                    self.queue.object(handle)?;
                } else if execution.has_receipts() {
                    if let Some(receipt) = execution.pop_receipt() {
                        self.release_receipt(receipt, meter);
                    }
                    self.queue.execution(execution)?;
                } else if let Some(mut frame) = execution.detach_caller() {
                    let session_home = execution.session_home_handle();
                    self.queue.execution(execution)?;
                    if let Some(home) = frame.home.take()
                        && home.handle == session_home
                    {
                        self.queue.object(home.handle)?;
                    }
                    let queue = &mut self.queue;
                    frame.abort(&mut meter.reborrow_deferred(queue))?;
                    self.queue.take_failure()?;
                } else if let Some(workspace) = execution.take_workspace() {
                    self.queue.execution(execution)?;
                    self.queue.object(workspace)?;
                } else if let Some(home) = execution.take_home() {
                    self.queue.execution(execution)?;
                    self.queue.object(home)?;
                }
            }
            DisposalPart::Module(mut module) => {
                if let Some(receipt) = module.pop_receipt() {
                    self.release_receipt(receipt, meter);
                }
                if module.has_receipts() {
                    self.queue.module(module)?;
                }
            }
            DisposalPart::Input(mut input) => {
                if let Some(receipt) = input.pop_storage_receipt() {
                    self.release_receipt(receipt, meter);
                }
                if input.has_storage() {
                    self.queue.input(input)?;
                }
            }
            DisposalPart::Stdout(mut stdout) => {
                if stdout.drop_newest_chunk() {
                    self.queue.stdout(stdout)?;
                }
            }
            DisposalPart::Scratch(receipt) => self.release_receipt(receipt, meter),
            DisposalPart::Retire {
                account,
                handle,
                state,
                reason,
            } => {
                meter.defer_nested_retirement(account);
                if state != VmState::Allocated {
                    self.pending_disposals
                        .push((account, handle, state, reason));
                }
            }
        }
        Ok(Progress::Continue)
    }

    fn required_spare(&self, meter: &Meter<'_>) -> usize {
        if self.initial.is_some() {
            return 4;
        }
        match self.queue.parts.last() {
            Some(DisposalPart::Object(handle)) => match meter.heap.object(*handle) {
                Ok(crate::heap::Object::Home(home)) => {
                    let home = home.state();
                    let home = home.borrow();
                    8 + home.owned_functions.len()
                        + home.owned_output.len()
                        + home.addons.len()
                        + home.modules.len()
                }
                Ok(crate::heap::Object::Module(_)) => 4,
                Ok(crate::heap::Object::Vm(vm)) => 4 + vm.addons.len(),
                _ => 4,
            },
            Some(DisposalPart::Program(_)) => 2,
            Some(DisposalPart::VmRun(job)) => 4 + job.created_len(),
            Some(DisposalPart::Execution(execution)) => 64 + execution.disposal_created_hint(),
            Some(
                DisposalPart::Module(_)
                | DisposalPart::Input(_)
                | DisposalPart::Stdout(_)
                | DisposalPart::Scratch(_)
                | DisposalPart::Retire { .. },
            )
            | None => 0,
        }
    }

    pub fn step_engine(
        &mut self,
        kernel: &mut Kernel,
    ) -> Result<Progress<DisposalReport>, EngineError> {
        self.queue.scratch = Some(Rc::clone(&kernel.engine.scratch));
        let root = kernel.root();
        let route = kernel.ledger.route(&[root])?;
        let mut meter = Meter::new(
            &mut kernel.ledger,
            &mut kernel.heap,
            &mut kernel.programs,
            &mut kernel.debug,
            route,
            kernel.rooted_disposal,
        );
        meter.disposal_mode = crate::accounting::DisposalMode::Sweep;
        let spare = self.required_spare(&meter);
        self.queue.ensure_spare(spare)?;
        let result = self.step(&mut meter);
        meter.disposal_mode = crate::accounting::DisposalMode::Immediate;
        result
    }

    pub fn run(self, meter: &mut Meter<'_>) -> Result<DisposalReport, Error> {
        let previous = meter.disposal_mode;
        if meter.rooted_disposal && previous != crate::accounting::DisposalMode::Sweep {
            meter.disposal_mode = crate::accounting::DisposalMode::Deferred;
        }
        let result = self.run_inner(meter);
        meter.disposal_mode = previous;
        result
    }

    fn run_inner(mut self, meter: &mut Meter<'_>) -> Result<DisposalReport, Error> {
        loop {
            match self.step(meter) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(report)) => return Ok(report),
                Err(error) => return Err(error.into()),
            }
        }
    }
}
