#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented
)]

use super::*;

#[derive(Debug)]
pub(crate) struct VmRunSlot {
    target: Handle,
    job: Option<Box<VmRunJob>>,
}

impl VmRunSlot {
    pub(crate) fn new(job: VmRunJob) -> Self {
        Self {
            target: job.target,
            job: Some(Box::new(job)),
        }
    }

    pub(super) fn step(
        &mut self,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        let job = self
            .job
            .as_mut()
            .ok_or_else(|| Error::internal("delegated VM run is missing its driver"))?;
        if meter.vm_drive_active() && !job.has_completion() {
            meter.delegate_vm(self.target)?;
            return Ok(Progress::Continue);
        }
        job.step(context, meter)
    }

    pub(super) fn take(&mut self, target: Handle) -> Result<Box<VmRunJob>, Error> {
        if self.target != target {
            return Err(Error::internal(
                "VM delegation target does not match its slot",
            ));
        }
        self.job
            .take()
            .ok_or_else(|| Error::internal("VM run has already been delegated"))
    }

    pub(super) fn restore(&mut self, child: &mut Option<Box<VmRunJob>>) -> Result<(), Error> {
        let valid = child
            .as_ref()
            .is_some_and(|job| job.target == self.target && job.has_completion());
        if !valid || self.job.is_some() {
            return Err(Error::internal("completed VM run does not match its slot"));
        }
        self.job = child.take();
        Ok(())
    }

    pub(super) fn created_len(&self) -> usize {
        self.job.as_ref().map_or(0, |job| job.created_len())
    }

    pub(super) fn take_created(&mut self) -> Option<CreatedObjects> {
        self.job.as_mut().and_then(|job| job.take_created())
    }

    pub(super) fn driver_mut(&mut self) -> Result<&mut VmRunJob, Error> {
        self.job
            .as_deref_mut()
            .ok_or_else(|| Error::internal("delegated VM execution is missing its driver"))
    }

    pub(super) fn host_call(&self) -> Option<HostCallView> {
        self.job.as_ref().and_then(|job| job.host_call())
    }

    pub(super) fn complete_host_call(
        &mut self,
        call_id: u64,
        response: &[u8],
    ) -> Result<(), Error> {
        self.job
            .as_mut()
            .ok_or_else(|| Error::internal("delegated VM host call has no driver"))?
            .complete_host_call(call_id, response)
    }

    pub(super) fn abort(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.job.take() {
            Some(job) => job.abort(meter),
            None => Ok(()),
        }
    }

    pub(super) fn trace_with(
        &self,
        programs: Option<&ProgramStore>,
        visitor: &mut dyn FnMut(Handle),
    ) {
        self.target.trace_handles(visitor);
        if let Some(job) = &self.job {
            job.trace_with(programs, visitor);
        }
    }
}

#[derive(Debug)]
pub(crate) enum VmDriveJob {
    Run(VmRunSlot),
    Stdout(VmStdoutJob),
}

impl VmDriveJob {
    pub(crate) fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        if meter.vm(target)?.state() == VmState::Terminated {
            Ok(Self::Stdout(VmStdoutJob::new(target, meter)?))
        } else {
            Ok(Self::Run(VmRunSlot::new(VmRunJob::new(target, meter)?)))
        }
    }

    pub(crate) fn step(
        &mut self,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match self {
            Self::Run(job) => job.step(context, meter),
            Self::Stdout(job) => job.step(meter),
        }
    }

    pub(crate) fn host_call(&self) -> Option<HostCallView> {
        match self {
            Self::Run(job) => job.host_call(),
            Self::Stdout(_) => None,
        }
    }

    pub(crate) fn complete_host_call(
        &mut self,
        call_id: u64,
        response: &[u8],
    ) -> Result<(), Error> {
        match self {
            Self::Run(job) => job.complete_host_call(call_id, response),
            Self::Stdout(_) => Err(Error::new(
                crate::error::ErrorKind::RuntimeError,
                "no host call is pending",
            )),
        }
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self {
            Self::Run(mut job) => job.abort(meter),
            Self::Stdout(job) => job.abort(meter),
        }
    }

    pub(crate) fn trace_with(
        &self,
        programs: Option<&ProgramStore>,
        visitor: &mut dyn FnMut(Handle),
    ) {
        match self {
            Self::Run(job) => job.trace_with(programs, visitor),
            Self::Stdout(job) => job.trace_handles(visitor),
        }
    }
}

