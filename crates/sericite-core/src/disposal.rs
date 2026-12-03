use crate::accounting::{AccountId, AllocationReceipt, Meter};
use crate::compiler::CompiledProgram;
use crate::error::Error;
use crate::heap::{Handle, VmState};
use crate::job::Progress;
use crate::trace::Trace;
use crate::vm::{PendingOperation, RegisterVm};

#[derive(Debug)]
pub(crate) struct DisposalQueue {
    parts: Vec<DisposalPart>,
}

#[derive(Debug)]
enum DisposalPart {
    Object(Handle),
    Program(Box<CompiledProgram>),
    Execution(Box<RegisterVm>),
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
    retain_tombstone: bool,
    report: DisposalReport,
}

impl DisposalQueue {
    pub(crate) fn defer_receipt(&mut self, receipt: AllocationReceipt) {
        self.parts.push(DisposalPart::Scratch(receipt));
    }

    fn object(&mut self, handle: Handle) {
        self.parts.push(DisposalPart::Object(handle));
    }

    fn program(&mut self, program: Box<CompiledProgram>) {
        self.parts.push(DisposalPart::Program(program));
    }

    fn execution(&mut self, execution: Box<RegisterVm>) {
        self.parts.push(DisposalPart::Execution(execution));
    }

    fn retire(&mut self, account: AccountId) {
        self.parts.push(DisposalPart::Retire(account));
    }
}

impl DisposalJob {
    pub fn new(handle: Handle, retain_tombstone: bool) -> Self {
        Self {
            queue: DisposalQueue {
                parts: vec![DisposalPart::Object(handle)],
            },
            retain_tombstone,
            report: DisposalReport::default(),
        }
    }

    fn release_object(&mut self, handle: Handle, meter: &mut Meter<'_>) -> Result<(), Error> {
        if !meter.is_live(handle) {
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
                    self.queue.retire(account);
                }
                if let Some(program) = parts.program {
                    self.queue.program(program);
                }
                if let Some(execution) = parts.execution {
                    self.queue.execution(execution);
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

    fn disassemble_pending(
        &mut self,
        pending: PendingOperation,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        match pending {
            PendingOperation::Arithmetic(pending) => {
                pending
                    .job
                    .trace_handles(&mut |handle| self.queue.object(handle));
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    meter.route.clone(),
                    queue,
                ))?;
            }
            PendingOperation::Concat(pending) => {
                pending
                    .job
                    .trace_handles(&mut |handle| self.queue.object(handle));
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    meter.route.clone(),
                    queue,
                ))?;
            }
            PendingOperation::Compare(pending) => {
                pending
                    .job
                    .trace_handles(&mut |handle| self.queue.object(handle));
            }
            PendingOperation::Native(mut pending) => {
                if let Some((handles, receipt)) = pending.job.take_created() {
                    for handle in handles {
                        self.queue.object(handle);
                    }
                    if let Some(receipt) = receipt {
                        self.queue.defer_receipt(receipt);
                    }
                }
                pending
                    .job
                    .trace_for_disposal(&mut |handle| self.queue.object(handle));
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    meter.route.clone(),
                    queue,
                ))?;
            }
            PendingOperation::Numeric(pending) => {
                pending
                    .job
                    .trace_handles(&mut |handle| self.queue.object(handle));
            }
            PendingOperation::Sequence(mut pending) => {
                if let Some((handles, receipt)) = pending.job.take_created() {
                    for handle in handles {
                        self.queue.object(handle);
                    }
                    if let Some(receipt) = receipt {
                        self.queue.defer_receipt(receipt);
                    }
                }
                pending
                    .job
                    .trace_handles(&mut |handle| self.queue.object(handle));
                let queue = &mut self.queue;
                pending.job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    meter.route.clone(),
                    queue,
                ))?;
            }
            PendingOperation::Index(pending) => {
                pending
                    .job
                    .trace_handles(&mut |handle| self.queue.object(handle));
            }
            PendingOperation::Print(job) => {
                job.trace_handles(&mut |handle| self.queue.object(handle));
                let queue = &mut self.queue;
                job.abort(&mut Meter::new_deferred(
                    &mut *meter.ledger,
                    &mut *meter.heap,
                    meter.route.clone(),
                    queue,
                ))?;
            }
        }
        Ok(())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<DisposalReport>, Error> {
        let Some(part) = self.queue.parts.pop() else {
            return Ok(Progress::Done(self.report));
        };
        match part {
            DisposalPart::Object(handle) => self.release_object(handle, meter)?,
            DisposalPart::Program(mut program) => {
                if let Some(value) = program.pop_constant() {
                    if let Some(handle) = value.as_handle() {
                        self.queue.object(handle);
                    }
                    if program.has_constants() || program.has_receipts() {
                        self.queue.program(program);
                    }
                } else if let Some(receipt) = program.pop_receipt() {
                    self.release_receipt(receipt, meter);
                    if program.has_receipts() {
                        self.queue.program(program);
                    }
                }
            }
            DisposalPart::Execution(mut execution) => {
                if let Some(pending) = execution.take_pending() {
                    self.queue.parts.push(DisposalPart::Execution(execution));
                    self.disassemble_pending(pending, meter)?;
                } else if let Some(handle) = execution.pop_owned() {
                    self.queue.parts.push(DisposalPart::Execution(execution));
                    self.queue.object(handle);
                } else if let Some(receipt) = execution.pop_receipt() {
                    self.release_receipt(receipt, meter);
                    if execution.has_receipts() {
                        self.queue.execution(execution);
                    }
                }
            }
            DisposalPart::Scratch(receipt) => self.release_receipt(receipt, meter),
            DisposalPart::Retire(account) => meter.retire_nested_target(account)?,
        }
        Ok(Progress::Continue)
    }

    pub fn run(mut self, meter: &mut Meter<'_>) -> Result<DisposalReport, Error> {
        loop {
            match self.step(meter)? {
                Progress::Continue => {}
                Progress::Done(report) => return Ok(report),
            }
        }
    }
}
