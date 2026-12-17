use crate::accounting::{
    AccountRoute, AllocationReceipt, Meter, ResourceLimits, ScratchMeter, VmGrants, VmLimitRequest,
};
use crate::compiler::{CompileLimits, CompiledProgram};
use crate::conversion::{ConversionJob, ConversionKind};
use crate::debug::DebugPosition;
use crate::deep::SequenceSearchJob;
use crate::dict::{DictAccessJob, DictConstructorJob, DictViewJob};
use crate::error::{Error, ErrorKind};
use crate::format::FormatJob;
use crate::function::HostCallView;
use crate::heap::{Handle, StringValue, VmState};
use crate::home::OutputWriter;
use crate::input::{FeedBatchJob, FeedInputJob, InputJob, VirtualInput};
use crate::isa::{NATIVE_MISSING_ARGUMENT, NativeFunction, NativeMethod};
use crate::job::Progress;
use crate::metered::{CreatedObjects, MeteredVec};
use crate::module::{ModuleEnvironment, ModuleMetadata};
use crate::observation::StateReason;
use crate::output::{PrintJob, StdoutReader, TextRenderSink};
use crate::program::{ProgramContext, ProgramId, ProgramStore};
use crate::range::RangeJob;
use crate::record::{UnwrapJob, WrapJob};
use crate::sequence::{ListAppendJob, ListPopJob};
use crate::snapshot::{
    ErrorSnapshot, SnapshotInput, SnapshotJob, SnapshotState, debug_position_value,
};
use crate::text_method::StringMethodJob;
use crate::trace::Trace;
use crate::unicode_identifiers::is_identifier_text;
use crate::value::{ReturnPayload, SequenceKind, Value};
use crate::vfs::directory::{ListDirJob, MakeDirJob};
use crate::vfs::mutation::{WorkspaceMutationJob, WorkspaceMutationKind};
use crate::vfs::transfer::{FileTransferJob, FileTransferKind};
use crate::vfs::tree::{TreeOperationJob, TreeOperationKind};
use crate::vfs::{PathNormalizeJob, WorkspaceQueryJob, WorkspaceQueryKind};
use crate::vm::RegisterVm;

#[derive(Debug)]
struct VmStdoutJob {
    target: Handle,
    reader: Option<StdoutReader>,
    output: Option<Handle>,
}

impl VmStdoutJob {
    fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let stdout = meter.take_vm_stdout(target)?;
        let reader = StdoutReader::new(stdout, 0);
        let output = match meter.allocate_string(reader.len()) {
            Ok(output) => output,
            Err(error) => {
                meter.restore_vm_stdout(target, reader.restore())?;
                return Err(error);
            }
        };
        Ok(Self {
            target,
            reader: Some(reader),
            output: Some(output),
        })
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let result = (|| {
            let output = self
                .output
                .ok_or_else(|| Error::internal("VM stdout output is missing"))?;
            let reader = self
                .reader
                .as_mut()
                .ok_or_else(|| Error::internal("VM stdout reader is missing"))?;
            if reader.reverse_step() {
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
                            .ok_or_else(|| Error::internal("VM stdout length overflow"))?,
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
            let reader = self.reader.take().unwrap();
            meter.restore_vm_stdout(self.target, reader.restore())?;
            let output = self.output.take().unwrap();
            Ok(Progress::Done(Value::String(output)))
        })();
        if let Err(error) = result {
            if let Some(output) = self.output.take() {
                meter.release(output)?;
            }
            if let Some(reader) = self.reader.take() {
                meter.restore_vm_stdout(self.target, reader.restore())?;
            }
            return Err(error);
        }
        result
    }

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(output) = self.output.take() {
            meter.release(output)?;
        }
        if let Some(reader) = self.reader.take() {
            meter.restore_vm_stdout(self.target, reader.restore())?;
        }
        Ok(())
    }
}

impl Trace for VmStdoutJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

pub(crate) fn vm_snapshot_input(
    target: Handle,
    meter: &mut Meter<'_>,
) -> Result<crate::snapshot::SnapshotInput, Error> {
    let state = meter.vm(target)?.state();
    if matches!(
        state,
        VmState::Running | VmState::Disposed | VmState::Allocated
    ) {
        return Err(Error::new(
            ErrorKind::RuntimeError,
            "VM snapshot is unavailable in the current state",
        ));
    }
    if matches!(
        state,
        VmState::Paused | VmState::Error | VmState::ResourceExhausted | VmState::Terminated
    ) {
        let snapshot_state = match state {
            VmState::Allocated | VmState::Running | VmState::Ready => SnapshotState::Ready,
            VmState::WaitingInput => SnapshotState::WaitingInput,
            VmState::Paused => SnapshotState::Paused,
            VmState::Done => SnapshotState::Done,
            VmState::Error => SnapshotState::Error,
            VmState::ResourceExhausted => SnapshotState::ResourceExhausted,
            VmState::Terminated | VmState::Disposed => SnapshotState::Terminated,
        };
        if meter.vm(target)?.has_execution() {
            let mut input = meter.snapshot_vm(target)?;
            input.state = snapshot_state;
            return Ok(input);
        }
        let (terminal_error, account) = {
            let vm = meter.vm(target)?;
            let account = vm
                .child_account()
                .ok_or_else(|| Error::internal("VM child account is missing"))?;
            (vm.terminal_error.clone(), account)
        };
        let error = terminal_error.as_ref().map(|error| ErrorSnapshot {
            kind: error.kind,
            message: error.text().to_owned(),
            line: error.frames.last().and_then(|frame| frame.line),
            column: None,
            frames: error.frames.as_ref().clone(),
        });
        return Ok(SnapshotInput {
            state: snapshot_state,
            last_line: None,
            next_line: None,
            locals: Vec::new(),
            stdout: String::new(),
            error,
            breakpoint: None,
            work: meter.account_work(account)?,
        });
    }
    let state = meter.vm(target)?.state();
    let run = VmRunJob::with_resume(target, false, meter)?;
    let program = run
        .program
        .ok_or_else(|| Error::internal("VM snapshot program is missing"))?;
    let execution = run
        .execution
        .ok_or_else(|| Error::internal("VM execution is missing"))?;
    let id = program;
    let program = meter.take_program(id)?;
    let result = execution.snapshot(&program, meter);
    meter.restore_program(program);
    let settle = meter.finish_vm_run(target, id, Some(execution), run.workspace, state);
    let input = result?;
    settle?;
    Ok(input)
}

#[derive(Debug)]
struct VmSnapshotJob {
    target: Handle,
    job: Option<SnapshotJob>,
    output: Option<Value>,
    created: Vec<Handle>,
}

impl VmSnapshotJob {
    fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Ok(Self {
            target,
            job: Some(SnapshotJob::new(vm_snapshot_input(target, meter)?)),
            output: None,
            created: Vec::new(),
        })
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if let Some(output) = self.output {
            return Ok(Progress::Done(output));
        }
        let job = self
            .job
            .as_mut()
            .ok_or_else(|| Error::internal("VM snapshot job is missing"))?;
        if let Progress::Done(snapshot) = job.step(meter)? {
            let (output, created) = snapshot.into_value(meter)?;
            self.output = Some(output);
            self.created = created;
            self.job = None;
        }
        Ok(Progress::Continue)
    }

    fn created_len(&self) -> usize {
        self.created.len()
    }

    fn take_created(&mut self) -> Option<CreatedObjects> {
        if self.created.is_empty() {
            return None;
        }
        Some(CreatedObjects {
            handles: std::mem::take(&mut self.created),
            receipt: None,
        })
    }

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for handle in self.created.drain(..) {
            if meter.is_live(handle) {
                meter.release(handle)?;
            }
        }
        Ok(())
    }
}

impl Trace for VmSnapshotJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.job.trace_handles(visitor);
        self.output.trace_handles(visitor);
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BreakpointEditKind {
    Add,
    Remove,
}

#[derive(Debug)]
struct BreakpointEditJob {
    target: Handle,
    line: u32,
    path: Option<Handle>,
    normalize: Option<PathNormalizeJob>,
    kind: BreakpointEditKind,
    output: Option<Value>,
}

impl BreakpointEditJob {
    fn new(
        target: Handle,
        line: Value,
        path: Option<Value>,
        kind: BreakpointEditKind,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let Value::BigInt(handle) = line else {
            return Err(Error::type_error("breakpoint line must be a positive int"));
        };
        let bigint = meter.bigint(handle)?;
        if bigint.negative || bigint.is_zero() || bigint.bit_length() > 32 {
            return Err(Error::type_error("breakpoint line must be a positive int"));
        }
        let line = bigint.limbs[0];
        let path = match path {
            None | Some(Value::None) => None,
            Some(Value::String(handle)) => Some(handle),
            Some(_) => return Err(Error::type_error("breakpoint path must be str or None")),
        };
        let normalize = match path {
            Some(handle) => Some(PathNormalizeJob::new(handle, meter)?),
            None => None,
        };
        Ok(Self {
            target,
            line,
            path,
            normalize,
            kind,
            output: None,
        })
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if let Some(normalizer) = &mut self.normalize {
            if let Progress::Done(normalized) = normalizer.step(meter)? {
                let path = self
                    .path
                    .take()
                    .ok_or_else(|| Error::internal("breakpoint path is missing"))?;
                meter.release(path)?;
                let position = DebugPosition::new(self.line, Some(normalized.into_string(meter)));
                match self.kind {
                    BreakpointEditKind::Add => meter.add_breakpoint(self.target, position)?,
                    BreakpointEditKind::Remove => {
                        meter.remove_breakpoint(self.target, &position)?
                    }
                }
                self.normalize = None;
                self.output = Some(Value::None);
            }
            return Ok(Progress::Continue);
        }
        if self.output.is_none() {
            let position = DebugPosition::new(self.line, None);
            match self.kind {
                BreakpointEditKind::Add => meter.add_breakpoint(self.target, position)?,
                BreakpointEditKind::Remove => meter.remove_breakpoint(self.target, &position)?,
            }
            self.output = Some(Value::None);
        }
        Ok(Progress::Done(Value::None))
    }

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(normalizer) = self.normalize.take() {
            normalizer.abort(meter);
        }
        if let Some(path) = self.path.take() {
            meter.release(path)?;
        }
        Ok(())
    }
}

impl Trace for BreakpointEditJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.path.trace_handles(visitor);
        self.normalize.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

#[derive(Debug)]
struct BreakpointListJob {
    target: Handle,
    positions: Vec<DebugPosition>,
    index: usize,
    output: Handle,
    created: Vec<Handle>,
}