#[derive(Debug)]
pub(crate) struct VmRunInputsJob {
    pub(crate) target: Handle,
    pub(crate) source: Handle,
    pub(crate) validation_index: usize,
    pub(crate) batch: Option<FeedBatchJob>,
    pub(crate) drive: Option<VmDriveJob>,
}

impl VmRunInputsJob {
    pub(crate) fn new(
        target: Handle,
        source: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        if !matches!(
            meter.sequence(source)?.kind(),
            SequenceKind::List | SequenceKind::Tuple
        ) {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM.run inputs must be a list of strings",
            ));
        }
        Ok(Self {
            target,
            source,
            validation_index: 0,
            batch: None,
            drive: None,
        })
    }

    pub(crate) fn validate_step(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        let length = meter.sequence(self.source)?.elements.len();
        if self.validation_index < length {
            let value = meter.sequence(self.source)?.elements[self.validation_index];
            meter.work(1)?;
            if value.as_string().is_none() {
                return Err(Error::new(
                    ErrorKind::RuntimeError,
                    "VM.run inputs must be a list of strings",
                ));
            }
            self.validation_index += 1;
            return Ok(false);
        }
        self.batch = Some(FeedBatchJob::new(self.target, self.source, meter)?);
        Ok(true)
    }

    pub(crate) fn step(
        &mut self,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if let Some(drive) = &mut self.drive {
            let result = drive.step(context, meter);
            if result.is_err() {
                self.drive = None;
            }
            return result;
        }
        if self.batch.is_none() {
            if self.validation_index == meter.sequence(self.source)?.elements.len()
                && matches!(
                    meter.vm(self.target)?.state(),
                    VmState::Running | VmState::Disposed
                )
            {
                return Err(Error::new(
                    ErrorKind::RuntimeError,
                    "VM cannot accept input in its current state",
                ));
            }
            self.validate_step(meter)?;
            return Ok(Progress::Continue);
        }
        let batch = self
            .batch
            .as_mut()
            .ok_or_else(|| Error::internal("VM input batch is missing"))?;
        match batch.step(meter)? {
            Progress::Continue => Ok(Progress::Continue),
            Progress::Done(Value::None) => {
                self.batch = None;
                self.drive = Some(VmDriveJob::new(self.target, meter)?);
                Ok(Progress::Continue)
            }
            Progress::Done(_) => Err(Error::internal("VM input batch returned a value")),
        }
    }

    pub(crate) fn host_call(&self) -> Option<HostCallView> {
        self.drive.as_ref().and_then(VmDriveJob::host_call)
    }

    pub(crate) fn complete_host_call(
        &mut self,
        call_id: u64,
        response: &[u8],
    ) -> Result<(), Error> {
        match &mut self.drive {
            Some(drive) => drive.complete_host_call(call_id, response),
            None => Err(Error::new(
                crate::error::ErrorKind::RuntimeError,
                "no host call is pending",
            )),
        }
    }

    pub(super) fn take_delegated_vm(&mut self, target: Handle) -> Result<Box<VmRunJob>, Error> {
        match &mut self.drive {
            Some(VmDriveJob::Run(slot)) => slot.take(target),
            _ => Err(Error::internal("VM input run delegation slot is missing")),
        }
    }

    pub(super) fn restore_delegated_vm(
        &mut self,
        child: &mut Option<Box<VmRunJob>>,
    ) -> Result<(), Error> {
        match &mut self.drive {
            Some(VmDriveJob::Run(slot)) => slot.restore(child),
            _ => Err(Error::internal("VM input run restoration slot is missing")),
        }
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(drive) = self.drive.take() {
            return drive.abort(meter);
        }
        if let Some(batch) = self.batch.take() {
            return batch.abort(meter);
        }
        Ok(())
    }
}

