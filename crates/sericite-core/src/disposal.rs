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
use crate::output::VirtualStdout;
use crate::trace::Trace;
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
    Module(ModuleEnvironment),
    Input(VirtualInput),
    Stdout(VirtualStdout),
    Scratch(AllocationReceipt),
    Retire(AccountId),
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

    fn object(&mut self, handle: Handle) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Object(handle))
    }

    fn program(&mut self, program: Box<CompiledProgram>) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Program(program))
    }

    fn execution(&mut self, execution: Box<RegisterVm>) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Execution(execution))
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

    fn retire(&mut self, account: AccountId) -> Result<(), EngineError> {
        self.push_part(DisposalPart::Retire(account))
    }

    fn trace_with(
        &mut self,
        trace: impl FnOnce(&mut dyn FnMut(Handle)),
    ) -> Result<(), EngineError> {
        let mut failure = None;
        trace(&mut |handle| {
            if failure.is_none()
                && let Err(error) = self.object(handle)
            {
                failure = Some(error);
            }
        });
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }
}

impl DisposalJob {
    pub fn new(handle: Handle, retain_tombstone: bool) -> Self {
        Self {
            queue: DisposalQueue::default(),
            initial: Some(handle),
            retain_tombstone,
            report: DisposalReport::default(),
        }
    }

    fn release_object(&mut self, handle: Handle, meter: &mut Meter<'_>) -> Result<(), EngineError> {
        if !meter.is_live(handle) {
            return Ok(());
        }
        if matches!(meter.heap.object(handle)?, crate::heap::Object::Home(_)) {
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
            self.queue.module(parts.module)?;
            self.queue.input(parts.input)?;
            self.queue.stdout(parts.stdout)?;
            if let Some(workspace) = parts.workspace {
                self.queue.object(workspace)?;
            }
            return Ok(());
        }
        if matches!(meter.heap.object(handle)?, crate::heap::Object::Vm(_)) {
            let state = meter.vm(handle)?.state();
            if state == VmState::Disposed && self.retain_tombstone {
                return Ok(());
            }
            if state != VmState::Disposed {
                let parts = meter.detach_vm(handle)?;
                self.report.bytes += parts.released_bytes;
                if let Some(account) = parts.child_account {
                    self.queue.retire(account)?;
                }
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
        self.queue
            .trace_with(|visitor| job.trace_handles(visitor))?;
        let queue = &mut self.queue;
        job.abort(&mut Meter::new_deferred(
            &mut *meter.ledger,
            &mut *meter.heap,
            &mut *meter.programs,
            meter.route.clone(),
            queue,
        ))?;
        self.queue.take_failure()
    }

    fn disassemble_pending(
        &mut self,
        pending: PendingOperation,
        meter: &mut Meter<'_>,
    ) -> Result<(), EngineError> {
        match pending {
            PendingOperation::Arithmetic(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Concat(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Compare(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
            }
            PendingOperation::Deep(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Contains(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Native(mut pending) => {
                if let Some(created) = pending.job.take_created() {
                    for handle in created.handles {
                        self.queue.object(handle)?;
                    }
                    if let Some(receipt) = created.receipt {
                        self.queue.defer_receipt(receipt);
                    }
                }
                self.queue
                    .trace_with(|visitor| pending.job.trace_for_disposal(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Numeric(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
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
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::FunctionBuild(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::SchemaBuild(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Attribute(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Contract(pending) => {
                self.queue.trace_with(|visitor| {
                    pending.job.trace_handles(visitor);
                    pending.value.trace_handles(visitor);
                })?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ));
                self.queue.take_failure()?;
            }
            PendingOperation::Call(job) => {
                self.queue
                    .trace_with(|visitor| job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::FrameReturn(job) => {
                self.queue
                    .trace_with(|visitor| job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::ListAppend(job) => {
                self.queue
                    .trace_with(|visitor| job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Index(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
            }
            PendingOperation::DictAccess(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::DictBuild(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Iteration(pending) => {
                self.disassemble_next(pending.job, meter)?;
            }
            PendingOperation::Unpack(pending) => {
                self.disassemble_next(pending.job, meter)?;
            }
            PendingOperation::Print(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
            PendingOperation::Raise(job) => {
                self.queue
                    .trace_with(|visitor| job.trace_handles(visitor))?;
            }
            PendingOperation::BareRaise(_) | PendingOperation::Capture(_) => {}
            PendingOperation::ExceptionRecord(pending) => {
                self.queue
                    .trace_with(|visitor| pending.job.trace_handles(visitor))?;
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    &mut *meter.programs,
                    meter.route.clone(),
                    queue,
                ))?;
                self.queue.take_failure()?;
            }
        }
        Ok(())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<DisposalReport>, EngineError> {
        if let Some(handle) = self.initial.take() {
            self.release_object(handle, meter)?;
            return Ok(Progress::Continue);
        }
        let Some(part) = self.queue.parts.pop() else {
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
            DisposalPart::Execution(mut execution) => {
                if let Some(writer) = execution.take_output_writer() {
                    self.queue.execution(execution)?;
                    self.queue
                        .trace_with(|visitor| writer.trace_handles(visitor))?;
                    let queue = &mut self.queue;
                    writer.abort(&mut Meter::new_deferred(
                        &mut *meter.ledger,
                        &mut *meter.heap,
                        &mut *meter.programs,
                        meter.route.clone(),
                        queue,
                    ))?;
                    self.queue.take_failure()?;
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
                    self.queue.execution(execution)?;
                    if let Some(home) = frame.home.take() {
                        self.queue.object(home.handle)?;
                    }
                    let queue = &mut self.queue;
                    frame.abort(&mut Meter::new_deferred(
                        &mut *meter.ledger,
                        &mut *meter.heap,
                        &mut *meter.programs,
                        meter.route.clone(),
                        queue,
                    ))?;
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
            DisposalPart::Retire(account) => meter.retire_nested_target(account)?,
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
                    8 + home.owned_functions.len() + home.addons.len()
                }
                Ok(crate::heap::Object::Vm(vm)) => 4 + vm.addons.len(),
                _ => 4,
            },
            Some(DisposalPart::Program(_)) => 2,
            Some(DisposalPart::Execution(execution)) => 64 + execution.disposal_created_hint(),
            Some(
                DisposalPart::Module(_)
                | DisposalPart::Input(_)
                | DisposalPart::Stdout(_)
                | DisposalPart::Scratch(_)
                | DisposalPart::Retire(_),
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
            route,
        );
        let spare = self.required_spare(&meter);
        self.queue.ensure_spare(spare)?;
        self.step(&mut meter)
    }

    pub fn run(mut self, meter: &mut Meter<'_>) -> Result<DisposalReport, Error> {
        loop {
            match self.step(meter) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(report)) => return Ok(report),
                Err(error) => return Err(error.into()),
            }
        }
    }
}