impl BreakpointListJob {
    fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let positions = meter.breakpoints(target)?;
        let output = meter.allocate_sequence(SequenceKind::List, positions.len())?;
        Ok(Self {
            target,
            positions,
            index: 0,
            output,
            created: vec![output],
        })
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.index < self.positions.len() {
            let position = self.positions[self.index].clone();
            self.index += 1;
            let (value, created) = debug_position_value(position, meter)?;
            self.created.extend(created);
            meter.sequence_mut(self.output)?.elements.push(value);
            return Ok(Progress::Continue);
        }
        Ok(Progress::Done(Value::List(self.output)))
    }

    fn created_len(&self) -> usize {
        self.created.len()
    }

    fn take_created(&mut self) -> Option<CreatedObjects> {
        Some(CreatedObjects {
            handles: std::mem::take(&mut self.created),
            receipt: None,
        })
    }

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for handle in self.created.drain(..) {
            if meter.is_live(handle) {
                meter.release(handle)?;
            }
        }
        Ok(())
    }
}

impl Trace for BreakpointListJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.output.trace_handles(visitor);
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
    }
}

#[derive(Debug)]
enum VmDriveJob {
    Run(Box<VmRunJob>),
    Stdout(VmStdoutJob),
}

impl VmDriveJob {
    fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        if meter.vm(target)?.state() == VmState::Terminated {
            Ok(Self::Stdout(VmStdoutJob::new(target, meter)?))
        } else {
            Ok(Self::Run(Box::new(VmRunJob::new(target, meter)?)))
        }
    }

    fn step(
        &mut self,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match self {
            Self::Run(job) => job.step(context, meter),
            Self::Stdout(job) => job.step(meter),
        }
    }

    fn host_call(&self) -> Option<HostCallView> {
        match self {
            Self::Run(job) => job.host_call(),
            Self::Stdout(_) => None,
        }
    }

    fn complete_host_call(&mut self, call_id: u64, response: &[u8]) -> Result<(), Error> {
        match self {
            Self::Run(job) => job.complete_host_call(call_id, response),
            Self::Stdout(_) => Err(Error::new(
                crate::error::ErrorKind::RuntimeError,
                "no host call is pending",
            )),
        }
    }

    fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self {
            Self::Run(job) => job.abort(meter),
            Self::Stdout(job) => job.abort(meter),
        }
    }

    fn trace_with(&self, programs: Option<&ProgramStore>, visitor: &mut dyn FnMut(Handle)) {
        match self {
            Self::Run(job) => job.trace_with(programs, visitor),
            Self::Stdout(job) => job.trace_handles(visitor),
        }
    }
}

#[derive(Debug)]
struct VmRunInputsJob {
    target: Handle,
    source: Handle,
    validation_index: usize,
    batch: Option<FeedBatchJob>,
    drive: Option<VmDriveJob>,
}

impl VmRunInputsJob {
    fn new(target: Handle, source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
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

    fn validate_step(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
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

    fn step(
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
        let batch = self.batch.as_mut().unwrap();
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

    fn host_call(&self) -> Option<HostCallView> {
        self.drive.as_ref().and_then(VmDriveJob::host_call)
    }

    fn complete_host_call(&mut self, call_id: u64, response: &[u8]) -> Result<(), Error> {
        match &mut self.drive {
            Some(drive) => drive.complete_host_call(call_id, response),
            None => Err(Error::new(
                crate::error::ErrorKind::RuntimeError,
                "no host call is pending",
            )),
        }
    }

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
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
    fn trace_with(&self, programs: Option<&ProgramStore>, visitor: &mut dyn FnMut(Handle)) {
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
enum VmDrive {
    Run,
    Step,
    StepInstruction,
}

#[derive(Debug)]
struct VmRunJob {
    target: Handle,
    route: AccountRoute,
    program: Option<ProgramId>,
    execution: Option<Box<RegisterVm>>,
    workspace: Handle,
    reader: Option<StdoutReader>,
    output: Option<Handle>,
    output_offset: usize,
    settle_state: VmState,
    initial_state: VmState,
    host_call: Option<HostCallView>,
    drive: VmDrive,
    snapshot: Option<SnapshotJob>,
    created: Vec<Handle>,
}

impl VmRunJob {
    fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::with_resume(target, true, meter)
    }

    fn with_resume(target: Handle, resume: bool, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let parts = meter.begin_vm_run(target)?;
        let program = parts.program;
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
            execution.set_debug_target(target);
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
            created: Vec::new(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn from_exec(
        target: Handle,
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
        execution.set_debug_target(target);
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
            created: Vec::new(),
        }
    }

    fn new_debug(target: Handle, drive: VmDrive, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let mut job = Self::new(target, meter)?;
        job.drive = drive;
        job.settle_state = VmState::Ready;
        if let Some(execution) = job.execution.as_deref_mut()
            && execution.paused()
        {
            execution.resume_from_pause();
        }
        Ok(job)
    }

    fn host_call(&self) -> Option<HostCallView> {
        self.host_call.clone()
    }

    fn complete_host_call(&mut self, call_id: u64, response: &[u8]) -> Result<(), Error> {
        let execution = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("VM execution is missing"))?;
        execution.complete_host_call(call_id, response)?;
        self.host_call = None;
        Ok(())
    }

    fn created_len(&self) -> usize {
        self.created.len()
    }

    fn take_created(&mut self) -> Option<CreatedObjects> {
        if self.created.is_empty() {
            return None;
        }
        Some(CreatedObjects {
            handles: std::mem::take(&mut self.created),
            receipt: None,
        })
    }

    fn release_created(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for handle in self.created.drain(..) {
            if meter.is_live(handle) {
                meter.release(handle)?;
            }
        }
        Ok(())
    }

    fn settle(&mut self, meter: &mut Meter<'_>, state: VmState) -> Result<(), Error> {
        let reason = match state {
            VmState::Paused => StateReason::Breakpoint,
            VmState::WaitingInput => StateReason::Input,
            VmState::Error | VmState::ResourceExhausted => StateReason::Error,
            _ => StateReason::Return,
        };
        self.settle_with(meter, state, reason, None)
    }

    fn settle_with(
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

    fn begin_output(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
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

    fn begin_debug_snapshot(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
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

    fn step_snapshot(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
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

    fn step_output(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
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

    fn step(
        &mut self,
        caller: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.snapshot.is_some() {
            return self.step_snapshot(meter);
        }
        if self.reader.is_some() {
            return self.step_output(meter);
        }
        meter.swap_route(&mut self.route);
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
        meter.swap_route(&mut self.route);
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
                self.settle_with(meter, state, StateReason::Error, Some(error.kind))?;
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

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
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

#[derive(Debug)]
struct VmExecJob {
    target: Handle,
    source: Handle,
    source_copy: Option<StringValue>,
    source_receipt: Option<AllocationReceipt>,
    source_position: usize,
    program: Option<ProgramId>,
    execution: Option<Box<RegisterVm>>,
    output_offset: usize,
    run: Option<VmRunJob>,
}

impl VmExecJob {
    fn new(target: Handle, source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let vm = meter.vm(target)?;
        let valid = matches!(
            vm.state(),
            VmState::Ready
                | VmState::WaitingInput
                | VmState::Paused
                | VmState::Done
                | VmState::Error
                | VmState::ResourceExhausted
        );
        if !valid {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM cannot accept exec in its current state",
            ));
        }
        if vm.workspace().is_none() {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "cannot exec into a VM without an attached VFS",
            ));
        }
        let output_offset = vm
            .execution
            .as_deref()
            .map_or(0, |execution| execution.stdout().len());
        Ok(Self {
            target,
            source,
            source_copy: None,
            source_receipt: None,
            source_position: 0,
            program: None,
            execution: None,
            output_offset,
            run: None,
        })
    }

    fn prepare_execution(
        &mut self,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let mut route = meter.vm_target_route(self.target)?;
        meter.swap_route(&mut route);
        let prepared = (|| {
            let mut environment = {
                let route = meter.route.clone();
                let heap = &*meter.heap;
                let programs = &*meter.programs;
                let ledger = &mut *meter.ledger;
                let vm = heap.vm(self.target)?;
                let old_program = vm
                    .program
                    .ok_or_else(|| Error::internal("VM program is missing"))?;
                let program = self
                    .program
                    .ok_or_else(|| Error::internal("exec program is missing"))?;
                let old_program = match context.get(old_program) {
                    Some(program) => program,
                    None => programs.get(old_program)?,
                };
                let program = programs.get(program)?;
                let mut scratch = ScratchMeter::new(ledger, route);
                match vm.execution.as_deref() {
                    Some(execution) => {
                        execution.prepare_exec_module(old_program, program, &mut scratch)?
                    }
                    None => ModuleEnvironment::prepare_exec(None, program, &mut scratch)?,
                }
            };
            let id = self
                .program
                .ok_or_else(|| Error::internal("exec program is missing"))?;
            let program = meter.take_program(id)?;
            let created = RegisterVm::prepare_exec(&program, meter);
            meter.restore_program(program);
            let mut execution = match created {
                Ok(execution) => execution,
                Err(error) => {
                    environment.release_unused(meter);
                    return Err(error);
                }
            };
            execution.install_exec_module(environment);
            Ok(Box::new(execution))
        })();
        meter.swap_route(&mut route);
        self.execution = Some(prepared?);
        Ok(())
    }

    fn commit(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let mut route = meter.vm_target_route(self.target)?;
        meter.swap_route(&mut route);
        let id = self
            .program
            .ok_or_else(|| Error::internal("exec program is missing"))?;
        let mut program = meter.take_program(id)?;
        let reserved = program.reserve_history(meter);
        meter.restore_program(program);
        meter.swap_route(&mut route);
        reserved?;
        let parts = meter.begin_vm_exec(self.target)?;
        let mut old_execution = parts.execution;
        let mut execution = self
            .execution
            .take()
            .ok_or_else(|| Error::internal("prepared exec execution is missing"))?;
        execution.inherit_exec(
            old_execution.as_deref_mut(),
            parts.input,
            parts.workspace,
            meter,
        )?;
        if parts.addons.has_receipt() || !parts.addons.is_empty() {
            execution.install_addons(parts.addons, meter)?;
        }
        if let Some(writer) = parts.output_writer {
            execution.install_output_writer(Some(writer));
            meter.set_vm_output_writer(self.target, None)?;
        }
        if let Some(old_execution) = old_execution {
            old_execution.dispose(meter)?;
        }
        let id = self
            .program
            .take()
            .ok_or_else(|| Error::internal("exec program is missing"))?;
        let mut program = meter.take_program(id)?;
        program.push_history_reserved(parts.program);
        meter.restore_program(program);
        self.run = Some(VmRunJob::from_exec(
            self.target,
            parts.route,
            id,
            execution,
            parts.workspace,
            self.output_offset,
            parts.buffer_output,
            parts.initial_state,
        ));
        Ok(())
    }

    fn copy_source_step(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.source_copy.is_none() {
            let length = meter.string(self.source)?.bytes.len();
            let mut receipt = meter.allocate_scratch(length as u64)?;
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(length).is_err() {
                meter.release_scratch(receipt);
                return Err(Error::resource(
                    crate::error::ResourceKind::LiveHeapBytes,
                    meter.current_account(),
                    "VM exec source allocation failed",
                ));
            }
            let actual = bytes.capacity() as u64;
            if actual > length as u64
                && let Err(error) = meter.grow_scratch(&mut receipt, actual - length as u64)
            {
                meter.release_scratch(receipt);
                return Err(error);
            }
            self.source_copy = Some(StringValue {
                bytes,
                codepoints: 0,
            });
            self.source_receipt = Some(receipt);
            return Ok(());
        }
        let prepared = {
            let source = meter.string(self.source)?;
            source
                .next_codepoint(self.source_position)
                .map(|(_, width)| {
                    let mut chunk = [0_u8; 4];
                    chunk[..width].copy_from_slice(
                        &source.bytes[self.source_position..self.source_position + width],
                    );
                    (chunk, width)
                })
        };
        if let Some((chunk, width)) = prepared {
            meter.work(1)?;
            let output = self.source_copy.as_mut().unwrap();
            output.bytes.extend_from_slice(&chunk[..width]);
            output.codepoints += 1;
            self.source_position += width;
        }
        Ok(())
    }

    fn step(
        &mut self,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if let Some(run) = &mut self.run {
            let result = run.step(context, meter);
            if result.is_err() {
                self.run = None;
            }
            return result;
        }
        if self.program.is_none() {
            if self.source_copy.is_none()
                || self.source_position < meter.string(self.source)?.bytes.len()
            {
                self.copy_source_step(meter)?;
                return Ok(Progress::Continue);
            }
            let source = self.source_copy.take().unwrap();
            let receipt = self.source_receipt.take().unwrap();
            let text = std::str::from_utf8(&source.bytes)
                .map_err(|_| Error::internal("VM exec source is not valid UTF-8"))?;
            let compiled = meter.compile_exec(self.target, text, CompileLimits::default());
            meter.release_scratch(receipt);
            self.program = Some(meter.insert_program(compiled?));
            return Ok(Progress::Continue);
        }
        if self.execution.is_none() {
            self.prepare_execution(context, meter)?;
            return Ok(Progress::Continue);
        }
        self.commit(meter)?;
        Ok(Progress::Continue)
    }

    fn host_call(&self) -> Option<HostCallView> {
        self.run.as_ref().and_then(VmRunJob::host_call)
    }

    fn complete_host_call(&mut self, call_id: u64, response: &[u8]) -> Result<(), Error> {
        match &mut self.run {
            Some(run) => run.complete_host_call(call_id, response),
            None => Err(Error::new(
                crate::error::ErrorKind::RuntimeError,
                "no host call is pending",
            )),
        }
    }

    fn abort(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(run) = self.run.take() {
            return run.abort(meter);
        }
        let execution = match self.execution.take() {
            Some(execution) => execution.dispose(meter),
            None => Ok(()),
        };
        let program = match self.program.take() {
            Some(program) => meter.dispose_program(program),
            None => Ok(()),
        };
        if let Some(receipt) = self.source_receipt.take() {
            meter.release_scratch(receipt);
        }
        execution.and(program)
    }
}

pub(crate) fn exec_host_vm(
    target: Handle,
    source: Handle,
    program: &CompiledProgram,
    meter: &mut Meter<'_>,
) -> Result<(ProgramId, Box<RegisterVm>), Error> {
    let context = ProgramContext::new(program, None);
    let mut job = VmExecJob::new(target, source, meter)?;
    let result = (|| {
        loop {
            let progress = job.step(&context, meter);
            if job.host_call().is_some() {
                let run = job
                    .run
                    .as_mut()
                    .ok_or_else(|| Error::internal("exec run is missing"))?;
                let program = run
                    .program
                    .take()
                    .ok_or_else(|| Error::internal("exec program is missing"))?;
                let execution = run
                    .execution
                    .take()
                    .ok_or_else(|| Error::internal("exec execution is missing"))?;
                return Ok((program, execution));
            }
            match progress {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(_)) => {
                    let (vm, _) = meter.heap.vm_with_receipt_mut(target)?;
                    let program = vm
                        .program
                        .ok_or_else(|| Error::internal("exec program is missing"))?;
                    let execution = vm
                        .execution
                        .take()
                        .ok_or_else(|| Error::internal("exec execution is missing"))?;
                    return Ok((program, execution));
                }
                Err(error) => {
                    return Err(error);
                }
            }
        }
    })();
    if result.is_err() {
        job.abort(meter)?;
    }
    result
}

impl VmExecJob {
    fn trace_with(&self, programs: Option<&ProgramStore>, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.source.trace_handles(visitor);
        if let Some(run) = &self.run {
            run.trace_with(programs, visitor);
            return;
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
                return;
            }
        }
        self.execution.trace_handles(visitor);
    }
}

impl Trace for VmExecJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.trace_with(None, visitor);
    }
}

#[derive(Debug)]
struct ValueRenderJob {
    job: PrintJob,
    sink: TextRenderSink,
    finished: bool,
}

impl ValueRenderJob {
    fn new(value: Value, repr: bool, ascii: bool, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let sink = TextRenderSink::new(meter)?;
        match PrintJob::render_mode(value, meter, repr, ascii) {
            Ok(job) => Ok(Self {
                job,
                sink,
                finished: false,
            }),
            Err(error) => {
                sink.abort(meter)?;
                Err(error)
            }
        }
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("value render job has already finished"));
        }
        if let Progress::Done(()) = self.job.step(&mut self.sink, meter)? {
            self.finished = true;
            return Ok(Progress::Done(Value::String(self.sink.take_output()?)));
        }
        Ok(Progress::Continue)
    }

    fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let result = self.job.abort(meter);
        let released = self.sink.abort(meter);
        result.and(released)
    }
}