impl VmRunInputsJob {
    pub(crate) fn trace_with(
        &self,
        programs: Option<&ProgramStore>,
        visitor: &mut dyn FnMut(Handle),
    ) {
        self.target.trace_handles(visitor);
        self.source.trace_handles(visitor);
        if let Some(batch) = &self.batch {
            batch.trace_handles(visitor);
        }
        if let Some(drive) = &self.drive {
            drive.trace_with(programs, visitor);
        }
    }
}

impl Trace for VmRunInputsJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.trace_with(None, visitor);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VmDrive {
    Run,
    Step,
    StepInstruction,
}

#[derive(Debug)]
pub(crate) struct VmRunJob {
    pub(crate) target: Handle,
    pub(crate) route: AccountRoute,
    pub(crate) program: Option<ProgramId>,
    pub(crate) execution: Option<Box<RegisterVm>>,
    pub(crate) workspace: Handle,
    pub(crate) reader: Option<StdoutReader>,
    pub(crate) output: Option<Handle>,
    pub(crate) output_offset: usize,
    pub(crate) settle_state: VmState,
    pub(crate) initial_state: VmState,
    pub(crate) host_call: Option<HostCallView>,
    pub(crate) drive: VmDrive,
    pub(crate) snapshot: Option<SnapshotJob>,
    pub(crate) dispose_on_settle: bool,
    pub(crate) driver_frame_depth: u32,
    pub(crate) created: Vec<Handle>,
    completion: Option<Result<Value, Error>>,
}