impl Trace for ValueRenderJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.job.trace_handles(visitor);
        self.sink.trace_handles(visitor);
    }
}

#[derive(Debug)]
enum NativePhase {
    Input(InputJob),
    CreateVm {
        source: Handle,
        output: Handle,
        position: usize,
        detached_workspace: Option<Handle>,
        release_source: bool,
        metadata: ModuleMetadata,
        resource_limits: ResourceLimits,
        addons: MeteredVec<(Handle, Value)>,
        output_writer: Option<OutputWriter>,
    },
    NormalizeVmEntry {
        job: PathNormalizeJob,
        path: Handle,
        workspace: Handle,
        buffer_output: bool,
        resource_limits: ResourceLimits,
        addons: MeteredVec<(Handle, Value)>,
        output_writer: Option<OutputWriter>,
    },
    ReadVmEntry {
        job: WorkspaceQueryJob,
        workspace: Handle,
        buffer_output: bool,
        metadata: ModuleMetadata,
        resource_limits: ResourceLimits,
        addons: MeteredVec<(Handle, Value)>,
        output_writer: Option<OutputWriter>,
    },
    CompileVm {
        source: StringValue,
        output: Handle,
        detached_workspace: Option<Handle>,
        metadata: ModuleMetadata,
        resource_limits: ResourceLimits,
        addons: MeteredVec<(Handle, Value)>,
        output_writer: Option<OutputWriter>,
    },
    RunVm(VmRunJob),
    RunVmInputs(VmRunInputsJob),
    ReadVmStdout(VmStdoutJob),
    SnapshotVm(VmSnapshotJob),
    BreakpointEdit(BreakpointEditJob),
    BreakpointList(BreakpointListJob),
    ExecVm(VmExecJob),
    WorkspaceQuery(WorkspaceQueryJob),
    WorkspaceMutation(WorkspaceMutationJob),
    MakeDir(MakeDirJob),
    ListDir(ListDirJob),
    FileTransfer(FileTransferJob),
    TreeOperation(Box<TreeOperationJob>),
    FeedVmInput(FeedInputJob),
    Range(RangeJob),
    ListAppend(ListAppendJob),
    ListPop(ListPopJob),
    SequenceSearch(SequenceSearchJob),
    Dict(DictConstructorJob),
    DictView(DictViewJob),
    DictAccess(DictAccessJob),
    Text(Box<StringMethodJob>),
    Render(ValueRenderJob),
    Format(Box<FormatJob>),
    Conversion(Box<ConversionJob>),
    Wrap(WrapJob),
    Unwrap(UnwrapJob),
    TakeVm {
        target: Handle,
    },
    TerminateVm {
        target: Handle,
    },
    DisposeVm {
        target: Handle,
    },
    Ready(Value),
}