impl VmRunJob {
    pub(crate) fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::with_resume(target, true, meter)
    }

    pub(crate) fn with_resume(
        target: Handle,
        resume: bool,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let parts = meter.begin_vm_run(target)?;
        let program = parts.program;
        let debug_target = parts.debug_target;
        let execution = parts.execution;
        let input = parts.input;
        let workspace = parts.workspace;
        let initial_state = parts.initial_state;
        let buffer_output = parts.buffer_output;
        let addons = parts.addons;
        let output_writer = parts.output_writer;
        let mut route = parts.route;
        let mut execution = match execution {
            Some(mut execution) => {
                execution.set_buffer_output(buffer_output);
                if resume && execution.paused() {
                    execution.resume_from_pause();
                }
                execution.restore_input(input);
                Some(execution)
            }
            None => {
                meter.swap_route(&mut route);
                let code = meter.take_program(program)?;
                let created = RegisterVm::with_workspace(&code, workspace, meter);
                meter.restore_program(code);
                meter.swap_route(&mut route);
                match created {
                    Ok(mut execution) => {
                        execution.set_buffer_output(buffer_output);
                        execution.restore_input(input);
                        Some(Box::new(execution))
                    }
                    Err(error) => {
                        let state = if error.kind == ErrorKind::ResourceExhausted {
                            VmState::ResourceExhausted
                        } else {
                            VmState::Error
                        };
                        meter.heap.vm_with_receipt_mut(target)?.0.terminal_error =
                            Some(error.clone());
                        meter.restore_vm_input(target, input)?;
                        meter.finish_vm_run_observed(
                            target,
                            program,
                            None,
                            workspace,
                            state,
                            initial_state,
                            StateReason::Error,
                            Some(error.kind),
                        )?;
                        return Err(error);
                    }
                }
            }
        };
        if let Some(execution) = execution.as_deref_mut() {
            execution.set_debug_target(debug_target);
        }
        if addons.has_receipt() || !addons.is_empty() {
            execution
                .as_deref_mut()
                .ok_or_else(|| Error::internal("VM execution is missing"))?
                .install_addons(addons, meter)?;
        }
        if let Some(writer) = output_writer {
            execution
                .as_deref_mut()
                .ok_or_else(|| Error::internal("VM execution is missing"))?
                .install_output_writer(Some(writer));
            meter.set_vm_output_writer(target, None)?;
        }
        let driver_frame_depth = execution.as_deref().map_or(0, RegisterVm::frame_depth);
        Ok(Self {
            target,
            route,
            program: Some(program),
            execution,
            workspace,
            reader: None,
            output: None,
            output_offset: 0,
            settle_state: VmState::Done,
            initial_state,
            host_call: None,
            drive: VmDrive::Run,
            snapshot: None,
            dispose_on_settle: false,
            driver_frame_depth,
            created: Vec::new(),
            completion: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_exec(
        target: Handle,
        debug_target: Handle,
        route: AccountRoute,
        program: ProgramId,
        execution: Box<RegisterVm>,
        workspace: Handle,
        output_offset: usize,
        buffer_output: bool,
        initial_state: VmState,
    ) -> Self {
        let mut execution = execution;
        execution.set_buffer_output(buffer_output);
        execution.set_debug_target(debug_target);
        let driver_frame_depth = execution.frame_depth();
        Self {
            target,
            route,
            program: Some(program),
            execution: Some(execution),
            workspace,
            reader: None,
            output: None,
            output_offset,
            settle_state: VmState::Done,
            initial_state,
            host_call: None,
            drive: VmDrive::Run,
            snapshot: None,
            dispose_on_settle: false,
            driver_frame_depth,
            created: Vec::new(),
            completion: None,
        }
    }

    pub(crate) fn new_debug(
        target: Handle,
        drive: VmDrive,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let mut job = Self::new(target, meter)?;
        job.drive = drive;
        job.settle_state = VmState::Ready;
        if let Some(execution) = job.execution.as_deref_mut() {
            execution.reset_statement_drive();
        }
        if let Some(execution) = job.execution.as_deref_mut()
            && execution.paused()
        {
            execution.resume_from_pause();
        }
        Ok(job)
    }

    pub(crate) fn host_call(&self) -> Option<HostCallView> {
        self.host_call.clone()
    }

    pub(crate) fn complete_host_call(
        &mut self,
        call_id: u64,
        response: &[u8],
    ) -> Result<(), Error> {
        let execution = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("VM execution is missing"))?;
        execution.complete_host_call(call_id, response)?;
        self.host_call = None;
        Ok(())
    }

    pub(crate) fn take_delegated_vm(&mut self, target: Handle) -> Result<Box<VmRunJob>, Error> {
        self.execution
            .as_deref_mut()
            .ok_or_else(|| Error::internal("VM parent execution is missing"))?
            .take_delegated_vm(target)
    }

    pub(crate) fn restore_delegated_vm(
        &mut self,
        child: &mut Option<Box<VmRunJob>>,
    ) -> Result<(), Error> {
        self.execution
            .as_deref_mut()
            .ok_or_else(|| Error::internal("VM parent execution is missing"))?
            .restore_delegated_vm(child)
    }

    pub(crate) fn created_len(&self) -> usize {
        self.created.len()
    }

    pub(crate) fn take_created(&mut self) -> Option<CreatedObjects> {
        if self.created.is_empty() {
            return None;
        }
        Some(CreatedObjects {
            handles: std::mem::take(&mut self.created),
            receipt: None,
        })
    }

    pub(crate) fn release_created(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for handle in self.created.drain(..) {
            if meter.is_live(handle) {
                meter.release(handle)?;
            }
        }
        Ok(())
    }

    pub(crate) fn settle(&mut self, meter: &mut Meter<'_>, state: VmState) -> Result<(), Error> {
        let reason = match state {
            VmState::Paused => StateReason::Breakpoint,
            VmState::WaitingInput => StateReason::Input,
            VmState::Error | VmState::ResourceExhausted => StateReason::Error,
            _ => StateReason::Return,
        };
        self.settle_with(meter, state, reason, None)
    }

    pub(crate) fn settle_with(
        &mut self,
        meter: &mut Meter<'_>,
        state: VmState,
        reason: StateReason,
        error_kind: Option<ErrorKind>,
    ) -> Result<(), Error> {
        if let Some(reader) = self.reader.take() {
            self.execution
                .as_mut()
                .ok_or_else(|| Error::internal("VM execution is missing"))?
                .restore_stdout(reader.restore());
        }
        let program = self
            .program
            .take()
            .ok_or_else(|| Error::internal("VM run program is missing"))?;
        meter.finish_vm_run_observed(
            self.target,
            program,
            self.execution.take(),
            self.workspace,
            state,
            self.initial_state,
            reason,
            error_kind,
        )
    }

    pub(crate) fn begin_output(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let stdout = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("VM execution is missing"))?
            .take_stdout();
        let reader = StdoutReader::new(stdout, self.output_offset);
        let length = reader.len();
        match meter.allocate_string(length) {
            Ok(output) => {
                self.reader = Some(reader);
                self.output = Some(output);
                Ok(())
            }
            Err(error) => {
                self.execution
                    .as_mut()
                    .ok_or_else(|| Error::internal("VM execution is missing"))?
                    .restore_stdout(reader.restore());
                self.settle(meter, self.settle_state)?;
                Err(error)
            }
        }
    }

    pub(crate) fn begin_debug_snapshot(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.settle_state = if self
            .execution
            .as_ref()
            .is_some_and(|execution| execution.paused())
        {
            VmState::Paused
        } else if self
            .execution
            .as_ref()
            .is_some_and(|execution| execution.waiting_input())
        {
            VmState::WaitingInput
        } else if self
            .execution
            .as_ref()
            .is_some_and(|execution| execution.is_done())
        {
            VmState::Done
        } else {
            VmState::Ready
        };
        let id = self
            .program
            .ok_or_else(|| Error::internal("VM debug program is missing"))?;
        let program = meter.take_program(id)?;
        let input = self
            .execution
            .as_ref()
            .ok_or_else(|| Error::internal("VM execution is missing"))?
            .snapshot(&program, meter);
        meter.restore_program(program);
        self.snapshot = Some(SnapshotJob::new(input?));
        Ok(())
    }

    pub(crate) fn step_snapshot(
        &mut self,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        let result = (|| {
            let job = self
                .snapshot
                .as_mut()
                .ok_or_else(|| Error::internal("VM snapshot job is missing"))?;
            if let Progress::Done(snapshot) = job.step(meter)? {
                let (output, created) = snapshot.into_value(meter)?;
                self.created = created;
                self.snapshot = None;
                self.settle(meter, self.settle_state)?;
                if self.dispose_on_settle {
                    meter.dispose_vm(self.target)?;
                }
                return Ok(Progress::Done(output));
            }
            Ok(Progress::Continue)
        })();
        if let Err(error) = result {
            self.release_created(meter)?;
            if let Some(output) = self.output.take() {
                meter.release(output)?;
            }
            self.settle(meter, VmState::Error)?;
            return Err(error);
        }
        result
    }

    pub(crate) fn step_output(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let result = (|| {
            let output = self
                .output
                .ok_or_else(|| Error::internal("VM output string is missing"))?;
            let reader = self
                .reader
                .as_mut()
                .ok_or_else(|| Error::internal("VM stdout reader is missing"))?;
            if reader.reverse_step() {
                meter.work(1)?;
                return Ok(Progress::Continue);
            }
            if reader.skip_step() {
                meter.work(1)?;
                return Ok(Progress::Continue);
            }
            if let Some(byte) = reader.read_byte() {
                meter.work(1)?;
                let codepoints = if byte & 0xc0 == 0x80 {
                    None
                } else {
                    Some(
                        meter
                            .string(output)?
                            .len()
                            .checked_add(1)
                            .ok_or_else(|| Error::internal("VM output length overflow"))?,
                    )
                };
                if let Some(codepoints) = codepoints {
                    meter.check_text_codepoints(codepoints)?;
                }
                let string = meter.string_mut(output)?;
                if let Some(codepoints) = codepoints {
                    string.codepoints = codepoints;
                }
                string.bytes.push(byte);
                return Ok(Progress::Continue);
            }
            self.settle(meter, self.settle_state)?;
            if self.dispose_on_settle {
                meter.dispose_vm(self.target)?;
            }
            let output = self
                .output
                .take()
                .ok_or_else(|| Error::internal("VM output string is missing"))?;
            Ok(Progress::Done(Value::String(output)))
        })();
        if let Err(error) = result {
            if let Some(output) = self.output.take() {
                meter.release(output)?;
            }
            self.settle(meter, self.settle_state)?;
            return Err(error);
        }
        result
    }

    pub(crate) fn begin_stop(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.dispose_on_settle = true;
        if self.drive == VmDrive::Run {
            self.settle_state = VmState::Terminated;
            self.begin_output(meter)
        } else {
            self.begin_debug_snapshot(meter)?;
            self.settle_state = VmState::Terminated;
            Ok(())
        }
    }

    pub(crate) fn has_completion(&self) -> bool {
        self.completion.is_some()
    }

    pub(crate) fn set_completion(&mut self, result: Result<Value, Error>) {
        self.completion = Some(result);
    }

    pub(crate) fn step(
        &mut self,
        caller: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if let Some(completion) = self.completion.take() {
            return completion.map(Progress::Done);
        }
        if self.snapshot.is_some() {
            return self.step_snapshot(meter);
        }
        if self.reader.is_some() {
            return self.step_output(meter);
        }
        meter.swap_route(&mut self.route);
        let retired_before = self
            .execution
            .as_ref()
            .map_or(0, |execution| execution.instructions_retired());
        let progress = {
            let id = self
                .program
                .ok_or_else(|| Error::internal("VM run program is missing"))?;
            let execution = self
                .execution
                .as_mut()
                .ok_or_else(|| Error::internal("VM execution is missing"))?;
            if let Some(program) = caller.get(id) {
                match self.drive {
                    VmDrive::Run => execution.step_with_context(program, Some(caller), meter),
                    VmDrive::Step => {
                        execution.step_statement_debug_with_context(program, Some(caller), meter)
                    }
                    VmDrive::StepInstruction => {
                        execution.step_instruction_debug_with_context(program, Some(caller), meter)
                    }
                }
            } else {
                let program = meter.take_program(id)?;
                let progress = match self.drive {
                    VmDrive::Run => execution.step_with_context(&program, Some(caller), meter),
                    VmDrive::Step => {
                        execution.step_statement_debug_with_context(&program, Some(caller), meter)
                    }
                    VmDrive::StepInstruction => {
                        execution.step_instruction_debug_with_context(&program, Some(caller), meter)
                    }
                };
                meter.restore_program(program);
                progress
            }
        };
        let instruction_finished = self.execution.as_ref().is_some_and(|execution| {
            (execution.is_done() || execution.instructions_retired() > retired_before)
                && !execution.has_pending()
                && execution.frame_depth() <= self.driver_frame_depth
        });
        meter.swap_route(&mut self.route);
        if !self.dispose_on_settle
            && instruction_finished
            && meter.vm_stop_requested(self.target)?
        {
            self.begin_stop(meter)?;
            return Ok(Progress::Continue);
        }
        if self.host_call.is_none()
            && let Some(call) = self
                .execution
                .as_ref()
                .and_then(|execution| execution.host_call())
        {
            self.host_call = Some(call);
        }
        match progress {
            Ok(Progress::Continue) => {
                if self
                    .execution
                    .as_ref()
                    .is_some_and(|execution| execution.paused())
                {
                    self.settle_state = VmState::Paused;
                    self.begin_output(meter)?;
                } else if self
                    .execution
                    .as_ref()
                    .is_some_and(|execution| execution.waiting_input())
                {
                    self.settle_state = VmState::WaitingInput;
                    self.begin_output(meter)?;
                }
                Ok(Progress::Continue)
            }
            Ok(Progress::Done(())) => {
                if self.drive == VmDrive::Run {
                    self.begin_output(meter)?;
                } else {
                    self.begin_debug_snapshot(meter)?;
                }
                Ok(Progress::Continue)
            }
            Err(mut error) => {
                let state = if error.kind == ErrorKind::ResourceExhausted {
                    VmState::ResourceExhausted
                } else {
                    VmState::Error
                };
                if let Err(cleanup) =
                    self.settle_with(meter, state, StateReason::Error, Some(error.kind))
                {
                    error = error.after_cleanup(cleanup);
                }
                error.reset_trace_for_caller();
                if matches!(
                    error.kind,
                    ErrorKind::ContractError | ErrorKind::AttributeError
                ) {
                    error.diagnostic = None;
                }
                Err(error)
            }
        }
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(completion) = self.completion.take() {
            let created = self.release_created(meter);
            let value = match completion {
                Ok(value) => match value.as_handle() {
                    Some(handle) if meter.is_live(handle) => meter.release(handle),
                    _ => Ok(()),
                },
                Err(_) => Ok(()),
            };
            return created.and(value);
        }
        let state = if self.reader.is_some() {
            self.settle_state
        } else {
            VmState::Ready
        };
        self.release_created(meter)?;
        if let Some(output) = self.output.take() {
            meter.release(output)?;
        }
        self.settle(meter, state)
    }
}