fn trace_addons(addons: &MeteredVec<(Handle, Value)>, visitor: &mut dyn FnMut(Handle)) {
    for (name, value) in addons.iter() {
        name.trace_handles(visitor);
        value.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub struct NativeCallJob {
    phase: NativePhase,
    finished: bool,
    waiting_input: bool,
    workspace_override: Option<Handle>,
}

impl NativeCallJob {
    fn bound_argument_parts(
        method: NativeMethod,
        positionals: Handle,
        keywords: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<(Vec<u32>, Vec<Option<Value>>), Error> {
        let signature = method.signature();
        let mut registers = Vec::new();
        registers
            .try_reserve_exact(signature.len())
            .map_err(|_| Error::internal("bound native argument allocation failed"))?;
        registers.resize(signature.len(), None);
        let positional_count = meter.sequence(positionals)?.elements.len();
        if positional_count > signature.len() {
            return Err(if method.is_positional_only() {
                Error::arity("too many value method arguments")
            } else {
                Error::type_error("too many native method arguments")
            });
        }
        for (index, slot) in registers.iter_mut().take(positional_count).enumerate() {
            meter.work(1)?;
            *slot = Some(meter.sequence(positionals)?.elements[index]);
        }
        if method.is_positional_only() && !meter.dict(keywords)?.entries.is_empty() {
            meter.work(1)?;
            return Err(Error::type_error(
                "value methods accept positional arguments only",
            ));
        }
        for index in 0..meter.dict(keywords)?.entries.len() {
            meter.work(1)?;
            let entry = meter.dict(keywords)?.entries[index].key;
            let key = entry
                .as_string()
                .ok_or_else(|| Error::type_error("native keyword names must be strings"))?;
            let mut matched = None;
            for (candidate, name) in signature.iter().enumerate() {
                meter.work(1)?;
                if meter.string(key)?.as_bytes() == name.as_bytes() {
                    matched = Some(candidate);
                    break;
                }
            }
            let candidate =
                matched.ok_or_else(|| Error::type_error("unexpected native method keyword"))?;
            if registers[candidate].is_some() {
                return Err(Error::type_error("native method argument was bound twice"));
            }
            registers[candidate] = Some(meter.dict(keywords)?.entries[index].value);
        }
        let arguments = registers
            .iter()
            .enumerate()
            .map(|(index, value)| {
                if value.is_some() {
                    index as u32
                } else {
                    NATIVE_MISSING_ARGUMENT
                }
            })
            .collect();
        Ok((arguments, registers))
    }

    pub(crate) fn method_bound(
        method: NativeMethod,
        target: Value,
        positionals: Handle,
        keywords: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let storage = method.signature().len() as u64
            * (size_of::<u32>() + size_of::<Option<Value>>()) as u64;
        let workspace = target.as_vm();
        let receipt = meter.allocate_scratch(storage)?;
        let result = (|| {
            let (arguments, registers) =
                Self::bound_argument_parts(method, positionals, keywords, meter)?;
            Self::method(method, target, &arguments, &registers, true, meter)
        })();
        meter.release_scratch(receipt);
        let mut job = result?;
        if let Some(workspace) = workspace {
            job.workspace_override = Some(workspace);
        }
        Ok(job)
    }

    pub(crate) fn step_bound(
        &mut self,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        let mut input = VirtualInput::default();
        match self.step_with_optional_workspace(
            program,
            context,
            &mut input,
            self.workspace_override,
            meter,
        )? {
            Progress::Continue => Ok(Progress::Continue),
            Progress::Done(ReturnPayload::Value(value)) => Ok(Progress::Done(value)),
            Progress::Done(ReturnPayload::Vacuum) => {
                Err(Error::internal("bound native call returned vacuum"))
            }
        }
    }

    fn argument(
        arguments: &[u32],
        registers: &[Option<Value>],
        index: usize,
    ) -> Result<Value, Error> {
        let register = *arguments
            .get(index)
            .ok_or_else(|| Error::type_error("required native argument is missing"))?;
        if register == NATIVE_MISSING_ARGUMENT {
            return Err(Error::type_error("required native argument is missing"));
        }
        registers
            .get(register as usize)
            .ok_or_else(|| Error::internal("native argument register is out of bounds"))?
            .ok_or_else(|| Error::name("undefined name at runtime"))
    }

    fn sequence_argument(
        arguments: &[u32],
        registers: &[Option<Value>],
        index: usize,
    ) -> Result<Value, Error> {
        Self::argument(arguments, registers, index)
            .map_err(|_| Error::arity("required sequence method argument is missing"))
    }

    fn dict_argument(
        arguments: &[u32],
        registers: &[Option<Value>],
        index: usize,
    ) -> Result<Value, Error> {
        Self::argument(arguments, registers, index)
            .map_err(|_| Error::arity("required dict method argument is missing"))
    }

    fn string_argument(
        arguments: &[u32],
        registers: &[Option<Value>],
        index: usize,
    ) -> Result<Value, Error> {
        Self::argument(arguments, registers, index)
            .map_err(|_| Error::arity("required string method argument is missing"))
    }

    fn optional_argument(
        arguments: &[u32],
        registers: &[Option<Value>],
        index: usize,
    ) -> Result<Option<Value>, Error> {
        match arguments.get(index) {
            None | Some(&NATIVE_MISSING_ARGUMENT) => Ok(None),
            Some(_) => Self::argument(arguments, registers, index).map(Some),
        }
    }

    fn vm_limits(
        arguments: &[u32],
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<ResourceLimits, Error> {
        let defaults = ResourceLimits::default();
        let mut limits = ResourceLimits {
            max_workspace_files: defaults.max_workspace_files,
            max_workspace_file_octets: defaults.max_workspace_file_octets,
            max_workspace_octets: defaults.max_workspace_octets,
            ..meter.current_limits()?
        };
        for option in ResourceLimits::VM_FIRST_LIMIT_OPTION..ResourceLimits::VM_LIMIT_OPTION_END {
            let Some(value) = Self::optional_argument(arguments, registers, option)? else {
                continue;
            };
            meter.work(1)?;
            let cumulative = matches!(option, 4 | 7 | 15);
            let message = if cumulative {
                "VM cumulative limit must be a non-negative int or -1"
            } else {
                "VM structural limit must be a non-negative int"
            };
            let handle = value
                .as_bigint()
                .ok_or_else(|| Error::type_error(message))?;
            let integer = meter.bigint(handle)?;
            let requested = if integer.is_negative() {
                if cumulative && integer.bit_length() == 1 {
                    VmLimitRequest::Unlimited
                } else {
                    return Err(Error::type_error(message));
                }
            } else {
                let value = if integer.bit_length() > 64 {
                    u64::MAX
                } else {
                    integer
                        .limbs
                        .iter()
                        .rev()
                        .fold(0_u64, |value, limb| (value << 32) | u64::from(*limb))
                };
                VmLimitRequest::Finite(value)
            };
            match (option, requested) {
                (16, VmLimitRequest::Finite(value)) => limits.max_workspace_files = value,
                (17, VmLimitRequest::Finite(value)) => limits.max_workspace_file_octets = value,
                (18, VmLimitRequest::Finite(value)) => limits.max_workspace_octets = value,
                _ => limits.tighten_vm_option(option, requested)?,
            }
        }
        Ok(limits)
    }

    fn release_addons(addons: &mut MeteredVec<(Handle, Value)>, meter: &mut Meter<'_>) {
        for (_, value) in addons.iter() {
            let _ = meter.release_value(*value);
        }
        addons.release(meter);
    }

    fn release_output_writer(writer: &mut Option<OutputWriter>, meter: &mut Meter<'_>) {
        if let Some(writer) = writer.take() {
            let function = meter.release(writer.function);
            let name = meter.release(writer.name);
            let _ = function.and(name);
        }
    }

    fn prepare_grant(
        function: Handle,
        home: Option<(
            &crate::home::HomeReference,
            &CompiledProgram,
            &[Option<Value>],
        )>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let source_home = meter.function(function)?.home_ref.clone();
        if source_home.state.borrow().module_shared {
            return Ok(());
        }
        let Some((calling_home, program, root_registers)) = home else {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "grant definition home is not available",
            ));
        };
        if source_home.handle != calling_home.handle || !source_home.state.borrow().alive {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "grant definition home is not available",
            ));
        }
        let environment = {
            let state = source_home.state.borrow();
            ModuleEnvironment::prepare_exec(
                Some((program, &state.module, root_registers)),
                program,
                meter,
            )?
        };
        let mut state = source_home.state.borrow_mut();
        let mut previous = std::mem::replace(&mut state.module, environment);
        previous.release_unused(meter);
        state.module_shared = true;
        Ok(())
    }

    fn output_writer(
        arguments: &[u32],
        registers: &[Option<Value>],
        home: Option<(
            &crate::home::HomeReference,
            &CompiledProgram,
            &[Option<Value>],
        )>,
        meter: &mut Meter<'_>,
    ) -> Result<Option<OutputWriter>, Error> {
        let Some(value) = Self::optional_argument(arguments, registers, 20)? else {
            return Ok(None);
        };
        meter.work(1)?;
        if matches!(value, Value::None) {
            return Ok(None);
        }
        let function = value
            .as_function()
            .ok_or_else(|| Error::type_error("VM output_writer must be a function"))?;
        Self::prepare_grant(function, home, meter)?;
        let name = meter.allocate_string(13)?;
        let result = (|| {
            for &byte in b"output_writer" {
                meter.write_render_byte(name, byte)?;
            }
            let function = meter.grant_function(function, Some(name))?;
            Ok(Some(OutputWriter {
                function,
                name,
                host_io: false,
            }))
        })();
        if result.is_err() {
            let _ = meter.release(name);
        }
        result
    }

    fn addons(
        arguments: &[u32],
        registers: &[Option<Value>],
        home: Option<(
            &crate::home::HomeReference,
            &CompiledProgram,
            &[Option<Value>],
        )>,
        meter: &mut Meter<'_>,
    ) -> Result<MeteredVec<(Handle, Value)>, Error> {
        let Some(value) = Self::optional_argument(arguments, registers, 19)? else {
            return Ok(MeteredVec::default());
        };
        let source = value
            .as_dict()
            .ok_or_else(|| Error::type_error("VM option addons must be a dict"))?;
        let mut exports = MeteredVec::with_capacity(meter.dict(source)?.entries.len(), meter)?;
        let result = (|| {
            for index in 0..meter.dict(source)?.entries.len() {
                meter.work(1)?;
                let entry = &meter.dict(source)?.entries[index];
                let name = entry.key;
                let target = entry.value;
                let name_handle = name
                    .as_string()
                    .ok_or_else(|| Error::type_error("VM addon names must be strings"))?;
                let bytes = &meter.string(name_handle)?.bytes;
                let valid = !bytes.starts_with(b"__") && is_identifier_text(bytes);
                if !valid {
                    return Err(Error::type_error("invalid VM addon name"));
                }
                let function = target
                    .as_function()
                    .ok_or_else(|| Error::type_error("VM addons must contain functions"))?;
                Self::prepare_grant(function, home, meter)?;
                let granted = meter.grant_function(function, Some(name_handle))?;
                exports.push((name_handle, Value::Function(granted)), meter)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            Self::release_addons(&mut exports, meter);
            return Err(error);
        }
        Ok(exports)
    }

    pub fn call(
        function: NativeFunction,
        diagnostic_label: Option<u32>,
        arguments: &[u32],
        registers: &[Option<Value>],
        arguments_valid: bool,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Self::call_with_home(
            function,
            diagnostic_label,
            arguments,
            registers,
            arguments_valid,
            None,
            meter,
        )
    }

    pub(crate) fn call_with_home(
        function: NativeFunction,
        diagnostic_label: Option<u32>,
        arguments: &[u32],
        registers: &[Option<Value>],
        arguments_valid: bool,
        home: Option<(
            &crate::home::HomeReference,
            &CompiledProgram,
            &[Option<Value>],
        )>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        if !arguments_valid {
            return Err(if function == NativeFunction::Range {
                Error::arity("range expects one to three arguments")
            } else {
                Error::type_error("invalid native call arguments")
            });
        }
        match function {
            NativeFunction::Input => {
                if !arguments.is_empty() {
                    return Err(Error::type_error("input takes no arguments"));
                }
                Ok(Self {
                    phase: NativePhase::Input(InputJob::new()),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Vm => {
                let source = Self::optional_argument(arguments, registers, 0)?;
                let entry_file = Self::optional_argument(arguments, registers, 1)?;
                let detached_workspace = Self::optional_argument(arguments, registers, 2)?;
                let buffer_option = Self::optional_argument(arguments, registers, 3)?;
                let buffer_output = buffer_option
                    .map(|value| match value {
                        Value::Bool(value) => Ok(value),
                        _ => Err(Error::type_error("VM option buffer_output must be a bool")),
                    })
                    .transpose()?
                    .unwrap_or(true);
                let resource_limits = Self::vm_limits(arguments, registers, meter)?;
                let mut addons = Self::addons(arguments, registers, home, meter)?;
                let mut output_writer = match Self::output_writer(arguments, registers, home, meter)
                {
                    Ok(writer) => writer,
                    Err(error) => {
                        Self::release_addons(&mut addons, meter);
                        return Err(error);
                    }
                };
                let prepared = (|| {
                    if source.is_some() == entry_file.is_some() {
                        return Err(Error::type_error(
                            "VM requires exactly one of source and entry_file",
                        ));
                    }
                    if entry_file.is_some() && detached_workspace.is_none() {
                        return Err(Error::type_error("VM entry_file requires fs"));
                    }
                    meter.work(
                        usize::from(source.is_some()) as u64
                            + usize::from(entry_file.is_some()) as u64
                            + usize::from(detached_workspace.is_some()) as u64
                            + usize::from(buffer_option.is_some()) as u64,
                    )?;
                    let detached_workspace = detached_workspace
                        .map(|value| {
                            value
                                .as_vfs()
                                .ok_or_else(|| Error::type_error("VM fs must be a VFS"))
                        })
                        .transpose()?;
                    if let Some(workspace) = detached_workspace {
                        meter.require_detached_workspace(workspace)?;
                    }
                    if let Some(source) = source {
                        let source = source
                            .as_string()
                            .ok_or_else(|| Error::type_error("VM source must be a string"))?;
                        let source_value = meter.string(source)?;
                        let capacity = source_value.bytes.len();
                        let codepoints = source_value.len();
                        let output = meter.allocate_vm(capacity)?;
                        meter.set_vm_buffer_output(output, buffer_output)?;
                        meter.vm_source_mut(output)?.codepoints = codepoints;
                        Ok(Self {
                            phase: NativePhase::CreateVm {
                                source,
                                output,
                                position: 0,
                                detached_workspace,
                                release_source: false,
                                metadata: ModuleMetadata::default(),
                                resource_limits,
                                addons: std::mem::take(&mut addons),
                                output_writer,
                            },
                            finished: false,
                            waiting_input: false,
                            workspace_override: None,
                        })
                    } else {
                        let path = entry_file
                            .expect("entry presence was checked")
                            .as_string()
                            .ok_or_else(|| Error::type_error("VM entry_file must be a string"))?;
                        Ok(Self {
                            phase: NativePhase::NormalizeVmEntry {
                                job: PathNormalizeJob::new(path, meter)?,
                                path,
                                workspace: detached_workspace.expect("entry workspace was checked"),
                                buffer_output,
                                resource_limits,
                                addons: std::mem::take(&mut addons),
                                output_writer,
                            },
                            finished: false,
                            waiting_input: false,
                            workspace_override: None,
                        })
                    }
                })();
                if prepared.is_err() {
                    Self::release_addons(&mut addons, meter);
                    Self::release_output_writer(&mut output_writer, meter);
                }
                prepared
            }
            NativeFunction::Vfs => {
                if !arguments.is_empty() {
                    return Err(Error::type_error("VFS takes no arguments"));
                }
                let output = meter.allocate_detached_workspace()?;
                Ok(Self {
                    phase: NativePhase::Ready(Value::Vfs(output)),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::DeleteDir => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("delete_dir requires one path argument"));
                }
                meter.work(1)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                Ok(Self {
                    phase: NativePhase::TreeOperation(Box::new(TreeOperationJob::new(
                        TreeOperationKind::Delete,
                        path,
                        None,
                        meter,
                    )?)),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::RenameDir | NativeFunction::CopyDir => {
                if arguments.len() != 2 {
                    return Err(Error::type_error(
                        "rename_dir/copy_dir requires source and destination arguments",
                    ));
                }
                meter.work(2)?;
                let old_path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let new_path = Self::argument(arguments, registers, 1)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let kind = if function == NativeFunction::RenameDir {
                    TreeOperationKind::Rename
                } else {
                    TreeOperationKind::Copy
                };
                Ok(Self {
                    phase: NativePhase::TreeOperation(Box::new(TreeOperationJob::new(
                        kind,
                        old_path,
                        Some(new_path),
                        meter,
                    )?)),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::MakeDir | NativeFunction::ListDir => {
                if arguments.len() != 1 {
                    return Err(Error::type_error(
                        "make_dir/list_dir requires one path argument",
                    ));
                }
                meter.work(1)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let phase = if function == NativeFunction::MakeDir {
                    NativePhase::MakeDir(MakeDirJob::new(path, meter)?)
                } else {
                    NativePhase::ListDir(ListDirJob::new(path, meter)?)
                };
                Ok(Self {
                    phase,
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::RenameFile | NativeFunction::CopyFile => {
                if arguments.len() != 2 {
                    return Err(Error::type_error(
                        "rename_file/copy_file requires source and destination arguments",
                    ));
                }
                meter.work(2)?;
                let old_path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let new_path = Self::argument(arguments, registers, 1)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let kind = if function == NativeFunction::RenameFile {
                    FileTransferKind::Rename
                } else {
                    FileTransferKind::Copy
                };
                Ok(Self {
                    phase: NativePhase::FileTransfer(FileTransferJob::new(
                        kind, old_path, new_path, meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::WriteFile => {
                if arguments.len() != 2 {
                    return Err(Error::type_error(
                        "write_file requires path and text arguments",
                    ));
                }
                meter.work(2)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let text = Self::argument(arguments, registers, 1)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("file content must be a string"))?;
                Ok(Self {
                    phase: NativePhase::WorkspaceMutation(WorkspaceMutationJob::new(
                        WorkspaceMutationKind::WriteFile,
                        path,
                        Some(text),
                        meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::DeleteFile => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("delete_file requires one path argument"));
                }
                meter.work(1)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                Ok(Self {
                    phase: NativePhase::WorkspaceMutation(WorkspaceMutationJob::new(
                        WorkspaceMutationKind::DeleteFile,
                        path,
                        None,
                        meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::ReadFile | NativeFunction::PathExists => {
                if arguments.len() != 1 {
                    return Err(Error::type_error(
                        "read_file/path_exists requires one path argument",
                    ));
                }
                meter.work(1)?;
                let source = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let kind = if function == NativeFunction::ReadFile {
                    WorkspaceQueryKind::ReadFile
                } else {
                    WorkspaceQueryKind::PathExists
                };
                Ok(Self {
                    phase: NativePhase::WorkspaceQuery(WorkspaceQueryJob::new(
                        kind, source, meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Str | NativeFunction::Repr | NativeFunction::Ascii => {
                if function == NativeFunction::Str && arguments.is_empty() {
                    let output = meter.allocate_string(0)?;
                    return Ok(Self {
                        phase: NativePhase::Ready(Value::String(output)),
                        finished: false,
                        waiting_input: false,
                        workspace_override: None,
                    });
                }
                if arguments.len() != 1 {
                    return Err(Error::type_error("str/repr/ascii requires one argument"));
                }
                meter.work(1)?;
                let value = Self::argument(arguments, registers, 0)?;
                Ok(Self {
                    phase: NativePhase::Render(ValueRenderJob::new(
                        value,
                        matches!(function, NativeFunction::Repr | NativeFunction::Ascii),
                        function == NativeFunction::Ascii,
                        meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Format => {
                if arguments.len() != 2 {
                    return Err(Error::type_error("format requires a value and a spec"));
                }
                let value = Self::argument(arguments, registers, 0)?;
                let spec = Self::argument(arguments, registers, 1)?
                    .as_string()
                    .ok_or_else(|| Error::internal("format spec must be a string"))?;
                Ok(Self {
                    phase: NativePhase::Format(Box::new(FormatJob::new(value, spec, meter)?)),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Range => {
                let supplied = arguments
                    .iter()
                    .filter(|register| **register != NATIVE_MISSING_ARGUMENT)
                    .count();
                meter.work(supplied as u64)?;
                let strict = |value: Value| {
                    value
                        .as_bigint()
                        .ok_or_else(|| Error::type_error("range arguments must be integers"))
                };
                let start = Self::optional_argument(arguments, registers, 0)?
                    .map(strict)
                    .transpose()?;
                let stop = Self::optional_argument(arguments, registers, 1)?
                    .map(strict)
                    .transpose()?;
                let step = Self::optional_argument(arguments, registers, 2)?
                    .map(strict)
                    .transpose()?;
                let Some(stop) = stop else {
                    return Err(Error::arity("range requires a stop argument"));
                };
                if let Some(step) = step
                    && meter.bigint(step)?.is_zero()
                {
                    return Err(Error::type_error("range step cannot be zero"));
                }
                Ok(Self {
                    phase: NativePhase::Range(RangeJob::new(start, stop, step, meter)?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Dict => {
                let source = if arguments.is_empty() || arguments[0] == NATIVE_MISSING_ARGUMENT {
                    None
                } else {
                    Some(Self::argument(arguments, registers, 0)?)
                };
                let keyword_arguments = if arguments.is_empty() {
                    arguments
                } else {
                    &arguments[1..]
                };
                if keyword_arguments.len() % 2 != 0 {
                    return Err(Error::internal("dict keyword operands are malformed"));
                }
                let keyword_count = keyword_arguments.len() / 2;
                let mut keywords = if keyword_count == 0 {
                    MeteredVec::default()
                } else {
                    MeteredVec::with_capacity(keyword_count, meter)?
                };
                for index in 0..keyword_count {
                    let key = match Self::argument(arguments, registers, 1 + index * 2) {
                        Ok(value) => value,
                        Err(error) => {
                            keywords.release(meter);
                            return Err(error);
                        }
                    };
                    if key.as_string().is_none() {
                        keywords.release(meter);
                        return Err(Error::internal("dict keyword key must be a string"));
                    }
                    let value = match Self::argument(arguments, registers, 2 + index * 2) {
                        Ok(value) => value,
                        Err(error) => {
                            keywords.release(meter);
                            return Err(error);
                        }
                    };
                    if let Err(error) = keywords.push((key, value), meter) {
                        keywords.release(meter);
                        return Err(error);
                    }
                }
                let job = DictConstructorJob::new(source, keywords, meter)?;
                Ok(Self {
                    phase: NativePhase::Dict(job),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Wrap => {
                if arguments.len() != 2 {
                    return Err(Error::type_error("wrap requires schema and dict arguments"));
                }
                meter.work(2)?;
                let schema = Self::argument(arguments, registers, 0)?;
                let data = Self::argument(arguments, registers, 1)?;
                Ok(Self {
                    phase: NativePhase::Wrap(WrapJob::new(schema, data, diagnostic_label, meter)?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Unwrap => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("unwrap requires one record argument"));
                }
                meter.work(1)?;
                let record = Self::argument(arguments, registers, 0)?;
                Ok(Self {
                    phase: NativePhase::Unwrap(UnwrapJob::new(record, meter)?),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
            NativeFunction::Int
            | NativeFunction::Float
            | NativeFunction::Bool
            | NativeFunction::List
            | NativeFunction::Tuple => {
                if arguments.len() > 1 {
                    return Err(Error::type_error("conversion accepts zero or one argument"));
                }
                let value = if arguments.is_empty() {
                    None
                } else {
                    meter.work(1)?;
                    Some(Self::argument(arguments, registers, 0)?)
                };
                let kind = match function {
                    NativeFunction::Int => ConversionKind::Int,
                    NativeFunction::Float => ConversionKind::Float,
                    NativeFunction::Bool => ConversionKind::Bool,
                    NativeFunction::List => ConversionKind::List,
                    NativeFunction::Tuple => ConversionKind::Tuple,
                    NativeFunction::Dict | NativeFunction::Range => unreachable!(),
                    NativeFunction::Str
                    | NativeFunction::Repr
                    | NativeFunction::Ascii
                    | NativeFunction::Format => unreachable!(),
                    NativeFunction::Input
                    | NativeFunction::Vm
                    | NativeFunction::Vfs
                    | NativeFunction::ReadFile
                    | NativeFunction::PathExists
                    | NativeFunction::WriteFile
                    | NativeFunction::DeleteFile
                    | NativeFunction::MakeDir
                    | NativeFunction::ListDir
                    | NativeFunction::RenameFile
                    | NativeFunction::CopyFile
                    | NativeFunction::DeleteDir
                    | NativeFunction::RenameDir
                    | NativeFunction::CopyDir
                    | NativeFunction::Wrap
                    | NativeFunction::Unwrap => unreachable!(),
                };
                Ok(Self {
                    phase: NativePhase::Conversion(Box::new(ConversionJob::new(
                        kind, value, meter,
                    )?)),
                    finished: false,
                    waiting_input: false,
                    workspace_override: None,
                })
            }
        }
    }

    fn set_workspace_limits(&mut self, enabled: bool) {
        match &mut self.phase {
            NativePhase::WorkspaceMutation(job) => job.set_workspace_limits(enabled),
            NativePhase::FileTransfer(job) => job.set_workspace_limits(enabled),
            NativePhase::MakeDir(job) => job.set_workspace_limits(enabled),
            NativePhase::TreeOperation(job) => job.set_workspace_limits(enabled),
            _ => {}
        }
    }

    pub fn method(
        method: NativeMethod,
        target: Value,
        arguments: &[u32],
        registers: &[Option<Value>],
        arguments_valid: bool,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let vfs_function = match method {
            NativeMethod::VfsReadFile => Some(NativeFunction::ReadFile),
            NativeMethod::VfsWriteFile => Some(NativeFunction::WriteFile),
            NativeMethod::VfsDeleteFile => Some(NativeFunction::DeleteFile),
            NativeMethod::VfsRenameFile => Some(NativeFunction::RenameFile),
            NativeMethod::VfsCopyFile => Some(NativeFunction::CopyFile),
            NativeMethod::VfsMakeDir => Some(NativeFunction::MakeDir),
            NativeMethod::VfsDeleteDir => Some(NativeFunction::DeleteDir),
            NativeMethod::VfsRenameDir => Some(NativeFunction::RenameDir),
            NativeMethod::VfsCopyDir => Some(NativeFunction::CopyDir),
            NativeMethod::VfsListDir => Some(NativeFunction::ListDir),
            NativeMethod::VfsPathExists => Some(NativeFunction::PathExists),
            _ => None,
        };
        if let Some(function) = vfs_function {
            let workspace = target
                .as_vfs()
                .ok_or_else(|| Error::type_error("native method requires a VFS handle"))?;
            meter.require_detached_workspace(workspace)?;
            let mut job = Self::call(function, None, arguments, registers, arguments_valid, meter)?;
            job.workspace_override = Some(workspace);
            job.set_workspace_limits(false);
            return Ok(job);
        }
        if !arguments_valid {
            meter.work(1)?;
            return Err(Error::type_error("invalid native method arguments"));
        }
        if method.is_sequence() {
            let phase = match method {
                NativeMethod::ListAppend => {
                    let value = Self::sequence_argument(arguments, registers, 0)?;
                    let target = target
                        .as_sequence()
                        .map(|(handle, _)| handle)
                        .ok_or_else(|| Error::type_error("list.append requires a list"))?;
                    NativePhase::ListAppend(ListAppendJob::new(target, value, meter)?)
                }
                NativeMethod::ListPop => {
                    let index = Self::optional_argument(arguments, registers, 0)?;
                    let target = target
                        .as_sequence()
                        .map(|(handle, _)| handle)
                        .ok_or_else(|| Error::type_error("list.pop requires a list"))?;
                    NativePhase::ListPop(ListPopJob::new(target, index, meter)?)
                }
                NativeMethod::ListCount | NativeMethod::TupleCount => {
                    let value = Self::sequence_argument(arguments, registers, 0)?;
                    NativePhase::SequenceSearch(SequenceSearchJob::count(target, value, meter)?)
                }
                NativeMethod::ListIndex | NativeMethod::TupleIndex => {
                    let value = Self::sequence_argument(arguments, registers, 0)?;
                    let start = Self::optional_argument(arguments, registers, 1)?;
                    let stop = Self::optional_argument(arguments, registers, 2)?;
                    NativePhase::SequenceSearch(SequenceSearchJob::index(
                        target, value, start, stop, meter,
                    )?)
                }
                _ => unreachable!(),
            };
            return Ok(Self {
                phase,
                finished: false,
                waiting_input: false,
                workspace_override: None,
            });
        }
        if method.is_text() {
            let target = target
                .as_string()
                .ok_or_else(|| Error::type_error("string method requires a string"))?;
            let job = match method {
                NativeMethod::StringStrip
                | NativeMethod::StringLstrip
                | NativeMethod::StringRstrip => {
                    let chars = Self::optional_argument(arguments, registers, 0)?;
                    StringMethodJob::strip(target, chars, method, meter)?
                }
                NativeMethod::StringSplit => {
                    let separator = Self::optional_argument(arguments, registers, 0)?;
                    let maxsplit = Self::optional_argument(arguments, registers, 1)?;
                    StringMethodJob::split(target, separator, maxsplit, meter)?
                }
                NativeMethod::StringSplitlines => {
                    let keepends = Self::optional_argument(arguments, registers, 0)?;
                    StringMethodJob::splitlines(target, keepends, meter)?
                }
                NativeMethod::StringJoin => {
                    let values = Self::string_argument(arguments, registers, 0)?;
                    StringMethodJob::join(target, values, meter)?
                }
                NativeMethod::StringFind => {
                    let needle = Self::string_argument(arguments, registers, 0)?;
                    let start = Self::optional_argument(arguments, registers, 1)?;
                    let stop = Self::optional_argument(arguments, registers, 2)?;
                    StringMethodJob::find(target, needle, start, stop, meter)?
                }
                NativeMethod::StringReplace => {
                    let old = Self::string_argument(arguments, registers, 0)?;
                    let new = Self::string_argument(arguments, registers, 1)?;
                    let count = Self::optional_argument(arguments, registers, 2)?;
                    StringMethodJob::replace(target, old, new, count, meter)?
                }
                NativeMethod::StringPartition | NativeMethod::StringRpartition => {
                    let separator = Self::string_argument(arguments, registers, 0)?;
                    StringMethodJob::partition(
                        target,
                        separator,
                        method == NativeMethod::StringRpartition,
                        meter,
                    )?
                }
                _ => unreachable!(),
            };
            return Ok(Self {
                phase: NativePhase::Text(Box::new(job)),
                finished: false,
                waiting_input: false,
                workspace_override: None,
            });
        }
        if method.is_dict() {
            let target = target
                .as_dict()
                .ok_or_else(|| Error::type_error("dict method requires a dict"))?;
            let phase = match method {
                NativeMethod::DictKeys => NativePhase::DictView(DictViewJob::keys(target, meter)?),
                NativeMethod::DictValues => {
                    NativePhase::DictView(DictViewJob::values(target, meter)?)
                }
                NativeMethod::DictItems => {
                    NativePhase::DictView(DictViewJob::items(target, meter)?)
                }
                NativeMethod::DictGet => {
                    let key = Self::dict_argument(arguments, registers, 0)?;
                    let default = Self::optional_argument(arguments, registers, 1)?;
                    NativePhase::DictAccess(DictAccessJob::get_default(
                        target, key, default, meter,
                    )?)
                }
                NativeMethod::DictPop => {
                    let key = Self::dict_argument(arguments, registers, 0)?;
                    let default = Self::optional_argument(arguments, registers, 1)?;
                    NativePhase::DictAccess(DictAccessJob::pop(target, key, default, meter)?)
                }
                _ => unreachable!(),
            };
            return Ok(Self {
                phase,
                finished: false,
                waiting_input: false,
                workspace_override: None,
            });
        }
        if method == NativeMethod::VmExec {
            meter.work(1)?;
            if arguments.len() != 1 {
                return Err(Error::type_error("exec requires one string argument"));
            }
            let target = target
                .as_vm()
                .ok_or_else(|| Error::type_error("native method requires a VM handle"))?;
            let source = Self::argument(arguments, registers, 0)?
                .as_string()
                .ok_or_else(|| Error::type_error("VM.exec source must be a string"))?;
            return Ok(Self {
                phase: NativePhase::ExecVm(VmExecJob::new(target, source, meter)?),
                finished: false,
                waiting_input: false,
                workspace_override: None,
            });
        }
        if method == NativeMethod::VmFeedInput {
            if arguments.len() != 1 {
                return Err(Error::type_error("feed_input requires one string argument"));
            }
            let target = target
                .as_vm()
                .ok_or_else(|| Error::type_error("native method requires a VM handle"))?;
            let source = Self::argument(arguments, registers, 0)?
                .as_string()
                .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM input must be a string"))?;
            return Ok(Self {
                phase: NativePhase::FeedVmInput(FeedInputJob::new(target, source, meter)?),
                finished: false,
                waiting_input: false,
                workspace_override: None,
            });
        }
        if matches!(
            method,
            NativeMethod::VmAddBreakpoint | NativeMethod::VmRemoveBreakpoint
        ) {
            meter.work(1)?;
            if arguments.len() > 2 {
                return Err(Error::type_error(
                    "breakpoint accepts line and optional path",
                ));
            }
            let target = target
                .as_vm()
                .ok_or_else(|| Error::type_error("native method requires a VM handle"))?;
            let line = Self::argument(arguments, registers, 0)?;
            let path = if arguments.len() < 2 || arguments[1] == NATIVE_MISSING_ARGUMENT {
                None
            } else {
                Some(Self::argument(arguments, registers, 1)?)
            };
            let kind = if method == NativeMethod::VmAddBreakpoint {
                BreakpointEditKind::Add
            } else {
                BreakpointEditKind::Remove
            };
            return Ok(Self {
                phase: NativePhase::BreakpointEdit(BreakpointEditJob::new(
                    target, line, path, kind, meter,
                )?),
                finished: false,
                waiting_input: false,
                workspace_override: None,
            });
        }
        if method == NativeMethod::VmRun {
            meter.work(1)?;
            if arguments.len() > 1 {
                return Err(Error::type_error("run accepts at most one input batch"));
            }
            let target = target
                .as_vm()
                .ok_or_else(|| Error::type_error("native method requires a VM handle"))?;
            let source = match arguments.first() {
                None | Some(&NATIVE_MISSING_ARGUMENT) => None,
                Some(_) => Some(Self::argument(arguments, registers, 0)?),
            };
            let phase = match source {
                Some(source) => {
                    let source =
                        source
                            .as_sequence()
                            .map(|(handle, _)| handle)
                            .ok_or_else(|| {
                                Error::new(
                                    ErrorKind::RuntimeError,
                                    "VM.run inputs must be a list of strings",
                                )
                            })?;
                    NativePhase::RunVmInputs(VmRunInputsJob::new(target, source, meter)?)
                }
                None if meter.vm(target)?.state() == VmState::Terminated => {
                    NativePhase::ReadVmStdout(VmStdoutJob::new(target, meter)?)
                }
                None => NativePhase::RunVm(VmRunJob::new(target, meter)?),
            };
            return Ok(Self {
                phase,
                finished: false,
                waiting_input: false,
                workspace_override: None,
            });
        }
        meter.work(1)?;
        if !arguments.is_empty() {
            return Err(Error::type_error("native method takes no arguments"));
        }
        let target = target
            .as_vm()
            .ok_or_else(|| Error::type_error("native method requires a VM handle"))?;
        let phase = match method {
            NativeMethod::VmStdout => NativePhase::ReadVmStdout(VmStdoutJob::new(target, meter)?),
            NativeMethod::VmSnapshot => NativePhase::SnapshotVm(VmSnapshotJob::new(target, meter)?),
            NativeMethod::VmBreakpoints => {
                NativePhase::BreakpointList(BreakpointListJob::new(target, meter)?)
            }
            NativeMethod::VmStep | NativeMethod::VmStepInstruction
                if matches!(
                    meter.vm(target)?.state(),
                    VmState::Error | VmState::ResourceExhausted | VmState::Terminated
                ) =>
            {
                NativePhase::SnapshotVm(VmSnapshotJob::new(target, meter)?)
            }
            NativeMethod::VmStep => {
                NativePhase::RunVm(VmRunJob::new_debug(target, VmDrive::Step, meter)?)
            }
            NativeMethod::VmStepInstruction => NativePhase::RunVm(VmRunJob::new_debug(
                target,
                VmDrive::StepInstruction,
                meter,
            )?),
            NativeMethod::VmTakeFs => NativePhase::TakeVm { target },
            NativeMethod::VmRun | NativeMethod::VmFeedInput => unreachable!(),
            NativeMethod::VmTerminate => NativePhase::TerminateVm { target },
            NativeMethod::VmDispose => NativePhase::DisposeVm { target },
            _ => unreachable!(),
        };
        Ok(Self {
            phase,
            finished: false,
            waiting_input: false,
            workspace_override: None,
        })
    }

    pub fn waiting_input(&self) -> bool {
        self.waiting_input
    }

    pub fn takes_workspace(&self) -> bool {
        matches!(self.phase, NativePhase::TakeVm { .. })
    }

    pub(crate) fn created_len(&self) -> usize {
        match &self.phase {
            NativePhase::Input(job) => job.created_len(),
            NativePhase::Conversion(job) => job.created_len(),
            NativePhase::Render(job) => job.job.disposal_hint() + 8,
            NativePhase::WorkspaceQuery(job) => job.created_len(),
            NativePhase::ListDir(job) => job.created_len(),
            NativePhase::Range(job) => job.created_len(),
            NativePhase::SequenceSearch(job) => job.created_len(),
            NativePhase::DictView(job) => job.created_len(),
            NativePhase::Text(job) => job.created_len(),
            NativePhase::RunVm(job) => job.created_len(),
            NativePhase::SnapshotVm(job) => job.created_len(),
            NativePhase::BreakpointList(job) => job.created_len(),
            NativePhase::Wrap(_) | NativePhase::Unwrap(_) => 1,
            _ => 0,
        }
    }

    pub(crate) fn host_call(&self) -> Option<HostCallView> {
        match &self.phase {
            NativePhase::RunVm(job) => job.host_call(),
            NativePhase::RunVmInputs(job) => job.host_call(),
            NativePhase::ExecVm(job) => job.host_call(),
            _ => None,
        }
    }

    pub(crate) fn complete_host_call(
        &mut self,
        call_id: u64,
        response: &[u8],
    ) -> Result<(), Error> {
        match &mut self.phase {
            NativePhase::RunVm(job) => job.complete_host_call(call_id, response),
            NativePhase::RunVmInputs(job) => job.complete_host_call(call_id, response),
            NativePhase::ExecVm(job) => job.complete_host_call(call_id, response),
            _ => Err(Error::new(
                crate::error::ErrorKind::RuntimeError,
                "no host call is pending",
            )),
        }
    }

    pub fn take_created(&mut self) -> Option<CreatedObjects> {
        match &mut self.phase {
            NativePhase::Input(job) => job.take_created().map(CreatedObjects::single),
            NativePhase::Conversion(job) => job.take_created(),
            NativePhase::Wrap(job) => job.take_created().map(CreatedObjects::single),
            NativePhase::Unwrap(job) => job.take_created().map(CreatedObjects::single),
            NativePhase::WorkspaceQuery(job) => job.take_created().map(CreatedObjects::single),
            NativePhase::ListDir(job) => job.take_created(),
            NativePhase::Range(job) => job.take_created(),
            NativePhase::SequenceSearch(job) => job.take_created(),
            NativePhase::DictView(job) => job.take_created(),
            NativePhase::Text(job) => job.take_created(),
            NativePhase::RunVm(job) => job.take_created(),
            NativePhase::SnapshotVm(job) => job.take_created(),
            NativePhase::BreakpointList(job) => job.take_created(),
            _ => None,
        }
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            NativePhase::Input(job) => job.abort(meter),
            NativePhase::CreateVm {
                source,
                output,
                release_source,
                mut addons,
                mut output_writer,
                ..
            } => {
                let result = meter.release(output);
                Self::release_addons(&mut addons, meter);
                Self::release_output_writer(&mut output_writer, meter);
                if release_source {
                    result.and(meter.release(source))
                } else {
                    result
                }
            }
            NativePhase::NormalizeVmEntry {
                job,
                mut addons,
                mut output_writer,
                ..
            } => {
                job.abort(meter);
                Self::release_addons(&mut addons, meter);
                Self::release_output_writer(&mut output_writer, meter);
                Ok(())
            }
            NativePhase::ReadVmEntry {
                job,
                mut addons,
                mut output_writer,
                ..
            } => {
                let result = job.abort(meter);
                Self::release_addons(&mut addons, meter);
                Self::release_output_writer(&mut output_writer, meter);
                result
            }
            NativePhase::CompileVm {
                output,
                mut addons,
                mut output_writer,
                ..
            } => {
                let result = meter.release(output);
                Self::release_addons(&mut addons, meter);
                Self::release_output_writer(&mut output_writer, meter);
                result
            }
            NativePhase::RunVm(job) => job.abort(meter),
            NativePhase::RunVmInputs(job) => job.abort(meter),
            NativePhase::ReadVmStdout(job) => job.abort(meter),
            NativePhase::SnapshotVm(job) => job.abort(meter),
            NativePhase::BreakpointEdit(job) => job.abort(meter),
            NativePhase::BreakpointList(job) => job.abort(meter),
            NativePhase::ExecVm(mut job) => job.abort(meter),
            NativePhase::WorkspaceQuery(job) => job.abort(meter),
            NativePhase::WorkspaceMutation(job) => job.abort(meter),
            NativePhase::MakeDir(job) => job.abort(meter),
            NativePhase::ListDir(job) => job.abort(meter),
            NativePhase::FileTransfer(job) => job.abort(meter),
            NativePhase::TreeOperation(job) => job.abort(meter),
            NativePhase::FeedVmInput(job) => job.abort(meter),
            NativePhase::Range(job) => job.abort(meter),
            NativePhase::ListAppend(job) => job.abort(meter),
            NativePhase::ListPop(job) => job.abort(meter),
            NativePhase::SequenceSearch(job) => job.abort(meter),
            NativePhase::Dict(job) => job.abort(meter),
            NativePhase::DictView(job) => job.abort(meter),
            NativePhase::DictAccess(job) => job.abort(meter),
            NativePhase::Text(job) => job.abort(meter),
            NativePhase::Render(job) => job.abort(meter),
            NativePhase::Format(job) => job.abort(meter),
            NativePhase::Conversion(job) => job.abort(meter),
            NativePhase::Wrap(job) => job.abort(meter),
            NativePhase::Unwrap(job) => job.abort(meter),
            NativePhase::Ready(Value::Vm(handle))
            | NativePhase::Ready(Value::Vfs(handle))
            | NativePhase::Ready(Value::Dict(handle))
            | NativePhase::Ready(Value::Record(handle))
            | NativePhase::Ready(Value::String(handle))
            | NativePhase::Ready(Value::BigInt(handle)) => meter.release(handle),
            NativePhase::DisposeVm { .. }
            | NativePhase::TakeVm { .. }
            | NativePhase::TerminateVm { .. }
            | NativePhase::Ready(_) => Ok(()),
        }
    }

    pub fn step_with(
        &mut self,
        program: &CompiledProgram,
        input: &mut VirtualInput,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<ReturnPayload>, Error> {
        let context = ProgramContext::new(program, None);
        self.step_with_context(program, &context, input, Some(workspace), meter)
    }

    pub(crate) fn step_with_context(
        &mut self,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        input: &mut VirtualInput,
        workspace: Option<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<ReturnPayload>, Error> {
        self.step_with_optional_workspace(program, context, input, workspace, meter)
    }

    fn step_with_optional_workspace(
        &mut self,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        input: &mut VirtualInput,
        workspace: Option<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<ReturnPayload>, Error> {
        if self.finished {
            return Err(Error::internal("native call job has already finished"));
        }
        let workspace = self.workspace_override.or(workspace);
        match self.phase {
            NativePhase::Input(ref mut job) => {
                let progress = job.step(input, meter);
                self.waiting_input = matches!(progress, Ok(Progress::Continue)) && job.is_waiting();
                match progress {
                    Ok(Progress::Continue) => Ok(Progress::Continue),
                    Ok(Progress::Done(value)) => {
                        self.finished = true;
                        Ok(Progress::Done(ReturnPayload::Value(value)))
                    }
                    Err(error) => Err(error),
                }
            }
            NativePhase::CreateVm {
                source,
                output,
                position,
                detached_workspace,
                release_source,
                ref mut metadata,
                resource_limits,
                ref mut addons,
                output_writer,
            } => {
                let prepared = {
                    let source = meter.string(source)?;
                    source.next_codepoint(position).map(|(_, width)| {
                        let mut chunk = [0_u8; 4];
                        chunk[..width].copy_from_slice(&source.bytes[position..position + width]);
                        (chunk, width)
                    })
                };
                let Some((chunk, width)) = prepared else {
                    let source_value = meter.take_vm_source(output)?;
                    if release_source {
                        meter.release(source)?;
                    }
                    self.phase = NativePhase::CompileVm {
                        source: source_value,
                        output,
                        detached_workspace,
                        metadata: std::mem::take(metadata),
                        resource_limits,
                        addons: std::mem::take(addons),
                        output_writer,
                    };
                    return Ok(Progress::Continue);
                };
                meter.work(1)?;
                meter
                    .vm_source_mut(output)?
                    .bytes
                    .extend_from_slice(&chunk[..width]);
                self.phase = NativePhase::CreateVm {
                    source,
                    output,
                    position: position + width,
                    detached_workspace,
                    release_source,
                    metadata: std::mem::take(metadata),
                    resource_limits,
                    addons: std::mem::take(addons),
                    output_writer,
                };
                Ok(Progress::Continue)
            }
            NativePhase::NormalizeVmEntry {
                ref mut job,
                path,
                workspace: detached_workspace,
                buffer_output,
                resource_limits,
                ref mut addons,
                output_writer,
            } => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(normalized) => {
                    let metadata = ModuleMetadata::entry_file(normalized.into_string(meter));
                    let job = WorkspaceQueryJob::new(WorkspaceQueryKind::ReadFile, path, meter)?;
                    self.phase = NativePhase::ReadVmEntry {
                        job,
                        workspace: detached_workspace,
                        buffer_output,
                        metadata,
                        resource_limits,
                        addons: std::mem::take(addons),
                        output_writer,
                    };
                    Ok(Progress::Continue)
                }
            },
            NativePhase::ReadVmEntry {
                ref mut job,
                workspace: detached_workspace,
                buffer_output,
                ref mut metadata,
                resource_limits,
                ref mut addons,
                output_writer,
            } => match job.step(detached_workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(Value::String(source)) => {
                    let (capacity, codepoints) = {
                        let source_value = meter.string(source)?;
                        (source_value.bytes.len(), source_value.len())
                    };
                    let output = meter.allocate_vm(capacity)?;
                    meter.set_vm_buffer_output(output, buffer_output)?;
                    meter.vm_source_mut(output)?.codepoints = codepoints;
                    self.phase = NativePhase::CreateVm {
                        source,
                        output,
                        position: 0,
                        detached_workspace: Some(detached_workspace),
                        release_source: true,
                        metadata: std::mem::take(metadata),
                        resource_limits,
                        addons: std::mem::take(addons),
                        output_writer,
                    };
                    Ok(Progress::Continue)
                }
                Progress::Done(_) => Err(Error::internal("VM entry read returned a non-string")),
            },
            NativePhase::CompileVm {
                ref mut source,
                output,
                detached_workspace,
                ref mut metadata,
                resource_limits,
                ref mut addons,
                output_writer,
            } => {
                let text = std::str::from_utf8(&source.bytes)
                    .map_err(|_| Error::internal("VM source is not valid UTF-8"))?;
                let (child, program) = meter.compile_nested_with_metadata(
                    text,
                    std::mem::take(metadata),
                    CompileLimits::default(),
                    resource_limits,
                )?;
                let source = std::mem::take(source);
                meter.complete_vm_create(
                    output,
                    source,
                    child,
                    program,
                    detached_workspace,
                    VmGrants {
                        addons: std::mem::take(addons),
                        output_writer,
                    },
                )?;
                self.phase = NativePhase::Ready(Value::Vm(output));
                Ok(Progress::Continue)
            }
            NativePhase::RunVm(ref mut job) => match job.step(context, meter) {
                Ok(Progress::Continue) => Ok(Progress::Continue),
                Ok(Progress::Done(value)) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
                Err(error) => {
                    self.phase = NativePhase::Ready(Value::None);
                    Err(error)
                }
            },
            NativePhase::RunVmInputs(ref mut job) => match job.step(context, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::ReadVmStdout(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::SnapshotVm(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::BreakpointEdit(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::BreakpointList(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::ExecVm(ref mut job) => match job.step(context, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::WorkspaceQuery(ref mut job) => match job.step(
                workspace
                    .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no attached VFS"))?,
                meter,
            )? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::WorkspaceMutation(ref mut job) => match job.step(
                workspace
                    .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no attached VFS"))?,
                meter,
            )? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::MakeDir(ref mut job) => match job.step(
                workspace
                    .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no attached VFS"))?,
                meter,
            )? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::ListDir(ref mut job) => match job.step(
                workspace
                    .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no attached VFS"))?,
                meter,
            )? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::FileTransfer(ref mut job) => match job.step(
                workspace
                    .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no attached VFS"))?,
                meter,
            )? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::TreeOperation(ref mut job) => match job.step(
                workspace
                    .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no attached VFS"))?,
                meter,
            )? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::FeedVmInput(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Range(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::ListAppend(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(()) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(Value::None)))
                }
            },
            NativePhase::ListPop(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::SequenceSearch(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Dict(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::DictView(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::DictAccess(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Text(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Render(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Format(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(Value::String(value))))
                }
            },
            NativePhase::Conversion(ref mut job) => match job.step(meter) {
                Ok(Progress::Continue) => Ok(Progress::Continue),
                Ok(Progress::Done(value)) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
                Err(error) => Err(error),
            },
            NativePhase::Wrap(ref mut job) => match job.step_with(program, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Unwrap(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::TakeVm { target } => {
                let workspace = meter.take_vm_workspace(target)?;
                self.finished = true;
                Ok(Progress::Done(ReturnPayload::Value(Value::Vfs(workspace))))
            }
            NativePhase::TerminateVm { target } => {
                meter.terminate_vm(target)?;
                self.finished = true;
                Ok(Progress::Done(ReturnPayload::Value(Value::None)))
            }
            NativePhase::DisposeVm { target } => {
                meter.dispose_vm(target)?;
                self.finished = true;
                Ok(Progress::Done(ReturnPayload::Value(Value::None)))
            }
            NativePhase::Ready(value) => {
                self.finished = true;
                Ok(Progress::Done(ReturnPayload::Value(value)))
            }
        }
    }
}

impl VmRunJob {
    fn trace_with(&self, programs: Option<&ProgramStore>, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        for handle in &self.created {
            handle.trace_handles(visitor);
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

impl NativeCallJob {
    pub(crate) fn trace_with_programs(
        &self,
        programs: &ProgramStore,
        visitor: &mut dyn FnMut(Handle),
    ) {
        self.trace_with(Some(programs), visitor);
    }

    fn trace_with(&self, programs: Option<&ProgramStore>, visitor: &mut dyn FnMut(Handle)) {
        match &self.phase {
            NativePhase::Input(job) => job.trace_handles(visitor),
            NativePhase::CreateVm {
                source,
                output,
                detached_workspace,
                addons,
                output_writer,
                ..
            } => {
                source.trace_handles(visitor);
                output.trace_handles(visitor);
                detached_workspace.trace_handles(visitor);
                trace_addons(addons, visitor);
                if let Some(writer) = output_writer {
                    writer.function.trace_handles(visitor);
                    writer.name.trace_handles(visitor);
                }
            }
            NativePhase::NormalizeVmEntry {
                job,
                path,
                workspace,
                addons,
                output_writer,
                ..
            } => {
                job.trace_handles(visitor);
                path.trace_handles(visitor);
                workspace.trace_handles(visitor);
                trace_addons(addons, visitor);
                if let Some(writer) = output_writer {
                    writer.function.trace_handles(visitor);
                    writer.name.trace_handles(visitor);
                }
            }
            NativePhase::ReadVmEntry {
                job,
                workspace,
                addons,
                output_writer,
                ..
            } => {
                job.trace_handles(visitor);
                workspace.trace_handles(visitor);
                trace_addons(addons, visitor);
                if let Some(writer) = output_writer {
                    writer.function.trace_handles(visitor);
                    writer.name.trace_handles(visitor);
                }
            }
            NativePhase::CompileVm {
                output,
                detached_workspace,
                addons,
                output_writer,
                ..
            } => {
                output.trace_handles(visitor);
                detached_workspace.trace_handles(visitor);
                trace_addons(addons, visitor);
                if let Some(writer) = output_writer {
                    writer.function.trace_handles(visitor);
                    writer.name.trace_handles(visitor);
                }
            }
            NativePhase::RunVm(job) => job.trace_with(programs, visitor),
            NativePhase::RunVmInputs(job) => job.trace_with(programs, visitor),
            NativePhase::ReadVmStdout(job) => job.trace_handles(visitor),
            NativePhase::SnapshotVm(job) => job.trace_handles(visitor),
            NativePhase::BreakpointEdit(job) => job.trace_handles(visitor),
            NativePhase::BreakpointList(job) => job.trace_handles(visitor),
            NativePhase::ExecVm(job) => job.trace_with(programs, visitor),
            NativePhase::WorkspaceQuery(job) => job.trace_handles(visitor),
            NativePhase::WorkspaceMutation(job) => job.trace_handles(visitor),
            NativePhase::MakeDir(job) => job.trace_handles(visitor),
            NativePhase::ListDir(job) => job.trace_handles(visitor),
            NativePhase::FileTransfer(job) => job.trace_handles(visitor),
            NativePhase::TreeOperation(job) => job.trace_handles(visitor),
            NativePhase::FeedVmInput(job) => job.trace_handles(visitor),
            NativePhase::Range(job) => job.trace_handles(visitor),
            NativePhase::ListAppend(job) => job.trace_handles(visitor),
            NativePhase::ListPop(job) => job.trace_handles(visitor),
            NativePhase::SequenceSearch(job) => job.trace_handles(visitor),
            NativePhase::Dict(job) => job.trace_handles(visitor),
            NativePhase::DictView(job) => job.trace_handles(visitor),
            NativePhase::DictAccess(job) => job.trace_handles(visitor),
            NativePhase::Text(job) => job.trace_handles(visitor),
            NativePhase::Render(job) => job.trace_handles(visitor),
            NativePhase::Format(job) => job.trace_handles(visitor),
            NativePhase::Conversion(job) => job.trace_handles(visitor),
            NativePhase::Wrap(job) => job.trace_handles(visitor),
            NativePhase::Unwrap(job) => job.trace_handles(visitor),
            NativePhase::TakeVm { target }
            | NativePhase::TerminateVm { target }
            | NativePhase::DisposeVm { target } => {
                target.trace_handles(visitor);
            }
            NativePhase::Ready(value) => value.trace_handles(visitor),
        }
        self.workspace_override.trace_handles(visitor);
    }
}

impl Trace for NativeCallJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.trace_with(None, visitor);
    }
}