impl VmRunJob {
    pub(crate) fn trace_with(
        &self,
        programs: Option<&ProgramStore>,
        visitor: &mut dyn FnMut(Handle),
    ) {
        self.target.trace_handles(visitor);
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
        if let Some(Ok(value)) = &self.completion {
            value.trace_handles(visitor);
        }
        if let (Some(programs), Some(id)) = (programs, self.program)
            && let Ok(program) = programs.get(id)
        {
            if programs.contains(id) {
                let _ = programs.trace(id, visitor);
            } else {
                program.trace_handles(visitor);
            }
            if let Some(execution) = &self.execution {
                execution.trace_for_program(program, programs, visitor);
                self.output.trace_handles(visitor);
                return;
            }
        }
        self.execution.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

impl Trace for VmRunJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.trace_with(None, visitor);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::Kernel;
    use crate::value::SequenceKind;

    #[test]
    fn completed_job_releases_every_completion_value_kind() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route.clone());
        let list = meter.allocate_sequence(SequenceKind::List, 0).unwrap();
        let unused = Handle::new(usize::MAX, u32::MAX);
        let job = VmRunJob {
            target: unused,
            route,
            program: None,
            execution: None,
            workspace: unused,
            reader: None,
            output: None,
            output_offset: 0,
            settle_state: VmState::Ready,
            initial_state: VmState::Ready,
            host_call: None,
            drive: VmDrive::Run,
            snapshot: None,
            dispose_on_settle: false,
            driver_frame_depth: 0,
            created: Vec::new(),
            completion: Some(Ok(Value::List(list))),
        };
        job.abort(&mut meter).unwrap();
        assert!(!meter.is_live(list));
        drop(meter);
        assert_eq!(kernel.account(root).unwrap().heap_objects(), 0);
    }
}
