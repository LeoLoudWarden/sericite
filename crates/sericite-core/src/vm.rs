use std::cell::Ref;
use std::ops::Deref;

use crate::accounting::{AccountRoute, AllocationReceipt, Meter};
pub use crate::arithmetic::BigIntAddJob;
use crate::arithmetic::{
    BigIntDivModJob, BigIntJob, BigIntMultiplyJob, BigIntNegateJob, BigIntPowerJob, DivModKind,
};
use crate::compare::CompareJob;
use crate::compiler::CompiledProgram;
use crate::debug::DebugPosition;
use crate::deep::{ContainsJob, DeepCompareJob};
use crate::diagnostic::{DiagnosticView, contract_violation};
use crate::dict::{DictAccessJob, DictBuildJob};
use crate::error::{Error, ErrorFrame, ErrorKind, with_cleanup};
use crate::exception::{BareRaiseJob, ExceptionRecordJob, RaiseJob};
use crate::float::{NumericJob, NumericOperation, canonicalize, from_bits};
use crate::function::{
    CallCompletion, Frame, FrameCode, FrameReturnJob, FunctionBuildJob, FunctionCallJob,
    FunctionCallSpec, FunctionOperands, HostCallView,
};
use crate::heap::Handle;
use crate::home::{Home, HomeReference};
use crate::import::{ModuleImportJob, resolve_module_name};
use crate::input::VirtualInput;
use crate::isa::{
    CallContinuation, ExceptionBinding, ExceptionFilter, ExitAction, Instruction, NativeMethod,
    VacuumAction,
};
use crate::iteration::NextJob;
use crate::job::{Job, Progress};
use crate::metered::{CreatedBatch, CreatedObjects, MeteredVec};
use crate::module::{ModuleEnvironment, ModuleLoadState};
use crate::native::{NativeCallJob, VmRunJob};
use crate::output::{PrintCallJob, VirtualStdout};
use crate::program::{ProgramContext, ProgramId, ProgramStore, resolve_program};
use crate::record::{AttributeJob, ContractCheckJob, SchemaBuildJob, resolve_contract};
use crate::sequence::{IndexJob, ListAppendJob, SequenceJob, set_index};
use crate::snapshot::{ErrorSnapshot, SnapshotInput, SnapshotState};
use crate::text::StringConcatJob;
use crate::trace::Trace;
use crate::value::{Contract, ReturnPayload, Value};

fn release_owned(mut owned: Option<Box<CreatedBatch>>, meter: &mut Meter<'_>) -> Result<(), Error> {
    let mut result = Ok(());
    while let Some(batch) = owned {
        let (handles, receipt, next) = batch.into_parts();
        for handle in handles {
            if meter.is_live(handle)
                && let Err(error) = meter.release(handle)
            {
                result = Err(error);
            }
        }
        meter.release_scratch(receipt);
        owned = next;
    }
    result
}

fn release_receipts(
    receipts: MeteredVec<AllocationReceipt>,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    let (values, receipt) = receipts.into_parts();
    for value in values {
        meter.release_scratch(value);
    }
    if let Some(receipt) = receipt {
        meter.release_scratch(receipt);
    }
    Ok(())
}

fn own_handle(
    owned: &mut Option<Box<CreatedBatch>>,
    handle: Handle,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    if owned.is_none() {
        *owned = Some(CreatedBatch::with_capacity(0, meter)?);
    }
    owned
        .as_mut()
        .ok_or_else(|| Error::internal("owned handle batch is missing"))?
        .push(handle, meter)
}

fn reserve_owned(
    owned: &mut Option<Box<CreatedBatch>>,
    additional: usize,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    if let Some(owned) = owned.as_mut() {
        owned.try_reserve(additional, meter)
    } else {
        *owned = Some(CreatedBatch::with_capacity(additional, meter)?);
        Ok(())
    }
}

fn disown_owned(owned: &mut Option<Box<CreatedBatch>>, handle: Handle) -> bool {
    owned
        .as_deref_mut()
        .is_some_and(|owned| owned.disown(handle))
}

fn adopt_created(
    owned: &mut Option<Box<CreatedBatch>>,
    objects: CreatedObjects,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    let mut batch = CreatedBatch::from_objects(objects, meter)?;
    batch.next = owned.take();
    *owned = Some(batch);
    Ok(())
}

#[derive(Debug)]
pub(crate) struct PendingArithmetic {
    pub(crate) job: BigIntJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingCompare {
    pub(crate) job: CompareJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingConcat {
    pub(crate) job: StringConcatJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingNative {
    pub(crate) job: Box<NativeCallJob>,
    continuation: CallContinuation,
    created: Vec<Handle>,
}

#[derive(Debug)]
pub(crate) struct PendingImport {
    pub(crate) job: ModuleImportJob,
}

#[derive(Debug)]
pub(crate) struct PendingModuleAttribute {
    pub(crate) job: crate::import::ModuleAttributeJob,
    pub(crate) dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingPrint {
    pub(crate) job: PrintCallJob,
    continuation: CallContinuation,
}

#[derive(Debug)]
pub(crate) struct OutputWriterState {
    text: Handle,
    continuation: CallContinuation,
    depth: u32,
    call: Option<Box<FunctionCallJob>>,
    receipt: Option<AllocationReceipt>,
    previous: Option<Box<OutputWriterState>>,
}

impl OutputWriterState {
    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let call = if let Some(call) = self.call.take() {
            call.abort(meter)
        } else {
            Ok(())
        };
        if let Some(receipt) = self.receipt.take() {
            meter.release_scratch(receipt);
        }
        call
    }
}

impl Drop for OutputWriterState {
    fn drop(&mut self) {
        let mut previous = self.previous.take();
        while let Some(mut state) = previous {
            previous = state.previous.take();
        }
    }
}

impl Trace for OutputWriterState {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        let mut current = Some(self);
        while let Some(state) = current {
            state.text.trace_handles(visitor);
            state.call.trace_handles(visitor);
            current = state.previous.as_deref();
        }
    }
}

#[derive(Debug)]
pub(crate) struct PendingIteration {
    pub(crate) job: NextJob,
    continuation: CallContinuation,
    iterator: usize,
}

#[derive(Debug)]
pub(crate) struct PendingUnpack {
    pub(crate) job: NextJob,
    destinations_start: u32,
    expected: usize,
    position: usize,
}

#[derive(Debug)]
pub(crate) struct PendingNumeric {
    pub(crate) job: NumericJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingSequence {
    pub(crate) job: SequenceJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingFunctionBuild {
    pub(crate) job: FunctionBuildJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingSchemaBuild {
    pub(crate) job: SchemaBuildJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingAttribute {
    pub(crate) job: AttributeJob,
    dst: Option<u32>,
}

#[derive(Debug)]
pub(crate) struct PendingContract {
    pub(crate) job: ContractCheckJob,
    pub(crate) continuation: CallContinuation,
    pub(crate) value: Value,
    pub(crate) contract: Contract,
    pub(crate) label: Option<u32>,
}

#[derive(Debug)]
pub(crate) struct PendingIndex {
    pub(crate) job: IndexJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingDictAccess {
    pub(crate) job: DictAccessJob,
    dst: Option<u32>,
}

#[derive(Debug)]
pub(crate) struct PendingDictBuild {
    pub(crate) job: DictBuildJob,
    dst: u32,
}

#[derive(Debug)]
pub(crate) struct PendingDeep {
    pub(crate) job: DeepCompareJob,
    dst: u32,
    op: crate::isa::CompareOp,
}

#[derive(Debug)]
pub(crate) struct PendingContains {
    pub(crate) job: ContainsJob,
    dst: u32,
    negated: bool,
}

#[derive(Debug)]
pub(crate) struct PendingExceptionRecord {
    pub(crate) job: ExceptionRecordJob,
    binding: ExceptionBinding,
}

#[derive(Debug, Clone)]
pub(crate) enum ExitReason {
    Return(ReturnPayload),
    Break(u32),
    Continue(u32),
}

#[derive(Debug, Clone)]
pub(crate) enum FinallyExit {
    Normal,
    Error(Error),
    Exit(ExitReason),
}

#[derive(Debug)]
pub(crate) enum UnwindReason {
    Error(Error),
    Exit(ExitReason),
}

#[derive(Debug)]
pub(crate) struct UnwindJob {
    reason: UnwindReason,
    next_handler: usize,
    best: Option<usize>,
    discard: Option<FrameReturnJob>,
}

impl UnwindJob {
    fn new(reason: UnwindReason) -> Self {
        Self {
            reason,
            next_handler: 0,
            best: None,
            discard: None,
        }
    }
}

impl Trace for ExitReason {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let Self::Return(payload) = self {
            payload.trace_handles(visitor);
        }
    }
}

impl Trace for FinallyExit {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let Self::Exit(reason) = self {
            reason.trace_handles(visitor);
        }
    }
}

impl Trace for UnwindJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let UnwindReason::Exit(reason) = &self.reason {
            reason.trace_handles(visitor);
        }
        self.discard.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub(crate) enum PendingOperation {
    Arithmetic(PendingArithmetic),
    Concat(PendingConcat),
    Compare(PendingCompare),
    Deep(PendingDeep),
    Contains(PendingContains),
    Native(PendingNative),
    Import(Box<PendingImport>),
    ModuleAttribute(PendingModuleAttribute),
    Numeric(PendingNumeric),
    Sequence(PendingSequence),
    FunctionBuild(PendingFunctionBuild),
    SchemaBuild(PendingSchemaBuild),
    Attribute(PendingAttribute),
    Contract(PendingContract),
    Call(Box<FunctionCallJob>),
    FrameReturn(FrameReturnJob),
    ListAppend(ListAppendJob),
    Index(PendingIndex),
    DictAccess(PendingDictAccess),
    DictBuild(PendingDictBuild),
    Iteration(PendingIteration),
    Unpack(PendingUnpack),
    Print(PendingPrint),
    Raise(RaiseJob),
    BareRaise(BareRaiseJob),
    Capture(PendingCapture),
    ExceptionRecord(PendingExceptionRecord),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TraceFrame {
    code: FrameCode,
    pc: usize,
    foreign: bool,
    display_name: Option<Handle>,
}

impl Trace for TraceFrame {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.display_name.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub(crate) struct PendingCapture {
    error: Error,
    index: usize,
    return_frame: Option<TraceFrame>,
    terminal: bool,
}

#[derive(Debug)]
pub(crate) enum RootRegisters<'a> {
    Frame(&'a [Option<Value>]),
    Home(Ref<'a, Home>),
}

impl Deref for RootRegisters<'_> {
    type Target = [Option<Value>];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Frame(registers) => registers,
            Self::Home(home) => home.module.bindings(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct StatementDriveState {
    start_depth: u32,
    executed: bool,
}

#[derive(Debug)]
pub struct RegisterVm {
    home: Option<HomeReference>,
    session_home: HomeReference,
    preserved_home: Option<Handle>,
    program: Option<ProgramId>,
    route: Option<AccountRoute>,
    code: FrameCode,
    registers: Vec<Option<Value>>,
    owned: Option<Box<CreatedBatch>>,
    pc: usize,
    pending: Option<PendingOperation>,
    drive_stack: MeteredVec<Box<VmRunJob>>,
    statement_drive: Option<StatementDriveState>,
    host_io_error: Option<Error>,
    output_writer: Option<Box<OutputWriterState>>,
    iterators: Vec<Option<NextJob>>,
    cells: Vec<Handle>,
    errors: Vec<Option<Error>>,
    finally_exit: Option<FinallyExit>,
    finally_body: Option<(u32, u32)>,
    unwinding: Option<UnwindJob>,
    continuation: Option<CallContinuation>,
    module_import: Option<Box<ModuleImportJob>>,
    retired_imports: Vec<(Option<Handle>, Option<crate::program::ProgramId>)>,
    return_contract: Option<Contract>,
    frame_receipts: Vec<AllocationReceipt>,
    root_frame: Option<Box<Frame>>,
    callers: Option<Box<Frame>>,
    frame_depth: u32,
    trace: Vec<TraceFrame>,
    waiting_input: bool,
    paused_breakpoint: Option<DebugPosition>,
    skip_breakpoint_once: Option<DebugPosition>,
    debug_target: Handle,
    terminal_error: Option<Error>,
    last_line: Option<u32>,
    receipts: MeteredVec<AllocationReceipt>,
    instructions_retired: u64,
    done: bool,
    terminated: bool,
}

impl RegisterVm {
    pub fn new(program: &CompiledProgram, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let workspace = meter.allocate_workspace(meter.current_account())?;
        match Self::with_workspace(program, workspace, meter) {
            Ok(vm) => Ok(vm),
            Err(error) => {
                meter.release(workspace)?;
                Err(error)
            }
        }
    }

    pub fn with_workspace(
        program: &CompiledProgram,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.workspace(workspace)?;
        Self::with_optional_workspace(program, Some(workspace), meter)
    }

    pub(crate) fn prepare_exec(
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let mut vm = Self::with_optional_workspace(program, None, meter)?;
        release_owned(vm.owned.take(), meter)?;
        Ok(vm)
    }

    fn with_optional_workspace(
        program: &CompiledProgram,
        workspace: Option<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let mut root = Frame::allocate(
            FrameCode::Root(program.identity()),
            &program.code,
            None,
            None,
            0,
            None,
            meter,
        )?;
        loop {
            match root.initialize_step(meter) {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => {
                    root.abort(meter)?;
                    return Err(error);
                }
            }
        }
        let owned_capacity = program.code.instructions.len();
        let owned = match CreatedBatch::with_capacity(owned_capacity, meter) {
            Ok(owned) => Some(owned),
            Err(error) => {
                root.abort(meter)?;
                return Err(error);
            }
        };
        let mut receipts = MeteredVec::default();
        let mut trace = Vec::new();
        if trace.try_reserve_exact(1).is_err() {
            release_owned(owned, meter)?;
            root.abort(meter)?;
            return Err(Error::internal("call trace buffer allocation failed"));
        }
        let trace_bytes = (trace.capacity() * size_of::<TraceFrame>()) as u64;
        match meter.allocate_scratch(trace_bytes) {
            Ok(receipt) => {
                if let Err(error) = receipts.push(receipt, meter) {
                    release_owned(owned, meter)?;
                    release_receipts(receipts, meter)?;
                    root.abort(meter)?;
                    return Err(error);
                }
            }
            Err(error) => {
                release_owned(owned, meter)?;
                root.abort(meter)?;
                return Err(error);
            }
        }
        trace.push(TraceFrame {
            code: FrameCode::Root(program.identity()),
            pc: 0,
            foreign: false,
            display_name: None,
        });
        let module_root = program.metadata().module_root().to_owned();
        let home = match meter.allocate_home(
            program.identity(),
            Some(program.identity()),
            workspace,
            module_root,
        ) {
            Ok(home) => home,
            Err(error) => {
                release_owned(owned, meter)?;
                release_receipts(receipts, meter)?;
                root.abort(meter)?;
                return Err(error);
            }
        };
        root.home = Some(home.clone());
        root.program = home.state.borrow().program;
        Ok(Self {
            session_home: home.clone(),
            preserved_home: None,
            home: Some(home.clone()),
            program: root.program,
            route: None,
            code: FrameCode::Root(program.identity()),
            registers: std::mem::take(&mut root.registers),
            owned,
            pc: 0,
            pending: None,
            drive_stack: MeteredVec::default(),
            statement_drive: None,
            host_io_error: None,
            output_writer: None,
            iterators: std::mem::take(&mut root.iterators),
            cells: std::mem::take(&mut root.cells),
            errors: std::mem::take(&mut root.errors),
            finally_exit: None,
            finally_body: None,
            unwinding: None,
            continuation: None,
            module_import: None,
            retired_imports: Vec::new(),
            return_contract: None,
            frame_receipts: std::mem::take(&mut root.receipts),
            root_frame: None,
            callers: None,
            frame_depth: 1,
            trace,
            waiting_input: false,
            paused_breakpoint: None,
            skip_breakpoint_once: None,
            debug_target: home.handle,
            terminal_error: None,
            last_line: None,
            receipts,
            instructions_retired: 0,
            done: false,
            terminated: false,
        })
    }

    pub fn instructions_retired(&self) -> u64 {
        self.instructions_retired
    }

    pub fn paused(&self) -> bool {
        self.paused_breakpoint.is_some()
    }

    pub fn paused_position(&self) -> Option<&DebugPosition> {
        self.paused_breakpoint.as_ref()
    }

    pub fn pause_at(&mut self, position: DebugPosition) {
        self.skip_breakpoint_once = None;
        self.paused_breakpoint = Some(position);
    }

    pub fn resume_from_pause(&mut self) -> Option<DebugPosition> {
        let position = self.paused_breakpoint.take();
        self.skip_breakpoint_once = position.clone();
        position
    }

    pub fn clear_paused_position(&mut self) {
        self.paused_breakpoint = None;
        self.skip_breakpoint_once = None;
    }

    pub fn set_debug_target(&mut self, target: Handle) {
        self.debug_target = target;
    }

    pub fn terminal_error(&self) -> Option<&Error> {
        self.terminal_error.as_ref()
    }

    pub(crate) fn set_terminal_error(&mut self, error: Error) {
        self.terminal_error = Some(error);
    }

    pub fn last_line(&self) -> Option<u32> {
        self.last_line
    }

    fn next_line(
        &self,
        fallback: &CompiledProgram,
        context: Option<&ProgramContext<'_>>,
        meter: &Meter<'_>,
    ) -> Result<Option<u32>, Error> {
        if self.done || self.terminal_error.is_some() || self.foreign()? {
            return Ok(None);
        }
        let program = resolve_program(self.code.home(), fallback, context, meter.programs)?;
        let unit = Self::code_for(program, self.code)?;
        Ok(unit.statement_line(self.pc))
    }

    pub fn snapshot(
        &self,
        fallback: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<SnapshotInput, Error> {
        self.snapshot_with_context(fallback, None, meter)
    }

    pub(crate) fn snapshot_with_context(
        &self,
        fallback: &CompiledProgram,
        context: Option<&ProgramContext<'_>>,
        meter: &mut Meter<'_>,
    ) -> Result<SnapshotInput, Error> {
        let alive = self.session().state.borrow().alive;
        let state = if !alive || self.terminated {
            SnapshotState::Terminated
        } else if self.done {
            SnapshotState::Done
        } else if self.paused() {
            SnapshotState::Paused
        } else if self.waiting_input {
            SnapshotState::WaitingInput
        } else if self.host_call().is_some() {
            SnapshotState::WaitingHostCall
        } else if let Some(error) = &self.terminal_error {
            if error.kind == ErrorKind::ResourceExhausted {
                SnapshotState::ResourceExhausted
            } else {
                SnapshotState::Error
            }
        } else {
            SnapshotState::Ready
        };
        let foreign = self.foreign()?;
        let next_line = if !foreign
            && matches!(
                state,
                SnapshotState::Ready
                    | SnapshotState::WaitingInput
                    | SnapshotState::WaitingHostCall
                    | SnapshotState::Paused
            ) {
            self.next_line(fallback, context, meter)?
        } else {
            None
        };
        let mut locals = Vec::new();
        if !foreign {
            let program = resolve_program(self.code.home(), fallback, context, meter.programs)?;
            let unit = Self::code_for(program, self.code)?;
            let variables: Vec<(String, u32)> = unit
                .variables
                .iter()
                .zip(unit.variable_registers.iter())
                .map(|(name, register)| (name.clone(), *register))
                .collect();
            for (name, register) in variables {
                if name.starts_with('$') {
                    continue;
                }
                meter.work(1)?;
                let register_index = register as usize;
                let value = if self.done {
                    self.home()?.state.borrow().module.binding(register)
                } else if let Some(cell) = self.cells.get(register_index).copied() {
                    meter.cell(cell)?.value
                } else {
                    self.registers.get(register_index).copied().flatten()
                };
                if let Some(value) = value {
                    locals.push((name.clone(), value));
                }
            }
        }
        let stdout = self.stdout().bytes();
        for _ in 0..stdout.len() {
            meter.work(1)?;
        }
        let error = self.terminal_error.as_ref().map(|error| ErrorSnapshot {
            kind: error.kind,
            message: error.text().to_owned(),
            line: error.frames.last().and_then(|frame| frame.line),
            column: None,
            frames: error.frames.as_ref().clone(),
        });
        let account = self.session().state.borrow().account;
        Ok(SnapshotInput {
            state,
            last_line: self.last_line,
            next_line,
            locals,
            stdout: String::from_utf8(stdout)
                .map_err(|_| Error::internal("VM stdout is not valid UTF-8"))?,
            error,
            breakpoint: self.paused_breakpoint.clone(),
            work: meter.account_work(account)?,
        })
    }

    pub fn frame_depth(&self) -> u32 {
        self.frame_depth
    }

    pub(crate) fn reset_statement_drive(&mut self) {
        self.statement_drive = None;
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some() || self.unwinding.is_some()
    }

    pub(crate) fn take_delegated_vm(&mut self, target: Handle) -> Result<Box<VmRunJob>, Error> {
        if self.pending.is_none()
            && let Some(state) = self.output_writer.as_deref_mut()
            && let Some(call) = state.call.as_deref_mut()
        {
            return call.take_delegated_vm(target);
        }
        match &mut self.pending {
            Some(PendingOperation::Call(job)) => job.take_delegated_vm(target),
            Some(PendingOperation::Native(pending)) => pending.job.take_delegated_vm(target),
            _ => Err(Error::internal("VM delegation continuation is missing")),
        }
    }

    pub(crate) fn restore_delegated_vm(
        &mut self,
        child: &mut Option<Box<VmRunJob>>,
    ) -> Result<(), Error> {
        if self.pending.is_none()
            && let Some(state) = self.output_writer.as_deref_mut()
            && let Some(call) = state.call.as_deref_mut()
        {
            return call.restore_delegated_vm(child);
        }
        match &mut self.pending {
            Some(PendingOperation::Call(job)) => job.restore_delegated_vm(child),
            Some(PendingOperation::Native(pending)) => pending.job.restore_delegated_vm(child),
            _ => Err(Error::internal("VM restoration continuation is missing")),
        }
    }

    pub fn host_call(&self) -> Option<HostCallView> {
        if let Some(job) = self.drive_stack.last() {
            return job.host_call();
        }
        if let Some(state) = self.output_writer.as_deref()
            && let Some(call) = state.call.as_deref()
            && let Some(host_call) = call.host_call()
        {
            return Some(host_call);
        }
        match &self.pending {
            Some(PendingOperation::Call(job)) => job.host_call(),
            Some(PendingOperation::Native(pending)) => pending.job.host_call(),
            _ => None,
        }
    }

    pub fn complete_host_call(&mut self, call_id: u64, response: &[u8]) -> Result<(), Error> {
        if let Some(job) = self.drive_stack.last_mut() {
            return job.complete_host_call(call_id, response);
        }
        if self.pending.is_none()
            && let Some(state) = self.output_writer.as_deref_mut()
            && let Some(call) = state.call.as_deref_mut()
        {
            return call.complete_host_call(call_id, response);
        }
        match &mut self.pending {
            Some(PendingOperation::Call(job)) => job.complete_host_call(call_id, response),
            Some(PendingOperation::Native(pending)) => {
                pending.job.complete_host_call(call_id, response)
            }
            _ => Err(Error::new(
                crate::error::ErrorKind::RuntimeError,
                "no host call is pending",
            )),
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn is_terminated(&self) -> bool {
        self.terminated
    }

    pub fn terminate(&mut self) {
        self.terminated = true;
        self.waiting_input = false;
        self.clear_paused_position();
    }

    pub fn close_input(&mut self) {
        self.session().state.borrow_mut().input.close();
        self.waiting_input = false;
    }

    pub fn fail_input(&mut self, error: Error) -> Result<(), Error> {
        if !self.waiting_input {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM is not waiting for input",
            ));
        }
        self.waiting_input = false;
        self.host_io_error = Some(error);
        Ok(())
    }

    pub fn install_argv(&mut self, argv: Handle, meter: &mut Meter<'_>) -> Result<(), Error> {
        let code = self.session().state.borrow().code;
        let base_names = meter.programs.get(code)?.code.variables.clone();
        self.session()
            .state
            .borrow_mut()
            .module
            .install_named_binding(&base_names, "argv", Value::List(argv), meter)?;
        Ok(())
    }

    pub fn debug_target_handle(&self) -> Handle {
        self.debug_target
    }

    pub fn workspace_handle(&self) -> Option<Handle> {
        self.session().state.borrow().workspace
    }

    pub fn waiting_input(&self) -> bool {
        self.waiting_input
    }

    fn home(&self) -> Result<&HomeReference, Error> {
        self.home
            .as_ref()
            .ok_or_else(|| Error::internal("register VM home is missing"))
    }

    fn session(&self) -> &HomeReference {
        &self.session_home
    }

    fn trace_session_home(&self, visitor: &mut dyn FnMut(Handle)) {
        if self
            .home
            .as_ref()
            .is_some_and(|home| home.handle == self.session_home_handle())
        {
            return;
        }
        self.session_home.trace_handles(visitor);
    }

    pub fn home_handle(&self) -> Result<Handle, Error> {
        Ok(self.home()?.handle)
    }

    pub fn session_home_handle(&self) -> Handle {
        self.session().handle
    }

    pub fn feed_input(&mut self, value: &str) {
        self.session().state.borrow_mut().input.feed(value);
        self.waiting_input = false;
    }

    pub(crate) fn restore_input(&mut self, input: VirtualInput) {
        debug_assert!(!self.session().state.borrow().input.has_storage());
        if input.has_lines() {
            self.waiting_input = false;
        }
        self.session().state.borrow_mut().input = input;
    }

    pub(crate) fn take_input(&mut self) -> VirtualInput {
        std::mem::take(&mut self.session().state.borrow_mut().input)
    }

    pub fn stdout(&self) -> Ref<'_, VirtualStdout> {
        Ref::map(self.session().state.borrow(), |home| &home.stdout)
    }

    pub fn workspace(&self) -> Result<Handle, Error> {
        self.session()
            .state
            .borrow()
            .workspace
            .ok_or_else(|| Error::internal("register VM workspace is missing"))
    }

    pub(crate) fn take_workspace(&mut self) -> Option<Handle> {
        self.session().state.borrow_mut().workspace.take()
    }

    pub(crate) fn take_stdout(&mut self) -> VirtualStdout {
        std::mem::take(&mut self.session().state.borrow_mut().stdout)
    }

    pub(crate) fn restore_stdout(&mut self, stdout: VirtualStdout) {
        self.session().state.borrow_mut().stdout = stdout;
    }

    pub(crate) fn set_buffer_output(&mut self, buffer_output: bool) {
        self.session()
            .state
            .borrow_mut()
            .stdout
            .set_buffer_output(buffer_output);
    }

    pub(crate) fn install_output_writer(&mut self, writer: Option<crate::home::OutputWriter>) {
        self.session().state.borrow_mut().output_writer = writer;
    }

    pub(crate) fn install_addons(
        &mut self,
        addons: &mut MeteredVec<(Handle, Value)>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let prepare = {
            let home = self.session().state.borrow();
            home.addons.is_empty() && home.module.bindings().is_empty()
        };
        if prepare {
            let id = self
                .program
                .ok_or_else(|| Error::internal("VM program is missing"))?;
            let module = meter.with_program(id, |program, meter| {
                ModuleEnvironment::prepare_exec(None, program, meter)
            })?;
            self.session().state.borrow_mut().module = module;
        }
        let mut home = self.session().state.borrow_mut();
        home.addons = std::mem::take(addons);
        home.module_shared = true;
        Ok(())
    }

    pub(crate) fn install_exec_module(&mut self, module: ModuleEnvironment) -> Result<(), Error> {
        for (index, slot) in self.registers.iter_mut().enumerate() {
            if index >= module.bindings().len() {
                break;
            }
            *slot = module.binding(index as u32);
        }
        let mut home = self.home()?.state.borrow_mut();
        debug_assert_eq!(home.code, module.code());
        home.module = module;
        Ok(())
    }

    pub(crate) fn prepare_exec_module(
        &self,
        old_program: &CompiledProgram,
        program: &CompiledProgram,
        meter: &mut dyn crate::accounting::ScratchContext,
    ) -> Result<ModuleEnvironment, Error> {
        let home = self.session().state.borrow();
        let root = self.root_registers()?;
        ModuleEnvironment::prepare_exec(Some((old_program, &home.module, &root)), program, meter)
    }

    pub(crate) fn inherit_exec(
        &mut self,
        old: Option<&mut RegisterVm>,
        input: VirtualInput,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if let Some(old) = old {
            self.owned = old.owned.take();
            let old_home = old.session().clone();
            old.preserved_home = Some(old_home.handle);
            let prepared_home = self.home.take();
            let prepared_home =
                prepared_home.ok_or_else(|| Error::internal("prepared exec home is missing"))?;
            let code = prepared_home.state.borrow().code;
            let program = prepared_home.state.borrow().program;
            let module = std::mem::replace(
                &mut prepared_home.state.borrow_mut().module,
                ModuleEnvironment::new(code),
            );
            {
                let mut state = old_home.state.borrow_mut();
                debug_assert!(!state.input.has_storage());
                let old_workspace = state.workspace.take();
                debug_assert_eq!(old_workspace, Some(workspace));
                state.code = code;
                state.program = program;
                let mut previous = std::mem::replace(&mut state.module, module);
                previous.release_unused(meter);
                state.input = input;
                state.workspace = Some(workspace);
            }
            self.session_home = old_home.clone();
            self.home = Some(old_home);
            if meter.is_live(prepared_home.handle) {
                meter.release(prepared_home.handle)?;
            }
        } else {
            let mut home = self.home()?.state.borrow_mut();
            home.input = input;
            home.workspace = Some(workspace);
        }
        Ok(())
    }

    fn sync_dirty_home(
        &mut self,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if self.home_handle()? != self.session_home_handle() {
            return Ok(());
        }
        if !self.home()?.state.borrow().module_dirty {
            return Ok(());
        }
        for (index, name) in program.code.variables.iter().enumerate() {
            let value = self
                .home()?
                .state
                .borrow()
                .module
                .named_binding_metered(name, meter)?;
            self.root_registers_mut()[index] = value;
        }
        self.home()?.state.borrow_mut().module_dirty = false;
        Ok(())
    }

    fn root_registers(&self) -> Result<RootRegisters<'_>, Error> {
        if self.done {
            let home = self.home()?.state.borrow();
            if home.code == self.code.home() {
                return Ok(RootRegisters::Home(home));
            }
            return Ok(RootRegisters::Frame(&[]));
        }
        if matches!(self.code, FrameCode::Root(_)) {
            Ok(RootRegisters::Frame(&self.registers))
        } else {
            Ok(RootRegisters::Frame(
                self.root_frame
                    .as_deref()
                    .map(|frame| frame.registers.as_slice())
                    .unwrap_or(&[]),
            ))
        }
    }

    fn root_registers_mut(&mut self) -> &mut [Option<Value>] {
        if matches!(self.code, FrameCode::Root(_)) {
            &mut self.registers
        } else {
            self.root_frame
                .as_deref_mut()
                .map(|frame| frame.registers.as_mut_slice())
                .unwrap_or(&mut [])
        }
    }

    fn code_for(
        program: &CompiledProgram,
        code: FrameCode,
    ) -> Result<&crate::isa::CodeUnit, Error> {
        if program.identity() != code.home() {
            return Err(Error::internal("frame home program is unavailable"));
        }
        match code {
            FrameCode::Root(_) => program.code_unit(None),
            FrameCode::Function { definition, .. } => program.code_unit(Some(definition)),
        }
    }

    fn active_code<'a>(
        &self,
        program: &'a CompiledProgram,
    ) -> Result<&'a crate::isa::CodeUnit, Error> {
        Self::code_for(program, self.code)
    }

    fn gc_code_for<'a>(
        fallback: &'a CompiledProgram,
        code: FrameCode,
        programs: &'a ProgramStore,
    ) -> Result<&'a crate::isa::CodeUnit, Error> {
        let id = code.home();
        let program = if id == fallback.identity() {
            fallback
        } else {
            programs.get(id)?
        };
        Self::code_for(program, code)
    }

    fn push_frame(&mut self, mut frame: Frame, meter: &mut Meter<'_>) -> Result<(), Error> {
        let old_capacity = self.trace.capacity();
        if self.trace.try_reserve_exact(1).is_err() {
            return Err(Error::internal("call trace allocation failed"));
        }
        let additional =
            (self.trace.capacity() - old_capacity) as u64 * size_of::<TraceFrame>() as u64;
        if additional != 0 {
            let session_account = self.session().state.borrow().account;
            let mut session_route = meter.ledger.route(&[session_account])?;
            meter.swap_route(&mut session_route);
            let allocated = meter.allocate_scratch(additional);
            let pushed = allocated.and_then(|receipt| self.receipts.push(receipt, meter));
            meter.swap_route(&mut session_route);
            if let Err(error) = pushed {
                self.trace.shrink_to(old_capacity);
                return Err(error);
            }
        }
        let register_count = self.registers.len();
        let iterator_count = self.iterators.len();
        let mut caller = Frame {
            home: self.home.clone(),
            program: self.program,
            route: self.route.take(),
            foreign: self.trace.last().is_some_and(|frame| frame.foreign),
            display_name: self.trace.last().and_then(|frame| frame.display_name),
            code: self.code,
            registers: std::mem::take(&mut self.registers),
            pc: self.pc,
            iterators: std::mem::take(&mut self.iterators),
            cells: std::mem::take(&mut self.cells),
            errors: std::mem::take(&mut self.errors),
            finally_exit: self.finally_exit.take(),
            register_count,
            iterator_count,
            receipts: std::mem::take(&mut self.frame_receipts),
            continuation: self.continuation.take(),
            module_import: self.module_import.take(),
            return_contract: self.return_contract,
            caller: self.callers.take(),
        };
        frame.foreign = frame.home.as_ref().is_some_and(|home| {
            DiagnosticView::new(self.session_home_handle()).hides_definition(home.handle)
        });
        let home_account = frame
            .home
            .as_ref()
            .map(|home| home.state.borrow().account)
            .ok_or_else(|| Error::internal("call frame home is missing"))?;
        let mut route = meter.causal_route_with(home_account)?;
        std::mem::swap(&mut meter.route, &mut route);
        caller.route = Some(route);
        if self.root_frame.is_none() {
            caller.caller = None;
            self.root_frame = Some(Box::new(caller));
        } else {
            self.callers = Some(Box::new(caller));
        }
        self.route = Some(meter.route.clone());
        self.home = frame.home.take();
        self.program = frame.program;
        self.code = frame.code;
        self.registers = std::mem::take(&mut frame.registers);
        self.pc = frame.pc;
        self.iterators = std::mem::take(&mut frame.iterators);
        self.cells = std::mem::take(&mut frame.cells);
        self.errors = std::mem::take(&mut frame.errors);
        self.finally_exit = frame.finally_exit.take();
        self.frame_receipts = std::mem::take(&mut frame.receipts);
        self.continuation = frame.continuation.take();
        self.module_import = frame.module_import.take();
        self.return_contract = frame.return_contract;
        self.frame_depth += 1;
        self.trace.push(TraceFrame {
            code: self.code,
            pc: self.pc,
            foreign: frame.foreign,
            display_name: frame.display_name,
        });
        Ok(())
    }

    fn detach_active_frame(&mut self, meter: &mut Meter<'_>) -> Result<Frame, Error> {
        let register_count = self.registers.len();
        let iterator_count = self.iterators.len();
        let frame = Frame {
            home: self.home.clone(),
            program: self.program,
            route: self.route.take(),
            foreign: self.trace.last().is_some_and(|frame| frame.foreign),
            display_name: self.trace.last().and_then(|frame| frame.display_name),
            code: self.code,
            registers: std::mem::take(&mut self.registers),
            pc: self.pc,
            iterators: std::mem::take(&mut self.iterators),
            cells: std::mem::take(&mut self.cells),
            errors: std::mem::take(&mut self.errors),
            finally_exit: self.finally_exit.take(),
            register_count,
            iterator_count,
            receipts: std::mem::take(&mut self.frame_receipts),
            continuation: self.continuation.take(),
            module_import: self.module_import.take(),
            return_contract: self.return_contract,
            caller: None,
        };
        let mut caller = self
            .callers
            .take()
            .or_else(|| self.root_frame.take())
            .ok_or_else(|| Error::internal("caller frame is missing"))?;
        let route = caller
            .route
            .take()
            .ok_or_else(|| Error::internal("caller account route is missing"))?;
        meter.route = route.clone();
        self.route = Some(route);
        self.home = caller.home.take();
        self.program = caller.program;
        self.code = caller.code;
        self.registers = std::mem::take(&mut caller.registers);
        self.pc = caller.pc;
        self.iterators = std::mem::take(&mut caller.iterators);
        self.cells = std::mem::take(&mut caller.cells);
        self.errors = std::mem::take(&mut caller.errors);
        self.finally_exit = caller.finally_exit.take();
        self.frame_receipts = std::mem::take(&mut caller.receipts);
        self.continuation = caller.continuation.take();
        self.module_import = caller.module_import.take();
        self.return_contract = caller.return_contract;
        self.callers = caller.caller.take();
        self.frame_depth -= 1;
        self.trace.pop();
        Ok(frame)
    }

    fn begin_return(
        &mut self,
        payload: ReturnPayload,
        meter: &mut Meter<'_>,
    ) -> Result<FrameReturnJob, Error> {
        if self.continuation.is_none() {
            return Err(Error::internal("return used in the root frame"));
        }
        let frame = self.detach_active_frame(meter)?;
        Ok(FrameReturnJob::new(frame, payload))
    }

    pub fn register(&self, program: &CompiledProgram, name: &str) -> Option<Value> {
        match program.variable(name) {
            Some(index) => self
                .root_registers()
                .ok()?
                .get(index as usize)
                .copied()
                .flatten(),
            None => self
                .home
                .as_ref()?
                .state
                .borrow()
                .module
                .named_binding(name),
        }
    }

    pub(crate) fn gc_variable(
        &self,
        program: &CompiledProgram,
        programs: &ProgramStore,
        index: usize,
    ) -> Option<Option<Value>> {
        let mut remaining = index;
        let mut code = Self::gc_code_for(program, self.code, programs).ok()?;
        if self.done {
            if remaining < code.variable_registers.len() {
                let register = code.variable_registers[remaining];
                return Some(self.home.as_ref()?.state.borrow().module.binding(register));
            }
            return None;
        }
        if remaining < code.variable_registers.len() {
            let register = code.variable_registers[remaining] as usize;
            return self.registers.get(register).copied();
        }
        remaining -= code.variable_registers.len();
        let mut caller = self.callers.as_deref();
        while let Some(frame) = caller {
            code = Self::gc_code_for(program, frame.code, programs).ok()?;
            if remaining < code.variable_registers.len() {
                let register = code.variable_registers[remaining] as usize;
                return frame.registers.get(register).copied();
            }
            remaining -= code.variable_registers.len();
            caller = frame.caller.as_deref();
        }
        let root = self.root_frame.as_deref()?;
        let code = Self::gc_code_for(program, root.code, programs).ok()?;
        if remaining < code.variable_registers.len() {
            let register = code.variable_registers[remaining] as usize;
            return root.registers.get(register).copied();
        }
        None
    }

    fn frame_live_slot(
        code: &crate::isa::CodeUnit,
        registers: &[Option<Value>],
        pc: usize,
        index: usize,
    ) -> Option<(bool, Option<Value>)> {
        let value = *registers.get(index)?;
        let words = code.live_words as usize;
        if code.instructions.is_empty() {
            return Some((false, None));
        }
        let pc = pc.min(code.instructions.len() - 1);
        let live = words != 0
            && code.live_registers[pc * words + index / 64] & (1_u64 << (index % 64)) != 0;
        Some((live, if live { value } else { None }))
    }

    pub(crate) fn gc_live_slot(
        &self,
        program: &CompiledProgram,
        programs: &ProgramStore,
        index: usize,
    ) -> Option<(bool, Option<Value>)> {
        let mut remaining = index;
        let mut code = Self::gc_code_for(program, self.code, programs).ok()?;
        if self.done {
            return None;
        }
        if remaining < self.registers.len() {
            return Self::frame_live_slot(code, &self.registers, self.pc, remaining);
        }
        remaining -= self.registers.len();
        let mut caller = self.callers.as_deref();
        while let Some(frame) = caller {
            code = Self::gc_code_for(program, frame.code, programs).ok()?;
            if remaining < frame.registers.len() {
                return Self::frame_live_slot(code, &frame.registers, frame.pc, remaining);
            }
            remaining -= frame.registers.len();
            caller = frame.caller.as_deref();
        }
        let root = self.root_frame.as_deref()?;
        let code = Self::gc_code_for(program, root.code, programs).ok()?;
        if remaining < root.registers.len() {
            return Self::frame_live_slot(code, &root.registers, root.pc, remaining);
        }
        None
    }

    pub(crate) fn gc_module_binding(
        &self,
        programs: &ProgramStore,
        index: usize,
    ) -> Option<Option<Value>> {
        let home = self.home.as_ref()?.state.borrow();
        let code = self.code.home();
        match Self::is_home_module(&home, code, programs) {
            Ok(true) => home.module.gc_binding(index),
            Ok(false) => home
                .module(code)
                .and_then(|module| module.state.borrow().environment().gc_binding(index)),
            Err(_) => None,
        }
    }

    pub(crate) fn trace_for_program(
        &self,
        _program: &CompiledProgram,
        programs: &ProgramStore,
        visitor: &mut dyn FnMut(Handle),
    ) {
        self.home
            .as_ref()
            .map(|home| home.handle)
            .trace_handles(visitor);
        for value in self.registers.iter().flatten() {
            value.trace_handles(visitor);
        }
        if let Some(contract) = self.return_contract {
            contract.trace_handles(visitor);
        }
        self.module_import.trace_handles(visitor);
        for (handle, _) in &self.retired_imports {
            handle.trace_handles(visitor);
        }
        for handle in &self.cells {
            handle.trace_handles(visitor);
        }
        self.callers.trace_handles(visitor);
        self.root_frame.trace_handles(visitor);
        for task in self.drive_stack.iter() {
            task.trace_with(Some(programs), visitor);
        }
        self.finally_exit.trace_handles(visitor);
        self.unwinding.trace_handles(visitor);
        for frame in &self.trace {
            frame.trace_handles(visitor);
        }
        self.trace_gc_pending(programs, visitor);
    }

    pub(crate) fn trace_gc_pending(
        &self,
        programs: &ProgramStore,
        visitor: &mut dyn FnMut(Handle),
    ) {
        self.trace_session_home(visitor);
        self.output_writer.trace_handles(visitor);
        self.home
            .as_ref()
            .map(|home| home.handle)
            .trace_handles(visitor);
        if let Some(pending) = &self.pending {
            match pending {
                PendingOperation::Arithmetic(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Concat(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Compare(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Deep(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Contains(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Native(pending) => {
                    pending.job.trace_with_programs(programs, visitor);
                    for handle in &pending.created {
                        handle.trace_handles(visitor);
                    }
                }
                PendingOperation::Import(pending) => pending.job.trace_handles(visitor),
                PendingOperation::ModuleAttribute(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Numeric(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Sequence(pending) => pending.job.trace_handles(visitor),
                PendingOperation::FunctionBuild(pending) => pending.job.trace_handles(visitor),
                PendingOperation::SchemaBuild(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Attribute(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Contract(pending) => {
                    pending.job.trace_handles(visitor);
                    pending.value.trace_handles(visitor);
                }
                PendingOperation::Call(job) => {
                    job.trace_handles(visitor);
                    job.trace_native_with_programs(programs, visitor);
                }
                PendingOperation::FrameReturn(job) => job.trace_handles(visitor),
                PendingOperation::ListAppend(job) => job.trace_handles(visitor),
                PendingOperation::Index(pending) => pending.job.trace_handles(visitor),
                PendingOperation::DictAccess(pending) => pending.job.trace_handles(visitor),
                PendingOperation::DictBuild(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Iteration(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Unpack(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Print(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Raise(job) => job.trace_handles(visitor),
                PendingOperation::BareRaise(_) | PendingOperation::Capture(_) => {}
                PendingOperation::ExceptionRecord(pending) => pending.job.trace_handles(visitor),
            }
        }
        for value in self.registers.iter().flatten() {
            value.trace_handles(visitor);
        }
        for job in self.iterators.iter().flatten() {
            job.trace_handles(visitor);
        }
        if let Some(contract) = self.return_contract {
            contract.trace_handles(visitor);
        }
        self.module_import.trace_handles(visitor);
        for (handle, _) in &self.retired_imports {
            handle.trace_handles(visitor);
        }
        for handle in &self.cells {
            handle.trace_handles(visitor);
        }
        self.callers.trace_handles(visitor);
        self.root_frame.trace_handles(visitor);
        for task in self.drive_stack.iter() {
            task.trace_with(Some(programs), visitor);
        }
    }

    fn write_register_to(
        registers: &mut [Option<Value>],
        home: &std::rc::Rc<std::cell::RefCell<Home>>,
        frame: FrameCode,
        code: &crate::isa::CodeUnit,
        destination: u32,
        value: Value,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let shared = home.borrow().module_shared
            || !Self::is_home_module(&home.borrow(), frame.home(), meter.programs)?;
        if shared
            && matches!(frame, FrameCode::Root(_))
            && (destination as usize) < code.variable_registers.len()
        {
            let name = code
                .variables
                .get(destination as usize)
                .ok_or_else(|| Error::internal("module variable name is missing"))?;
            if !Self::set_named_global_binding(home, frame.home(), name, value, meter)? {
                return Err(Error::internal("module binding is missing"));
            }
        }
        let slot = registers
            .get_mut(destination as usize)
            .ok_or_else(|| Error::internal("destination register is out of bounds"))?;
        *slot = Some(value);
        Ok(())
    }

    fn append_import_frame(frame: &Frame, names: &mut Vec<String>) {
        let start = names.len();
        let mut current = Some(frame);
        while let Some(frame) = current {
            if let Some(job) = &frame.module_import {
                names.push(job.name().to_owned());
            }
            current = frame.caller.as_deref();
        }
        names[start..].reverse();
    }

    fn circular_import_chain(
        &self,
        name: &str,
        allow_loading: bool,
        meter: &mut Meter<'_>,
    ) -> Result<Option<String>, Error> {
        if allow_loading {
            return Ok(None);
        }
        let circular = self
            .home()?
            .state
            .borrow()
            .module_named(name)
            .is_some_and(|module| module.state.borrow().state() == ModuleLoadState::Loading);
        if !circular {
            return Ok(None);
        }
        let mut names = Vec::new();
        if let Some(frame) = self.root_frame.as_deref() {
            Self::append_import_frame(frame, &mut names);
        }
        if let Some(frame) = self.callers.as_deref() {
            Self::append_import_frame(frame, &mut names);
        }
        if let Some(job) = &self.module_import {
            names.push(job.name().to_owned());
        }
        names.push(name.to_owned());
        let mut chain = String::new();
        for name in names {
            meter.work(name.len() as u64 + 4)?;
            if !chain.is_empty() {
                chain.push_str(" -> ");
            }
            chain.push_str(&name);
        }
        Ok(Some(chain))
    }

    fn operand(&self, index: u32) -> Result<Value, Error> {
        self.registers
            .get(index as usize)
            .ok_or_else(|| Error::internal("source register is out of bounds"))?
            .ok_or_else(|| Error::name("undefined name at runtime"))
    }

    fn global_name(program: &CompiledProgram, register: u32) -> Result<&str, Error> {
        program
            .code
            .variables
            .get(register as usize)
            .map(String::as_str)
            .ok_or_else(|| Error::internal("global variable mapping is missing"))
    }

    fn current_global_register(
        current: &CompiledProgram,
        name: &str,
        meter: &mut Meter<'_>,
    ) -> Result<Option<u32>, Error> {
        for (index, candidate) in current.code.variables.iter().enumerate() {
            meter.work(1)?;
            if candidate == name {
                return current
                    .code
                    .variable_registers
                    .get(index)
                    .copied()
                    .map(Some)
                    .ok_or_else(|| Error::internal("global variable mapping is missing"));
            }
        }
        Ok(None)
    }

    fn foreign(&self) -> Result<bool, Error> {
        Ok(DiagnosticView::new(self.session_home_handle()).hides_definition(self.home_handle()?))
    }

    fn is_home_module(
        home: &Home,
        code: crate::module::CodeIdentity,
        programs: &ProgramStore,
    ) -> Result<bool, Error> {
        if home.code == code {
            return Ok(true);
        }
        if home.module(code).is_some() {
            return Ok(false);
        }
        if let Ok(program) = programs.get(code)
            && program.metadata().full_name().is_some()
        {
            return Ok(false);
        }
        Ok(true)
    }

    pub(crate) fn named_global_binding(
        home: &std::rc::Rc<std::cell::RefCell<Home>>,
        code: crate::module::CodeIdentity,
        name: &str,
        meter: &mut Meter<'_>,
    ) -> Result<Option<Value>, Error> {
        if Self::is_home_module(&home.borrow(), code, meter.programs)? {
            return home.borrow().module.named_binding_metered(name, meter);
        }
        let module = home
            .borrow()
            .module(code)
            .ok_or_else(|| Error::internal("global module environment is unavailable"))?;
        module
            .state
            .borrow()
            .environment()
            .named_binding_metered(name, meter)
    }

    pub(crate) fn set_named_global_binding(
        home: &std::rc::Rc<std::cell::RefCell<Home>>,
        code: crate::module::CodeIdentity,
        name: &str,
        value: Value,
        meter: &mut Meter<'_>,
    ) -> Result<bool, Error> {
        if Self::is_home_module(&home.borrow(), code, meter.programs)? {
            return home
                .borrow_mut()
                .module
                .set_named_binding(name, value, meter);
        }
        let module = home
            .borrow()
            .module(code)
            .ok_or_else(|| Error::internal("global module environment is unavailable"))?;
        module
            .state
            .borrow_mut()
            .environment_mut()
            .set_named_binding(name, value, meter)
    }

    fn store_home_global(
        &mut self,
        code: crate::module::CodeIdentity,
        name: &str,
        value: Value,
        dirty: bool,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let home = self.home()?.state.clone();
        if !Self::set_named_global_binding(&home, code, name, value, meter)? {
            return Err(Error::internal("persistent global binding is missing"));
        }
        if Self::is_home_module(&home.borrow(), code, meter.programs)? {
            home.borrow_mut().module_dirty |= dirty;
        }
        Ok(())
    }

    fn load_global(
        &self,
        current: &CompiledProgram,
        active: &CompiledProgram,
        source: u32,
        meter: &mut Meter<'_>,
    ) -> Result<Value, Error> {
        let shared = self.home()?.state.borrow().module_shared
            || !Self::is_home_module(
                &self.home()?.state.borrow(),
                active.identity(),
                meter.programs,
            )?;
        if shared && self.foreign()? {
            let name = Self::global_name(active, source)?;
            return Self::named_global_binding(
                &self.home()?.state,
                active.identity(),
                name,
                meter,
            )?
            .ok_or_else(|| Error::name("undefined global name at runtime"));
        }
        if !Self::is_home_module(
            &self.home()?.state.borrow(),
            active.identity(),
            meter.programs,
        )? && !matches!(self.code, FrameCode::Root(_))
        {
            let name = Self::global_name(active, source)?;
            return Self::named_global_binding(
                &self.home()?.state,
                active.identity(),
                name,
                meter,
            )?
            .ok_or_else(|| Error::name("undefined global name at runtime"));
        }
        if active.identity() == current.identity() {
            if let Some(value) = self
                .root_registers()?
                .get(source as usize)
                .copied()
                .flatten()
            {
                return Ok(value);
            }
            let name = Self::global_name(active, source)?;
            return Self::named_global_binding(
                &self.home()?.state,
                active.identity(),
                name,
                meter,
            )?
            .ok_or_else(|| Error::name("undefined global name at runtime"));
        }
        let name = Self::global_name(active, source)?;
        if self.done {
            return Self::named_global_binding(
                &self.home()?.state,
                active.identity(),
                name,
                meter,
            )?
            .ok_or_else(|| Error::name("undefined global name at runtime"));
        }
        if let Some(register) = Self::current_global_register(current, name, meter)?
            && let Some(value) = self
                .root_registers()?
                .get(register as usize)
                .copied()
                .flatten()
        {
            return Ok(value);
        }
        Self::named_global_binding(&self.home()?.state, active.identity(), name, meter)?
            .ok_or_else(|| Error::name("undefined global name at runtime"))
    }

    fn store_global(
        &mut self,
        current: &CompiledProgram,
        active: &CompiledProgram,
        target: u32,
        value: Value,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let shared = self.home()?.state.borrow().module_shared
            || !Self::is_home_module(
                &self.home()?.state.borrow(),
                active.identity(),
                meter.programs,
            )?;
        if shared && self.foreign()? {
            let name = Self::global_name(active, target)?;
            return self.store_home_global(active.identity(), name, value, true, meter);
        }
        if active.identity() == current.identity() {
            let slot = self
                .root_registers_mut()
                .get_mut(target as usize)
                .ok_or_else(|| Error::internal("global target register is out of bounds"))?;
            *slot = Some(value);
            if shared {
                let name = Self::global_name(active, target)?;
                self.store_home_global(active.identity(), name, value, false, meter)?;
            }
            return Ok(());
        }
        let name = Self::global_name(active, target)?;
        if !self.done
            && let Some(register) = Self::current_global_register(current, name, meter)?
        {
            let slot = self
                .root_registers_mut()
                .get_mut(register as usize)
                .ok_or_else(|| Error::internal("global target register is out of bounds"))?;
            *slot = Some(value);
            if shared {
                self.store_home_global(active.identity(), name, value, false, meter)?;
            }
            return Ok(());
        }
        if shared {
            return self.store_home_global(active.identity(), name, value, false, meter);
        }
        if Self::set_named_global_binding(
            &self.home()?.state,
            active.identity(),
            name,
            value,
            meter,
        )? {
            return Ok(());
        }
        Err(Error::internal("persistent global binding is missing"))
    }

    fn output_writer_boundary(&self) -> bool {
        self.output_writer
            .as_ref()
            .is_some_and(|state| state.depth == self.frame_depth)
    }

    fn emit_output(&self, text: Option<Handle>, meter: &mut Meter<'_>) -> Result<(), Error> {
        let bytes = match text {
            Some(handle) => {
                self.home()?.state.borrow_mut().stdout.take_output_event();
                meter.string(handle)?.bytes.clone()
            }
            None => self.home()?.state.borrow_mut().stdout.take_output_event(),
        };
        let text = String::from_utf8(bytes)
            .map_err(|_| Error::internal("output event is not valid UTF-8"))?;
        let account = self.home()?.state.borrow().account;
        let parent = meter.ledger.account(account)?.parent();
        let depth = meter.ledger.account(account)?.nesting_level();
        meter.heap.observation.push(crate::observation::HostEvent {
            sequence: 0,
            account_id: account,
            parent_id: parent,
            depth,
            handle: self.debug_target,
            data: crate::observation::HostEventData::Output { text },
        })?;
        Ok(())
    }

    fn start_output_writer(
        &mut self,
        text: Handle,
        continuation: CallContinuation,
        current: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let writer = self
            .home()?
            .state
            .borrow()
            .output_writer
            .ok_or_else(|| Error::internal("output writer configuration is missing"))?;
        let writer_home = meter.function(writer.function)?.home_ref.clone();
        let spec = FunctionCallSpec {
            caller_home: self.home_handle()?,
            session_home: self.session_home_handle(),
            continuation,
            diagnostic_label: None,
            operands_start: 0,
            operands_len: 1,
            depth: self.frame_depth + 1,
        };
        let call = match FunctionCallJob::new_output_writer(
            writer.function,
            text,
            spec,
            writer.host_io,
            current,
            context,
            meter,
        ) {
            Ok(call) => call,
            Err(error) => {
                meter.release(text)?;
                return Err(error);
            }
        };
        let receipt = match meter.allocate_scratch(size_of::<OutputWriterState>() as u64) {
            Ok(receipt) => receipt,
            Err(error) => {
                let aborted = call.abort(meter);
                let released = meter.release(text);
                aborted.and(released)?;
                return Err(error);
            }
        };
        if let Err(error) = own_handle(&mut self.owned, text, meter) {
            let aborted = call.abort(meter);
            let released = meter.release(text);
            meter.release_scratch(receipt);
            aborted.and(released)?;
            return Err(error);
        }
        if let Err(error) = meter.own_home_output_text(&writer_home, text) {
            disown_owned(&mut self.owned, text);
            let aborted = call.abort(meter);
            let released = meter.release(text);
            meter.release_scratch(receipt);
            aborted.and(released)?;
            return Err(error);
        }
        let disowned = disown_owned(&mut self.owned, text);
        debug_assert!(disowned);
        let state = Box::new(OutputWriterState {
            text,
            continuation,
            depth: self.frame_depth,
            call: Some(Box::new(call)),
            receipt: Some(receipt),
            previous: self.output_writer.take(),
        });
        self.output_writer = Some(state);
        Ok(())
    }

    fn finish_output_writer(
        &mut self,
        code: &crate::isa::CodeUnit,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let mut state = self
            .output_writer
            .take()
            .ok_or_else(|| Error::internal("output writer state is missing"))?;
        self.output_writer = state.previous.take();
        let continuation = state.continuation;
        state.abort(meter)?;
        self.complete_outcome(
            code,
            ReturnPayload::Value(Value::None),
            continuation,
            false,
            meter,
        )
    }

    fn abort_output_writer(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let mut state = self
            .output_writer
            .take()
            .ok_or_else(|| Error::internal("output writer state is missing"))?;
        self.output_writer = state.previous.take();
        state.abort(meter)
    }

    fn step_output_writer(
        &mut self,
        code: &crate::isa::CodeUnit,
        current: &CompiledProgram,
        active: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let completion = {
            let state = self
                .output_writer
                .as_deref_mut()
                .ok_or_else(|| Error::internal("output writer state is missing"))?;
            let call = state
                .call
                .as_deref_mut()
                .ok_or_else(|| Error::internal("output writer call is missing"))?;
            call.step_with(code, &self.registers, current, active, context, meter)?
        };
        match completion {
            Progress::Continue => Ok(()),
            Progress::Done(CallCompletion::Frame(prepared)) => {
                let state = self
                    .output_writer
                    .as_deref_mut()
                    .ok_or_else(|| Error::internal("output writer state is missing"))?;
                state.call = None;
                adopt_created(
                    &mut self.owned,
                    CreatedObjects {
                        handles: prepared.created,
                        receipt: None,
                    },
                    meter,
                )?;
                self.push_frame(*prepared.frame, meter)
            }
            Progress::Done(CallCompletion::Payload { created, .. }) => {
                let state = self
                    .output_writer
                    .as_deref_mut()
                    .ok_or_else(|| Error::internal("output writer state is missing"))?;
                state.call = None;
                adopt_created(
                    &mut self.owned,
                    CreatedObjects {
                        handles: created,
                        receipt: None,
                    },
                    meter,
                )?;
                self.finish_output_writer(code, meter)
            }
        }
    }

    fn start_numeric(
        &mut self,
        dst: u32,
        left: Value,
        right: Value,
        operation: NumericOperation,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let job = NumericJob::new(left, right, operation, meter)?;
        self.pending = Some(PendingOperation::Numeric(PendingNumeric { job, dst }));
        Ok(())
    }

    fn native_arguments(
        code: &crate::isa::CodeUnit,
        start: u32,
        len: u32,
    ) -> Result<&[u32], Error> {
        let end = start
            .checked_add(len)
            .ok_or_else(|| Error::internal("native argument range overflow"))?;
        code.native_arguments
            .get(start as usize..end as usize)
            .ok_or_else(|| Error::internal("native argument range is out of bounds"))
    }

    fn truthy(value: Value, meter: &Meter<'_>) -> Result<bool, Error> {
        match value {
            Value::None => Ok(false),
            Value::Bool(value) => Ok(value),
            Value::BigInt(handle) => Ok(!meter.bigint(handle)?.is_zero()),
            Value::Float(bits) => Ok(!crate::float::is_zero(bits)),
            Value::String(handle) => Ok(!meter.string(handle)?.is_empty()),
            Value::List(handle) | Value::Tuple(handle) => {
                Ok(!meter.sequence(handle)?.elements.is_empty())
            }
            Value::Dict(handle) => Ok(!meter.dict(handle)?.is_empty()),
            Value::Function(_)
            | Value::Schema(_)
            | Value::Record(_)
            | Value::Module(_)
            | Value::Vm(_)
            | Value::Vfs(_) => Ok(true),
        }
    }

    fn frame_statement_line(
        code: FrameCode,
        pc: usize,
        fallback: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &Meter<'_>,
    ) -> Result<Option<u32>, Error> {
        let root = code.home();
        let program = if root == fallback.identity() {
            fallback
        } else if let Some(program) = context.get(root) {
            program
        } else {
            meter.programs.get(root)?
        };
        let unit = Self::code_for(program, code)?;
        Ok(unit.statement_line(pc))
    }

    fn capture_frame(
        error: &mut Error,
        frame: &TraceFrame,
        fallback: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        meter.work(1)?;
        let code = frame.code;
        let root = code.home();
        let program = if root == fallback.identity() {
            fallback
        } else if let Some(program) = context.get(root) {
            program
        } else {
            meter.programs.get(root)?
        };
        if program.identity() != code.home() {
            return Err(Error::internal("frame home program is unavailable"));
        }
        let unit = match code {
            FrameCode::Root(_) => program.code_unit(None)?,
            FrameCode::Function {
                definition: index, ..
            } => program.code_unit(Some(index))?,
        };
        let function = if frame.foreign {
            match frame.display_name {
                Some(name) => String::from_utf8_lossy(&meter.string(name)?.bytes).into_owned(),
                None => "function".to_owned(),
            }
        } else {
            match code {
                FrameCode::Root(_) => "<module>".to_owned(),
                FrameCode::Function {
                    definition: index, ..
                } => program.function_definition(index)?.name.clone(),
            }
        };
        let line = if frame.foreign {
            None
        } else {
            unit.source_lines
                .get(frame.pc)
                .copied()
                .and_then(|line| (line != 0).then_some(line))
        };
        let filename = (!frame.foreign).then(|| program.metadata().logical_path().to_owned());
        let source = (!frame.foreign).then_some(root);
        std::rc::Rc::make_mut(&mut error.frames).push(ErrorFrame {
            function,
            line,
            filename,
            source,
        });
        Ok(())
    }

    fn advance_capture(
        &mut self,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let Some(PendingOperation::Capture(mut capture)) = self.pending.take() else {
            return Err(Error::internal("error capture state is missing"));
        };
        let frame = if let Some(frame) = self.trace.get(capture.index).copied() {
            capture.index += 1;
            Some(frame)
        } else {
            capture.return_frame.take()
        };
        if let Some(frame) = frame {
            if let Err(capture_error) =
                Self::capture_frame(&mut capture.error, &frame, program, context, meter)
            {
                if capture.terminal {
                    capture.error.frames = std::rc::Rc::new(Vec::new());
                    return Err(capture.error);
                }
                return Err(capture_error);
            }
            self.pending = Some(PendingOperation::Capture(capture));
            return Ok(());
        }
        let mut error = capture.error;
        error.trace_captured = true;
        if capture.terminal {
            return Err(error);
        }
        self.unwinding = Some(UnwindJob::new(UnwindReason::Error(error)));
        Ok(())
    }

    fn abort_pending(
        &mut self,
        pending: PendingOperation,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        match pending {
            PendingOperation::Arithmetic(pending) => pending.job.abort(meter)?,
            PendingOperation::Concat(pending) => pending.job.abort(meter)?,
            PendingOperation::Compare(_) => {}
            PendingOperation::Deep(pending) => pending.job.abort(meter)?,
            PendingOperation::Contains(pending) => pending.job.abort(meter)?,
            PendingOperation::Native(mut pending) => {
                let result = pending.job.abort(meter);
                let cleanup = (|| {
                    for handle in pending.created.drain(..) {
                        meter.release(handle)?;
                    }
                    Ok(())
                })();
                with_cleanup(result, cleanup)?;
            }
            PendingOperation::Import(mut pending) => {
                pending.job.abort(meter)?;
                for retired in pending.job.take_retired() {
                    let receipt = meter.allocate_scratch(size_of::<(
                        Option<Handle>,
                        Option<crate::program::ProgramId>,
                    )>() as u64)?;
                    self.receipts.push(receipt, meter)?;
                    self.retired_imports.push(retired);
                }
            }
            PendingOperation::ModuleAttribute(_) => {}
            PendingOperation::Numeric(_) => {}
            PendingOperation::Sequence(pending) => pending.job.abort(meter)?,
            PendingOperation::FunctionBuild(pending) => pending.job.abort(meter)?,
            PendingOperation::SchemaBuild(pending) => pending.job.abort(meter)?,
            PendingOperation::Attribute(pending) => pending.job.abort(meter)?,
            PendingOperation::Contract(pending) => pending.job.abort(meter),
            PendingOperation::Call(job) => job.abort(meter)?,
            PendingOperation::FrameReturn(job) => job.abort(meter)?,
            PendingOperation::ListAppend(job) => job.abort(meter)?,
            PendingOperation::Index(_) => {}
            PendingOperation::DictAccess(pending) => pending.job.abort(meter)?,
            PendingOperation::DictBuild(pending) => pending.job.abort(meter)?,
            PendingOperation::Iteration(pending) => pending.job.abort(meter)?,
            PendingOperation::Unpack(pending) => pending.job.abort(meter)?,
            PendingOperation::Print(pending) => pending.job.abort(meter)?,
            PendingOperation::Raise(_)
            | PendingOperation::BareRaise(_)
            | PendingOperation::Capture(_) => {}
            PendingOperation::ExceptionRecord(pending) => pending.job.abort(meter)?,
        }
        Ok(())
    }

    fn handle_runtime_error(
        &mut self,
        error: Error,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        let foreign = self.trace.last().is_some_and(|frame| frame.foreign);
        let mut error = error;
        if foreign {
            error.hide_definition_location();
        }
        let error = if error.kind == ErrorKind::ImportError && foreign {
            Error::new(ErrorKind::ImportError, "module import failed")
        } else {
            error
        };
        let own_resource = error.kind == ErrorKind::ResourceExhausted
            && error
                .account
                .is_none_or(|account| meter.route.accounts.contains(&account));
        if own_resource {
            return Err(error);
        }
        let terminal = !error.kind.is_catchable();
        let return_frame = match &self.pending {
            Some(PendingOperation::FrameReturn(job)) => {
                let frame = job.frame();
                Some(TraceFrame {
                    code: frame.code,
                    pc: frame.pc,
                    foreign: frame.foreign,
                    display_name: frame.display_name,
                })
            }
            _ => None,
        };
        if let Some(pending) = self.pending.take()
            && let Err(abort_error) = self.abort_pending(pending, meter)
        {
            if terminal {
                return Err(error);
            }
            return Err(abort_error);
        }
        if error.trace_captured {
            if terminal {
                return Err(error);
            }
            self.unwinding = Some(UnwindJob::new(UnwindReason::Error(error)));
        } else {
            self.pending = Some(PendingOperation::Capture(PendingCapture {
                error,
                index: 0,
                return_frame,
                terminal,
            }));
        }
        Ok(Progress::Continue)
    }

    fn advance_unwind(
        &mut self,
        mut job: UnwindJob,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Option<Error>, Error> {
        if let Some(discard) = &mut job.discard {
            let progress = discard.step_with(program, context, meter);
            match progress {
                Ok(Progress::Done(ReturnPayload::Vacuum)) => {
                    job.discard = None;
                    job.next_handler = 0;
                    job.best = None;
                }
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(ReturnPayload::Value(_))) => {
                    self.unwinding = Some(job);
                    return Err(Error::internal("frame discard returned a value"));
                }
                Err(error) => {
                    self.unwinding = Some(job);
                    return Err(error);
                }
            }
            self.unwinding = Some(job);
            return Ok(None);
        }
        if self.output_writer_boundary() {
            self.abort_output_writer(meter)?;
        }
        let code = self.active_code(program)?;
        if let Some(handler) = code.handlers.get(job.next_handler).copied() {
            meter.work(1)?;
            job.next_handler += 1;
            let applies = handler.start as usize <= self.pc
                && self.pc < handler.end as usize
                && match &job.reason {
                    UnwindReason::Error(error) => match handler.filter {
                        ExceptionFilter::Any => true,
                        ExceptionFilter::Kind(kind) => kind == error.kind,
                    },
                    UnwindReason::Exit(ExitReason::Continue(target)) => {
                        handler.finally && !(handler.start <= *target && *target < handler.end)
                    }
                    UnwindReason::Exit(_) => handler.finally,
                };
            if applies {
                let width = handler.end - handler.start;
                let replace = job.best.is_none_or(|best| {
                    let current = code.handlers[best];
                    width < current.end - current.start
                });
                if replace {
                    job.best = Some(job.next_handler - 1);
                }
            }
            self.unwinding = Some(job);
            return Ok(None);
        }
        if let Some(best) = job.best {
            let handler = code.handlers[best];
            self.pc = handler.target as usize;
            match job.reason {
                UnwindReason::Error(error) => {
                    let slot = self
                        .errors
                        .get_mut(handler.error_slot as usize)
                        .ok_or_else(|| Error::internal("exception slot is out of bounds"))?;
                    *slot = Some(error.clone());
                    if handler.finally {
                        self.finally_exit = Some(FinallyExit::Error(error));
                    }
                }
                UnwindReason::Exit(reason) => {
                    self.finally_body = Some((handler.start, handler.end));
                    self.finally_exit = Some(FinallyExit::Exit(reason));
                }
            }
            return Ok(None);
        }
        match job.reason {
            UnwindReason::Error(error) => {
                if matches!(self.code, FrameCode::Root(_)) {
                    if self.module_import.is_some() {
                        let mut pending = self.module_import.take().ok_or_else(|| {
                            Error::internal("module import pending state is corrupted")
                        })?;
                        pending.abort(meter)?;
                        for (handle, program) in pending.take_retired() {
                            let receipt = meter.allocate_scratch(size_of::<(
                                Option<Handle>,
                                Option<crate::program::ProgramId>,
                            )>()
                                as u64)?;
                            self.receipts.push(receipt, meter)?;
                            self.retired_imports.push((handle, program));
                        }
                        let frame = self.detach_active_frame(meter)?;
                        job.reason = UnwindReason::Error(error);
                        job.discard = Some(FrameReturnJob::discard(frame));
                        job.next_handler = 0;
                        job.best = None;
                        self.unwinding = Some(job);
                        return Ok(None);
                    }
                    return Ok(Some(error));
                }
                let frame = self.detach_active_frame(meter)?;
                job.reason = UnwindReason::Error(error);
                job.discard = Some(FrameReturnJob::discard(frame));
                job.next_handler = 0;
                job.best = None;
                self.unwinding = Some(job);
            }
            UnwindReason::Exit(ExitReason::Return(payload)) => {
                let pending = self.begin_return(payload, meter)?;
                self.pending = Some(PendingOperation::FrameReturn(pending));
            }
            UnwindReason::Exit(ExitReason::Break(target))
            | UnwindReason::Exit(ExitReason::Continue(target)) => {
                self.pc = target as usize;
            }
        }
        Ok(None)
    }

    fn complete_outcome(
        &mut self,
        code: &crate::isa::CodeUnit,
        outcome: ReturnPayload,
        continuation: CallContinuation,
        owns_value: bool,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let home = std::rc::Rc::clone(&self.home()?.state);
        let next = match outcome {
            ReturnPayload::Value(value) => {
                Self::write_register_to(
                    &mut self.registers,
                    &home,
                    self.code,
                    code,
                    continuation.on_value.destination,
                    value,
                    meter,
                )?;
                if owns_value && let Some(handle) = value.as_handle() {
                    own_handle(&mut self.owned, handle, meter)?;
                }
                continuation.on_value.next
            }
            ReturnPayload::Vacuum => match continuation.on_vacuum {
                VacuumAction::MaterializeNone => {
                    Self::write_register_to(
                        &mut self.registers,
                        &home,
                        self.code,
                        code,
                        continuation.on_value.destination,
                        Value::None,
                        meter,
                    )?;
                    continuation.on_value.next
                }
                VacuumAction::Branch { next } => next,
            },
        } as usize;
        if next >= code.instructions.len() {
            return Err(Error::internal("continuation target is out of bounds"));
        }
        self.pc = next;
        self.instructions_retired += 1;
        Ok(())
    }

    fn settle_call(
        &mut self,
        code: &crate::isa::CodeUnit,
        outcome: ReturnPayload,
        continuation: CallContinuation,
        created: CreatedObjects,
        additional: Option<CreatedObjects>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let result_handle = match outcome {
            ReturnPayload::Value(value) => value.as_handle(),
            ReturnPayload::Vacuum => None,
        };
        let owns_value = result_handle.is_some();
        if !created.handles.is_empty() || created.receipt.is_some() {
            adopt_created(&mut self.owned, created, meter)?;
        }
        if let Some(additional) = additional
            && (!additional.handles.is_empty() || additional.receipt.is_some())
        {
            adopt_created(&mut self.owned, additional, meter)?;
        }
        self.complete_outcome(code, outcome, continuation, owns_value, meter)
    }

    pub fn step(
        &mut self,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        self.step_with_context(program, None, meter)
    }

    pub fn step_instruction_debug_with_context(
        &mut self,
        program: &CompiledProgram,
        parent: Option<&ProgramContext<'_>>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.done || self.paused() || self.waiting_input || self.terminal_error.is_some() {
            return Ok(Progress::Done(()));
        }
        let before = self.instructions_retired;
        while self.instructions_retired == before
            && !self.done
            && !self.paused()
            && !self.waiting_input
            && self.terminal_error.is_none()
        {
            self.step_with_context(program, parent, meter)?;
            if meter.vm_delegate().is_some() || self.host_call().is_some() {
                return Ok(Progress::Continue);
            }
        }
        Ok(Progress::Done(()))
    }

    fn at_statement_start(
        &self,
        fallback: &CompiledProgram,
        context: Option<&ProgramContext<'_>>,
        meter: &Meter<'_>,
    ) -> Result<bool, Error> {
        if self.pending.is_some() || self.unwinding.is_some() {
            return Ok(false);
        }
        let program = resolve_program(self.code.home(), fallback, context, meter.programs)?;
        Ok(Self::code_for(program, self.code)?.is_statement_start(self.pc))
    }

    pub fn step_statement_debug_with_context(
        &mut self,
        program: &CompiledProgram,
        parent: Option<&ProgramContext<'_>>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.done || self.paused() || self.waiting_input || self.terminal_error.is_some() {
            self.statement_drive = None;
            return Ok(Progress::Done(()));
        }
        let caller = ProgramContext::new(program, parent);
        let mut state = self.statement_drive.unwrap_or(StatementDriveState {
            start_depth: self.frame_depth,
            executed: false,
        });
        loop {
            if state.executed
                && self.frame_depth <= state.start_depth
                && self.at_statement_start(program, Some(&caller), meter)?
            {
                self.statement_drive = None;
                return Ok(Progress::Done(()));
            }
            if self.done || self.paused() || self.waiting_input || self.terminal_error.is_some() {
                self.statement_drive = None;
                return Ok(Progress::Done(()));
            }
            let before = self.instructions_retired;
            self.step_with_context(program, parent, meter)?;
            state.executed |= self.instructions_retired > before;
            if meter.vm_delegate().is_some() || self.host_call().is_some() {
                self.statement_drive = Some(state);
                return Ok(Progress::Continue);
            }
        }
    }

    fn release_retired_imports(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self
            .unwinding
            .as_ref()
            .is_some_and(|job| job.discard.is_some())
        {
            return Ok(());
        }
        for (handle, program) in self.retired_imports.drain(..) {
            if let Some(handle) = handle {
                meter.release(handle)?;
            }
            if let Some(program) = program {
                meter.dispose_program(program)?;
            }
        }
        Ok(())
    }

    pub(crate) fn step_with_context(
        &mut self,
        program: &CompiledProgram,
        parent: Option<&ProgramContext<'_>>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if meter.vm_drive_active() {
            return self.step_slice_with_context(program, parent, meter);
        }
        meter.enter_vm_drive();
        let result = self.drive_with_context(program, parent, meter);
        meter.exit_vm_drive();
        if let Err(error) = &result {
            self.terminal_error = Some(error.clone());
        }
        result
    }

    fn drive_with_context(
        &mut self,
        program: &CompiledProgram,
        parent: Option<&ProgramContext<'_>>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        let caller = ProgramContext::new(program, parent);
        loop {
            if self.drive_stack.is_empty() {
                let progress = self.step_slice_with_context(program, parent, meter);
                let Some(target) = meter.take_vm_delegate() else {
                    return progress;
                };
                match progress {
                    Ok(Progress::Continue) => {}
                    Ok(Progress::Done(())) => {
                        return Err(Error::internal(
                            "VM delegation accompanied a terminal result",
                        ));
                    }
                    Err(error) => return Err(error),
                }
                self.drive_stack.try_reserve(1, meter)?;
                let child = self.take_delegated_vm(target)?;
                self.drive_stack.push_reserved(child);
                continue;
            }

            let progress = {
                let current = self
                    .drive_stack
                    .last_mut()
                    .ok_or_else(|| Error::internal("VM drive stack is empty"))?;
                current.step(&caller, meter)
            };
            let delegated = meter.take_vm_delegate();
            let result = match progress {
                Ok(Progress::Continue) => {
                    let Some(target) = delegated else {
                        return Ok(Progress::Continue);
                    };
                    self.drive_stack.try_reserve(1, meter)?;
                    let child = self
                        .drive_stack
                        .last_mut()
                        .ok_or_else(|| Error::internal("VM parent task is missing"))?
                        .take_delegated_vm(target)?;
                    self.drive_stack.push_reserved(child);
                    continue;
                }
                Ok(Progress::Done(value)) => {
                    if delegated.is_some() {
                        return Err(Error::internal(
                            "VM delegation accompanied a terminal result",
                        ));
                    }
                    Ok(value)
                }
                Err(error) => Err(error),
            };
            let mut child = self.drive_stack.pop();
            child
                .as_mut()
                .ok_or_else(|| Error::internal("completed VM task is missing"))?
                .set_completion(result);
            let restored = if let Some(parent) = self.drive_stack.last_mut() {
                parent.restore_delegated_vm(&mut child)
            } else {
                self.restore_delegated_vm(&mut child)
            };
            if let Err(error) = restored {
                if let Some(child) = child {
                    self.drive_stack.push_reserved(child);
                }
                return Err(error);
            }
        }
    }

    fn step_slice_with_context(
        &mut self,
        program: &CompiledProgram,
        parent: Option<&ProgramContext<'_>>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        let caller = ProgramContext::new(program, parent);
        let current_id = self.program.unwrap_or_else(|| program.identity());
        let active_id = self.code.home();
        let current = if current_id == program.identity() {
            Some(program)
        } else {
            caller.get(current_id)
        };
        match current {
            Some(current) => {
                self.step_slice_with_current(program, &caller, current, active_id, meter)
            }
            None => meter.with_program(current_id, |current, meter| {
                self.step_slice_with_current(program, &caller, current, active_id, meter)
            }),
        }
    }

    fn step_slice_with_current(
        &mut self,
        program: &CompiledProgram,
        caller: &ProgramContext<'_>,
        current: &CompiledProgram,
        active_id: ProgramId,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        let active = if active_id == current.identity() {
            Some(current)
        } else if active_id == program.identity() {
            Some(program)
        } else {
            caller.get(active_id)
        };
        match active {
            Some(active) => self.step_slice_resolved(current, active, caller, meter),
            None => meter.with_program(active_id, |active, meter| {
                self.step_slice_resolved(current, active, caller, meter)
            }),
        }
    }

    fn step_slice_resolved(
        &mut self,
        current: &CompiledProgram,
        active: &CompiledProgram,
        caller: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        let current_context = ProgramContext::new(current, Some(caller));
        let context = ProgramContext::new(active, Some(&current_context));
        let result = self.step_resolved(current, active, &context, meter);
        let release_result = self.release_retired_imports(meter);
        let result = with_cleanup(result, release_result);
        if let Err(error) = &result {
            self.terminal_error = Some(error.clone());
        }
        result
    }

    fn check_debug_breakpoint(
        &mut self,
        active: &CompiledProgram,
        meter: &Meter<'_>,
    ) -> Result<bool, Error> {
        if self.pending.is_some() || self.unwinding.is_some() || self.foreign()? {
            return Ok(false);
        }
        let unit = self.active_code(active)?;
        if !unit.is_statement_start(self.pc) {
            return Ok(false);
        }
        let Some(line) = unit.statement_line(self.pc) else {
            return Ok(false);
        };
        let main = self.home()?.state.borrow().program;
        let skipped = self.skip_breakpoint_once.take();
        let Some(position) = meter.debug_hit(
            self.debug_target,
            main,
            active.identity(),
            active.metadata().logical_path(),
            line,
        ) else {
            return Ok(false);
        };
        if skipped == Some(position.clone()) {
            return Ok(false);
        }
        self.pause_at(position);
        Ok(true)
    }

    fn step_resolved(
        &mut self,
        current: &CompiledProgram,
        active: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.done {
            return Ok(Progress::Done(()));
        }
        if self.paused() {
            return Ok(Progress::Continue);
        }
        if !self.home()?.state.borrow().alive {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM home has been disposed",
            ));
        }
        self.sync_dirty_home(current, meter)?;
        if let Some(error) = self.host_io_error.take() {
            return self.handle_runtime_error(error, meter);
        }
        let foreign = self.trace.last().is_some_and(|frame| frame.foreign);
        let display_name = self.trace.last().and_then(|frame| frame.display_name);
        if let Some(frame) = self.trace.last_mut() {
            *frame = TraceFrame {
                code: self.code,
                pc: self.pc,
                foreign,
                display_name,
            };
        }
        if self.check_debug_breakpoint(active, meter)? {
            return Ok(Progress::Continue);
        }
        if let Some(job) = self.unwinding.take() {
            return match self.advance_unwind(job, active, context, meter) {
                Ok(Some(error)) => Err(error),
                Ok(None) => Ok(Progress::Continue),
                Err(error) => self.handle_runtime_error(error, meter),
            };
        }
        let previous_code = self.code;
        let previous_pc = self.pc;
        let previous_retired = self.instructions_retired;
        let result = match self.step_instruction(current, active, context, meter) {
            Err(error) => self.handle_runtime_error(error, meter),
            result => result,
        };
        if self.instructions_retired > previous_retired
            && !foreign
            && let Some(line) =
                Self::frame_statement_line(previous_code, previous_pc, active, context, meter)?
        {
            self.last_line = Some(line);
        }
        result
    }

    fn step_instruction(
        &mut self,
        current: &CompiledProgram,
        active: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.done {
            return Ok(Progress::Done(()));
        }
        let code = self.active_code(active)?;
        if active.identity() != self.code.home() {
            return Err(Error::internal("frame home program is unavailable"));
        }
        let active_program = active;
        let workspace = self.home()?.state.borrow().workspace;
        let home = std::rc::Rc::clone(&self.home()?.state);
        macro_rules! write_register {
            ($destination:expr, $value:expr) => {
                Self::write_register_to(
                    &mut self.registers,
                    &home,
                    self.code,
                    code,
                    $destination,
                    $value,
                    meter,
                )?
            };
        }
        if self.pending.is_none() && self.output_writer_boundary() {
            self.step_output_writer(code, current, active_program, context, meter)?;
            return Ok(Progress::Continue);
        }
        let prepare_native = matches!(
            self.pending.as_ref(),
            Some(PendingOperation::Call(job)) if job.needs_native_home()
        );
        if prepare_native {
            let Some(PendingOperation::Call(mut job)) = self.pending.take() else {
                return Err(Error::internal(
                    "expanded native pending state is corrupted",
                ));
            };
            let continuation = job.continuation();
            let prepared = (|| {
                let calling_home = self.home()?.clone();
                let root = self.root_registers()?;
                job.prepare_expanded_native(&calling_home, current, &root, meter)?;
                drop(root);
                job.take_expanded_native()
            })();
            match prepared {
                Ok((native, created)) => {
                    self.pending = Some(PendingOperation::Native(PendingNative {
                        job: native,
                        continuation,
                        created,
                    }));
                    return Ok(Progress::Continue);
                }
                Err(error) => return with_cleanup(Err(error), job.abort(meter)),
            }
        }
        if let Some(pending) = &mut self.pending {
            match pending {
                PendingOperation::Arithmetic(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(handle) => {
                        let dst = pending.dst;
                        write_register!(dst, Value::BigInt(handle));
                        own_handle(&mut self.owned, handle, meter)?;
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Concat(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(handle) => {
                        write_register!(pending.dst, Value::String(handle));
                        own_handle(&mut self.owned, handle, meter)?;
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Compare(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(value) => {
                        write_register!(pending.dst, Value::Bool(value));
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Deep(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(equal) => {
                        self.registers[pending.dst as usize] =
                            Some(Value::Bool(pending.op.equality(equal)));
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Contains(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(result) => {
                        write_register!(
                            pending.dst,
                            Value::Bool(if pending.negated { !result } else { result })
                        );
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Native(pending) => {
                    if pending.job.takes_workspace() {
                        reserve_owned(&mut self.owned, 1, meter)?;
                    }
                    let mut input = std::mem::take(&mut home.borrow_mut().input);
                    let previous_workspace_owner =
                        meter.workspace_owner.replace(home.borrow().account);
                    let progress = pending.job.step_with_context(
                        active_program,
                        context,
                        &mut input,
                        workspace,
                        meter,
                    );
                    meter.workspace_owner = previous_workspace_owner;
                    home.borrow_mut().input = input;
                    let progress = progress?;
                    if pending.job.waiting_input() {
                        if self.output_writer.is_some() {
                            self.waiting_input = false;
                            return Err(Error::new(
                                ErrorKind::RuntimeError,
                                "output writer cannot wait for input",
                            ));
                        }
                        self.waiting_input = true;
                        return Ok(Progress::Continue);
                    }
                    match progress {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(outcome) => {
                            let continuation = pending.continuation;
                            let created = CreatedObjects {
                                handles: std::mem::take(&mut pending.created),
                                receipt: None,
                            };
                            let additional = pending.job.take_created();
                            self.pending = None;
                            self.settle_call(
                                code,
                                outcome,
                                continuation,
                                created,
                                additional,
                                meter,
                            )?;
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::Import(pending) => match pending.job.step(meter)? {
                    crate::import::ModuleImportProgress::Continue => {
                        return Ok(Progress::Continue);
                    }
                    crate::import::ModuleImportProgress::Running => {}
                    crate::import::ModuleImportProgress::Frame(frame) => {
                        if let Err(error) = meter.check_frames(self.frame_depth + 1) {
                            frame.abort(meter)?;
                            return Err(error);
                        }
                        let Some(PendingOperation::Import(pending)) = self.pending.take() else {
                            return Err(Error::internal(
                                "module import pending state is corrupted",
                            ));
                        };
                        let mut frame = frame;
                        frame.module_import = Some(Box::new(pending.job));
                        self.push_frame(*frame, meter)?;
                        return Ok(Progress::Continue);
                    }
                    crate::import::ModuleImportProgress::Done(value) => {
                        let continuation = pending.job.continuation();
                        self.pending = None;
                        self.complete_outcome(
                            code,
                            ReturnPayload::Value(value),
                            continuation,
                            false,
                            meter,
                        )?;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::ModuleAttribute(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(value) => {
                        write_register!(pending.dst, value);
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Iteration(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(outcome) => {
                        let continuation = pending.continuation;
                        let iterator = pending.iterator;
                        let created = pending.job.take_created();
                        let job = match self.pending.take() {
                            Some(PendingOperation::Iteration(pending)) => pending.job,
                            _ => {
                                return Err(Error::internal(
                                    "iteration pending state is corrupted",
                                ));
                            }
                        };
                        if matches!(outcome, ReturnPayload::Value(_)) {
                            let slot = self
                                .iterators
                                .get_mut(iterator)
                                .ok_or_else(|| Error::internal("iterator slot is out of bounds"))?;
                            *slot = Some(job);
                        } else {
                            job.abort(meter)?;
                        }
                        self.complete_outcome(
                            code,
                            outcome,
                            continuation,
                            created.is_some(),
                            meter,
                        )?;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Unpack(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(outcome) => {
                        let continuation_error = match outcome {
                            ReturnPayload::Value(value) if pending.position < pending.expected => {
                                let destination = *code
                                    .native_arguments
                                    .get(pending.destinations_start as usize + pending.position)
                                    .ok_or_else(|| {
                                        Error::internal("unpack destination is out of bounds")
                                    })?;
                                let created = pending.job.take_created();
                                write_register!(destination, value);
                                if let Some(handle) = created {
                                    own_handle(&mut self.owned, handle, meter)?;
                                }
                                pending.position += 1;
                                return Ok(Progress::Continue);
                            }
                            ReturnPayload::Value(_) => {
                                Some(Error::value("too many values to unpack"))
                            }
                            ReturnPayload::Vacuum if pending.position == pending.expected => None,
                            ReturnPayload::Vacuum => {
                                Some(Error::value("not enough values to unpack"))
                            }
                        };
                        let mut pending = match self.pending.take() {
                            Some(PendingOperation::Unpack(pending)) => pending,
                            _ => return Err(Error::internal("unpack pending state is corrupted")),
                        };
                        if let Some(handle) = pending.job.take_created() {
                            meter.release(handle)?;
                        }
                        pending.job.abort(meter)?;
                        if let Some(error) = continuation_error {
                            return Err(error);
                        }
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Numeric(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(bits) => {
                        write_register!(pending.dst, Value::Float(bits));
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Sequence(pending) => {
                    match pending
                        .job
                        .step_with(&self.registers, &code.native_arguments, meter)?
                    {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(value) => {
                            write_register!(pending.dst, value);
                            if let Some(handle) = value.as_handle() {
                                own_handle(&mut self.owned, handle, meter)?;
                            }
                            self.pending = None;
                            self.pc += 1;
                            self.instructions_retired += 1;
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::FunctionBuild(pending) => {
                    match pending.job.step_with(
                        &self.registers,
                        &code.native_arguments,
                        &self.cells,
                        &code.cell_operands,
                        &code.contract_operands,
                        meter,
                    )? {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(value) => {
                            let created = pending.job.take_created();
                            write_register!(pending.dst, value);
                            if let Some(handle) = value.as_handle() {
                                own_handle(&mut self.owned, handle, meter)?;
                            }
                            if let Some(created) = created {
                                adopt_created(&mut self.owned, created, meter)?;
                            }
                            self.pending = None;
                            self.pc += 1;
                            self.instructions_retired += 1;
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::SchemaBuild(pending) => {
                    match pending
                        .job
                        .step_with(&code.field_operands, &self.registers, meter)?
                    {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(value) => {
                            write_register!(pending.dst, value);
                            if let Some(handle) = value.as_handle() {
                                own_handle(&mut self.owned, handle, meter)?;
                            }
                            self.pending = None;
                            self.pc += 1;
                            self.instructions_retired += 1;
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::Attribute(pending) => {
                    match pending.job.step_with(active_program, meter)? {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(value) => {
                            if let Some(dst) = pending.dst {
                                write_register!(dst, value);
                            }
                            self.pending = None;
                            self.pc += 1;
                            self.instructions_retired += 1;
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::Contract(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(false) => {
                        return Err(contract_violation(
                            "annotated assignment",
                            pending.contract,
                            active_program.diagnostic_name(pending.label),
                            pending.value,
                            meter,
                        )?);
                    }
                    Progress::Done(true) => {
                        let continuation = pending.continuation;
                        let value = pending.value;
                        self.pending = None;
                        self.complete_outcome(
                            code,
                            ReturnPayload::Value(value),
                            continuation,
                            false,
                            meter,
                        )?;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Call(job) => {
                    if job.takes_workspace() {
                        reserve_owned(&mut self.owned, 1, meter)?;
                    }
                    match job.step_with(
                        code,
                        &self.registers,
                        current,
                        active_program,
                        context,
                        meter,
                    )? {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(CallCompletion::Frame(prepared)) => {
                            self.pending = None;
                            adopt_created(
                                &mut self.owned,
                                CreatedObjects {
                                    handles: prepared.created,
                                    receipt: None,
                                },
                                meter,
                            )?;
                            self.push_frame(*prepared.frame, meter)?;
                            return Ok(Progress::Continue);
                        }
                        Progress::Done(CallCompletion::Payload { payload, created }) => {
                            let continuation = job.continuation();
                            self.pending = None;
                            self.settle_call(
                                code,
                                payload,
                                continuation,
                                CreatedObjects {
                                    handles: created,
                                    receipt: None,
                                },
                                None,
                                meter,
                            )?;
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::FrameReturn(job) => {
                    match job.step_with(active, context, meter)? {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(payload) => {
                            let continuation = job.continuation()?;
                            self.pending = None;
                            self.instructions_retired += 1;
                            if self.output_writer_boundary() {
                                self.finish_output_writer(code, meter)?;
                            } else {
                                self.complete_outcome(code, payload, continuation, false, meter)?;
                            }
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::ListAppend(job) => match job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(()) => {
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Index(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(value) => {
                        write_register!(pending.dst, value);
                        if pending.job.creates_new_handle()
                            && let Some(handle) = value.as_handle()
                        {
                            own_handle(&mut self.owned, handle, meter)?;
                        }
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::DictAccess(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(value) => {
                        if let Some(dst) = pending.dst {
                            write_register!(dst, value);
                        }
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::DictBuild(pending) => {
                    match pending
                        .job
                        .step_with(&self.registers, &code.native_arguments, meter)?
                    {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(value) => {
                            write_register!(pending.dst, value);
                            if let Some(handle) = value.as_handle() {
                                own_handle(&mut self.owned, handle, meter)?;
                            }
                            self.pending = None;
                            self.pc += 1;
                            self.instructions_retired += 1;
                            return Ok(Progress::Continue);
                        }
                    }
                }
                PendingOperation::Raise(job) => match job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(error) => {
                        self.pending = None;
                        return Err(error);
                    }
                },
                PendingOperation::BareRaise(job) => {
                    match job.step(&self.errors, &code.error_scope_operands, meter)? {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(error) => {
                            self.pending = None;
                            return Err(error);
                        }
                    }
                }
                PendingOperation::Capture(_) => {
                    self.advance_capture(active, context, meter)?;
                    return Ok(Progress::Continue);
                }
                PendingOperation::ExceptionRecord(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(record) => {
                        let binding = pending.binding;
                        let created = pending.job.take_created();
                        self.pending = None;
                        adopt_created(
                            &mut self.owned,
                            CreatedObjects {
                                handles: created,
                                receipt: None,
                            },
                            meter,
                        )?;
                        let value = Value::Record(record);
                        match binding {
                            ExceptionBinding::Register(register) => {
                                write_register!(register, value);
                            }
                            ExceptionBinding::Cell(cell) => {
                                let cell =
                                    self.cells.get(cell as usize).copied().ok_or_else(|| {
                                        Error::internal("exception cell index is out of bounds")
                                    })?;
                                meter.cell_mut(cell)?.value = Some(value);
                            }
                            ExceptionBinding::Global(register) => {
                                self.store_global(current, active_program, register, value, meter)?;
                            }
                        }
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Print(pending) => {
                    let mut stdout = std::mem::take(&mut home.borrow_mut().stdout);
                    let progress = pending.job.step_with(
                        &mut stdout,
                        &self.registers,
                        &code.call_operands,
                        meter,
                    );
                    home.borrow_mut().stdout = stdout;
                    match progress? {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(text) => {
                            let continuation = pending.continuation;
                            self.pending = None;
                            self.emit_output(text, meter)?;
                            if let Some(text) = text {
                                self.start_output_writer(
                                    text,
                                    continuation,
                                    current,
                                    context,
                                    meter,
                                )?;
                            } else {
                                self.complete_outcome(
                                    code,
                                    ReturnPayload::Value(Value::None),
                                    continuation,
                                    false,
                                    meter,
                                )?;
                            }
                            return Ok(Progress::Continue);
                        }
                    }
                }
            }
        }
        let instruction = *code
            .instructions
            .get(self.pc)
            .ok_or_else(|| Error::internal("VM pc is out of bounds"))?;
        meter.work(1)?;
        match instruction {
            Instruction::ImportAddon { dst, name } => {
                let name = code
                    .constants
                    .get(name as usize)
                    .and_then(|value| value.as_string())
                    .ok_or_else(|| Error::internal("addon import name is not a string"))?;
                let exported = {
                    let home = self.home()?.state.borrow();
                    let mut exported = None;
                    for (candidate, value) in home.addons.iter() {
                        meter.work(1)?;
                        if meter.string(*candidate)?.bytes == meter.string(name)?.bytes {
                            exported = Some(*value);
                            break;
                        }
                    }
                    exported
                };
                let value = exported.ok_or_else(|| {
                    Error::new(ErrorKind::ImportError, "addon export is not defined")
                })?;
                Self::write_register_to(
                    &mut self.registers,
                    &home,
                    self.code,
                    code,
                    dst,
                    value,
                    meter,
                )?;
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::ImportModule {
                continuation,
                name,
                level,
            } => {
                let name = code
                    .constants
                    .get(name as usize)
                    .and_then(|value| value.as_string())
                    .ok_or_else(|| Error::internal("module import name is not a string"))?;
                let name = std::str::from_utf8(&meter.string(name)?.bytes)
                    .map_err(|_| Error::internal("module import name is not valid UTF-8"))?
                    .to_owned();
                let allow_loading = level != 0 && name.is_empty();
                let name = resolve_module_name(active.metadata(), &name, level, meter)?;
                let circular_chain = self.circular_import_chain(&name, allow_loading, meter)?;
                let workspace =
                    self.home()?.state.borrow().workspace.ok_or_else(|| {
                        Error::new(ErrorKind::RuntimeError, "VM has no attached VFS")
                    })?;
                let job = ModuleImportJob::new(
                    name,
                    self.home_handle()?,
                    workspace,
                    continuation,
                    allow_loading,
                    circular_chain,
                    meter,
                )?;
                self.pending = Some(PendingOperation::Import(Box::new(PendingImport { job })));
            }
            Instruction::ImportFrom {
                continuation,
                module,
                name,
            } => {
                let module = self
                    .operand(module)?
                    .as_module()
                    .ok_or_else(|| Error::internal("from import target is not a module"))?;
                let name = code
                    .constants
                    .get(name as usize)
                    .and_then(|value| value.as_string())
                    .ok_or_else(|| Error::internal("from import name is not a string"))?;
                let name = std::str::from_utf8(&meter.string(name)?.bytes)
                    .map_err(|_| Error::internal("from import name is not valid UTF-8"))?
                    .to_owned();
                let module = meter.module(module)?;
                let (existing, full_name, is_package) = {
                    let state = module.state.borrow();
                    let existing = state.environment().named_binding_metered(&name, meter)?;
                    let full_name = state
                        .metadata()
                        .full_name()
                        .ok_or_else(|| Error::internal("imported module has no full name"))?
                        .to_owned();
                    (existing, full_name, state.is_package())
                };
                if let Some(value) = existing {
                    self.complete_outcome(
                        code,
                        ReturnPayload::Value(value),
                        continuation,
                        false,
                        meter,
                    )?;
                } else {
                    if !is_package {
                        return Err(Error::new(
                            ErrorKind::ImportError,
                            "module export is not defined",
                        )
                        .with_diagnostic(format!("cannot import name '{name}'")));
                    }
                    let workspace = self.home()?.state.borrow().workspace.ok_or_else(|| {
                        Error::new(ErrorKind::RuntimeError, "VM has no attached VFS")
                    })?;
                    let child_name = format!("{full_name}.{name}");
                    let circular_chain = self.circular_import_chain(&child_name, false, meter)?;
                    let job = ModuleImportJob::new(
                        child_name,
                        self.home_handle()?,
                        workspace,
                        continuation,
                        false,
                        circular_chain,
                        meter,
                    )?;
                    self.pending = Some(PendingOperation::Import(Box::new(PendingImport { job })));
                }
            }
            Instruction::LoadConst { dst, constant } => {
                let value = *code
                    .constants
                    .get(constant as usize)
                    .ok_or_else(|| Error::internal("constant index is out of bounds"))?;
                Self::write_register_to(
                    &mut self.registers,
                    &home,
                    self.code,
                    code,
                    dst,
                    value,
                    meter,
                )?;
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::MakeFunction {
                dst,
                definition,
                defaults_start,
                defaults_len,
                captures_start,
                captures_len,
                contracts_start,
                contracts_len,
            } => {
                let job = FunctionBuildJob::new(
                    self.code.home(),
                    self.home()?.clone(),
                    definition,
                    FunctionOperands {
                        defaults_start,
                        defaults_len: defaults_len as usize,
                        captures_start,
                        captures_len: captures_len as usize,
                        contracts_start,
                        contracts_len: contracts_len as usize,
                    },
                    meter,
                )?;
                self.pending = Some(PendingOperation::FunctionBuild(PendingFunctionBuild {
                    job,
                    dst,
                }));
            }
            Instruction::MakeSchema {
                dst,
                fields_start,
                fields_len,
            } => {
                let job = SchemaBuildJob::new(fields_start, fields_len as usize, meter)?;
                self.pending = Some(PendingOperation::SchemaBuild(PendingSchemaBuild {
                    job,
                    dst,
                }));
            }
            Instruction::CheckContract {
                continuation,
                contract,
                src,
            } => {
                let value = self.operand(src)?;
                let operand = code
                    .contract_operands
                    .get(contract as usize)
                    .copied()
                    .ok_or_else(|| Error::internal("contract operand is out of bounds"))?;
                let contract = resolve_contract(operand, &self.registers)?
                    .ok_or_else(|| Error::internal("annotated assignment has no contract"))?;
                self.pending = Some(PendingOperation::Contract(PendingContract {
                    job: ContractCheckJob::new(value, contract),
                    continuation,
                    value,
                    contract,
                    label: if self.foreign()? { None } else { operand.label },
                }));
            }
            Instruction::GetAttribute {
                dst,
                target,
                attribute,
                diagnostic_label,
            } => {
                let target = self.operand(target)?;
                let name = code
                    .call_keywords
                    .get(attribute as usize)
                    .ok_or_else(|| Error::internal("attribute name is out of bounds"))?;
                if let Some(module) = target.as_module() {
                    self.pending =
                        Some(PendingOperation::ModuleAttribute(PendingModuleAttribute {
                            job: crate::import::ModuleAttributeJob::new(module, name),
                            dst,
                        }));
                    return Ok(Progress::Continue);
                }
                if matches!(
                    target,
                    Value::Vm(_)
                        | Value::Vfs(_)
                        | Value::List(_)
                        | Value::Tuple(_)
                        | Value::Dict(_)
                        | Value::String(_)
                ) {
                    let method = NativeMethod::resolve(target, name)
                        .ok_or_else(|| Error::attribute("unknown native method"))?;
                    let (function, cell) =
                        meter.allocate_native_method(self.home()?.clone(), method, target)?;
                    own_handle(&mut self.owned, function, meter)?;
                    own_handle(&mut self.owned, cell, meter)?;
                    write_register!(dst, Value::Function(function));
                    self.pc += 1;
                    self.instructions_retired += 1;
                    return Ok(Progress::Continue);
                }
                let diagnostic_label = if self.foreign()? {
                    None
                } else {
                    diagnostic_label
                };
                let job = AttributeJob::new(target, name, None, diagnostic_label)?;
                self.pending = Some(PendingOperation::Attribute(PendingAttribute {
                    job,
                    dst: Some(dst),
                }));
            }
            Instruction::SetAttribute {
                target,
                attribute,
                value,
                diagnostic_label,
            } => {
                let target = self.operand(target)?;
                let value = self.operand(value)?;
                let name = code
                    .call_keywords
                    .get(attribute as usize)
                    .ok_or_else(|| Error::internal("attribute name is out of bounds"))?;
                if target.as_module().is_some() {
                    return Err(Error::attribute("module attributes are read-only"));
                }
                let diagnostic_label = if self.foreign()? {
                    None
                } else {
                    diagnostic_label
                };
                let job = AttributeJob::new(target, name, Some(value), diagnostic_label)?;
                self.pending = Some(PendingOperation::Attribute(PendingAttribute {
                    job,
                    dst: None,
                }));
            }
            Instruction::LoadCell { dst, cell } => {
                let handle = self
                    .cells
                    .get(cell as usize)
                    .copied()
                    .ok_or_else(|| Error::internal("cell index is out of bounds"))?;
                let value = meter
                    .cell(handle)?
                    .value
                    .ok_or_else(|| Error::name("undefined local name at runtime"))?;
                write_register!(dst, value);
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::StoreCell { cell, src } => {
                let handle = self
                    .cells
                    .get(cell as usize)
                    .copied()
                    .ok_or_else(|| Error::internal("cell index is out of bounds"))?;
                let value = self.operand(src)?;
                meter.cell_mut(handle)?.value = Some(value);
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::LoadGlobal { dst, source } => {
                let value = self.load_global(current, active_program, source, meter)?;
                write_register!(dst, value);
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::LoadName { dst, name } => {
                let global = Self::code_for(active_program, self.code)?
                    .call_keywords
                    .get(name as usize)
                    .ok_or_else(|| Error::internal("dynamic name index is out of bounds"))?;
                let home = self.home()?.state.clone();
                let value =
                    Self::named_global_binding(&home, active_program.identity(), global, meter)?
                        .ok_or_else(|| Error::name("undefined global name at runtime"))?;
                write_register!(dst, value);
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::StoreGlobal { target, src } => {
                let value = self.operand(src)?;
                self.store_global(current, active_program, target, value, meter)?;
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::Move { dst, src } => {
                let value = self.operand(src)?;
                write_register!(dst, value);
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::Add { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                match (left, right) {
                    (Value::BigInt(left), Value::BigInt(right)) => {
                        let job = BigIntAddJob::new(left, right, meter)?;
                        self.pending = Some(PendingOperation::Arithmetic(PendingArithmetic {
                            job: BigIntJob::Add(job),
                            dst,
                        }));
                    }
                    (Value::String(left), Value::String(right)) => {
                        let job = StringConcatJob::new(left, right, meter)?;
                        self.pending = Some(PendingOperation::Concat(PendingConcat { job, dst }));
                    }
                    (Value::List(left), Value::List(right)) => {
                        let job = SequenceJob::concatenate(
                            left,
                            right,
                            crate::value::SequenceKind::List,
                            meter,
                        )?;
                        self.pending =
                            Some(PendingOperation::Sequence(PendingSequence { job, dst }));
                    }
                    (Value::Tuple(left), Value::Tuple(right)) => {
                        let job = SequenceJob::concatenate(
                            left,
                            right,
                            crate::value::SequenceKind::Tuple,
                            meter,
                        )?;
                        self.pending =
                            Some(PendingOperation::Sequence(PendingSequence { job, dst }));
                    }
                    (Value::Float(_), Value::BigInt(_) | Value::Float(_))
                    | (Value::BigInt(_), Value::Float(_)) => {
                        self.start_numeric(dst, left, right, NumericOperation::Add, meter)?;
                    }
                    _ => {
                        return Err(Error::type_error(
                            "addition requires two numbers or two strings",
                        ));
                    }
                }
            }
            Instruction::Subtract { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                if let (Value::BigInt(left), Value::BigInt(right)) = (left, right) {
                    let job = BigIntAddJob::subtract(left, right, meter)?;
                    self.pending = Some(PendingOperation::Arithmetic(PendingArithmetic {
                        job: BigIntJob::Add(job),
                        dst,
                    }));
                } else {
                    self.start_numeric(dst, left, right, NumericOperation::Subtract, meter)?;
                }
            }
            Instruction::Multiply { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                let sequence = match (left, right) {
                    (Value::List(handle), Value::BigInt(_)) => {
                        Some((handle, right, crate::value::SequenceKind::List))
                    }
                    (Value::BigInt(_), Value::List(handle)) => {
                        Some((handle, left, crate::value::SequenceKind::List))
                    }
                    (Value::Tuple(handle), Value::BigInt(_)) => {
                        Some((handle, right, crate::value::SequenceKind::Tuple))
                    }
                    (Value::BigInt(_), Value::Tuple(handle)) => {
                        Some((handle, left, crate::value::SequenceKind::Tuple))
                    }
                    (Value::String(handle), Value::BigInt(_)) => {
                        Some((handle, right, crate::value::SequenceKind::List))
                    }
                    (Value::BigInt(_), Value::String(handle)) => {
                        Some((handle, left, crate::value::SequenceKind::List))
                    }
                    _ => None,
                };
                if let Some((sequence, count, kind)) = sequence {
                    let job =
                        if matches!(left, Value::String(_)) || matches!(right, Value::String(_)) {
                            SequenceJob::repeat_string(sequence, count, meter)?
                        } else {
                            SequenceJob::repeat(sequence, count, kind, meter)?
                        };
                    self.pending = Some(PendingOperation::Sequence(PendingSequence { job, dst }));
                } else if let (Value::BigInt(left), Value::BigInt(right)) = (left, right) {
                    let job = BigIntMultiplyJob::new(left, right, meter)?;
                    self.pending = Some(PendingOperation::Arithmetic(PendingArithmetic {
                        job: BigIntJob::Multiply(job),
                        dst,
                    }));
                } else {
                    self.start_numeric(dst, left, right, NumericOperation::Multiply, meter)?;
                }
            }
            Instruction::FloorDivide { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                if let (Value::BigInt(left), Value::BigInt(right)) = (left, right) {
                    let job = BigIntDivModJob::new(left, right, DivModKind::FloorDivide, meter)?;
                    self.pending = Some(PendingOperation::Arithmetic(PendingArithmetic {
                        job: BigIntJob::DivMod(job),
                        dst,
                    }));
                } else {
                    self.start_numeric(dst, left, right, NumericOperation::FloorDivide, meter)?;
                }
            }
            Instruction::Divide { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                self.start_numeric(dst, left, right, NumericOperation::Divide, meter)?;
            }
            Instruction::Modulo { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                if let (Value::BigInt(left), Value::BigInt(right)) = (left, right) {
                    let job = BigIntDivModJob::new(left, right, DivModKind::Modulo, meter)?;
                    self.pending = Some(PendingOperation::Arithmetic(PendingArithmetic {
                        job: BigIntJob::DivMod(job),
                        dst,
                    }));
                } else {
                    self.start_numeric(dst, left, right, NumericOperation::Modulo, meter)?;
                }
            }
            Instruction::Power { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                if let (Value::BigInt(left), Value::BigInt(right)) = (left, right) {
                    if meter.bigint(right)?.is_negative() {
                        self.start_numeric(
                            dst,
                            Value::BigInt(left),
                            Value::BigInt(right),
                            NumericOperation::Power,
                            meter,
                        )?;
                    } else {
                        let job = BigIntPowerJob::new(left, right, meter)?;
                        self.pending = Some(PendingOperation::Arithmetic(PendingArithmetic {
                            job: BigIntJob::Power(job),
                            dst,
                        }));
                    }
                } else {
                    self.start_numeric(dst, left, right, NumericOperation::Power, meter)?;
                }
            }
            Instruction::Negate { dst, src } => match self.operand(src)? {
                Value::BigInt(src) => {
                    let job = BigIntNegateJob::new(src, meter)?;
                    self.pending = Some(PendingOperation::Arithmetic(PendingArithmetic {
                        job: BigIntJob::Negate(job),
                        dst,
                    }));
                }
                Value::Float(bits) => {
                    meter.work(1)?;
                    let value = canonicalize(-from_bits(bits));
                    write_register!(dst, Value::Float(value));
                    self.pc += 1;
                    self.instructions_retired += 1;
                }
                _ => return Err(Error::type_error("unary minus requires a number")),
            },
            Instruction::BuildSequence {
                dst,
                kind,
                elements_start,
                elements_len,
            } => {
                let job = SequenceJob::construct(kind, elements_start, elements_len, meter)?;
                self.pending = Some(PendingOperation::Sequence(PendingSequence { job, dst }));
            }
            Instruction::BuildDict {
                dst,
                entries_start,
                entries_len,
            } => {
                let job = DictBuildJob::new(entries_start, entries_len as usize, meter)?;
                self.pending = Some(PendingOperation::DictBuild(PendingDictBuild { job, dst }));
            }
            Instruction::ListAppend { target, value } => {
                let target = self
                    .operand(target)?
                    .as_sequence()
                    .map(|(handle, _)| handle)
                    .ok_or_else(|| Error::internal("list append target is not a sequence"))?;
                let value = self.operand(value)?;
                let job = ListAppendJob::new(target, value, meter)?;
                self.pending = Some(PendingOperation::ListAppend(job));
            }
            Instruction::GetIndex { dst, target, index } => {
                let target = self.operand(target)?;
                let index = self.operand(index)?;
                if let Some(handle) = target.as_dict() {
                    let job = DictAccessJob::get(handle, index, meter)?;
                    self.pending = Some(PendingOperation::DictAccess(PendingDictAccess {
                        job,
                        dst: Some(dst),
                    }));
                } else {
                    let job = IndexJob::new(target, index, meter)?;
                    self.pending = Some(PendingOperation::Index(PendingIndex { job, dst }));
                }
            }
            Instruction::Slice {
                dst,
                target,
                start,
                stop,
                step,
            } => {
                let target = self.operand(target)?;
                let start = self.operand(start)?;
                let stop = self.operand(stop)?;
                let step = self.operand(step)?;
                let job = SequenceJob::slice(target, Some(start), Some(stop), Some(step), meter)?;
                self.pending = Some(PendingOperation::Sequence(PendingSequence { job, dst }));
            }
            Instruction::SetIndex {
                target,
                index,
                value,
            } => {
                let target = self.operand(target)?;
                let index = self.operand(index)?;
                let value = self.operand(value)?;
                if let Some(handle) = target.as_dict() {
                    let job = DictAccessJob::set(handle, index, value, meter)?;
                    self.pending = Some(PendingOperation::DictAccess(PendingDictAccess {
                        job,
                        dst: None,
                    }));
                } else {
                    set_index(target, index, value, meter)?;
                    self.pc += 1;
                    self.instructions_retired += 1;
                }
            }
            Instruction::Not { dst, src } => {
                meter.work(1)?;
                let value = self.operand(src)?;
                let truthy = Self::truthy(value, meter)?;
                write_register!(dst, Value::Bool(!truthy));
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::Len { dst, src } => {
                meter.work(1)?;
                let length = match self.operand(src)? {
                    Value::String(handle) => meter.string(handle)?.len(),
                    Value::List(handle) | Value::Tuple(handle) => {
                        meter.sequence(handle)?.elements.len() as u64
                    }
                    Value::Dict(handle) => meter.dict(handle)?.len() as u64,
                    _ => return Err(Error::type_error("len requires a string or container")),
                };
                let output = meter.allocate_bigint(2)?;
                let initialized = (|| {
                    let bigint = meter.bigint_mut(output)?;
                    if length != 0 {
                        bigint.limbs.push(length as u32);
                        if length > u64::from(u32::MAX) {
                            bigint.limbs.push((length >> 32) as u32);
                        }
                    }
                    let bits = bigint.bit_length();
                    meter.check_integer_bits(bits)
                })();
                if let Err(error) = initialized {
                    meter.release(output)?;
                    return Err(error);
                }
                write_register!(dst, Value::BigInt(output));
                own_handle(&mut self.owned, output, meter)?;
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::Compare {
                dst,
                left,
                right,
                op,
            } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                if op.is_equality()
                    && (matches!(
                        left,
                        Value::List(_)
                            | Value::Tuple(_)
                            | Value::Dict(_)
                            | Value::Schema(_)
                            | Value::Record(_)
                    ) || matches!(
                        right,
                        Value::List(_)
                            | Value::Tuple(_)
                            | Value::Dict(_)
                            | Value::Schema(_)
                            | Value::Record(_)
                    ))
                {
                    meter.work(1)?;
                    self.pending = Some(PendingOperation::Deep(PendingDeep {
                        job: DeepCompareJob::new(left, right),
                        dst,
                        op,
                    }));
                } else {
                    let job = CompareJob::new(left, right, op, meter)?;
                    self.pending = Some(PendingOperation::Compare(PendingCompare { job, dst }));
                }
            }
            Instruction::Contains {
                dst,
                item,
                container,
                negated,
            } => {
                let item = self.operand(item)?;
                let container = self.operand(container)?;
                let job = ContainsJob::new(item, container, meter)?;
                self.pending = Some(PendingOperation::Contains(PendingContains {
                    job,
                    dst,
                    negated,
                }));
            }
            Instruction::Jump { target } => {
                let target = target as usize;
                if target >= code.instructions.len() {
                    return Err(Error::internal("jump target is out of bounds"));
                }
                self.pc = target;
                self.instructions_retired += 1;
            }
            Instruction::JumpIfFalse { src, target } => {
                meter.work(1)?;
                let truthy = Self::truthy(self.operand(src)?, meter)?;
                let target = if truthy { self.pc + 1 } else { target as usize };
                if target >= code.instructions.len() {
                    return Err(Error::internal("jump target is out of bounds"));
                }
                self.pc = target;
                self.instructions_retired += 1;
            }
            Instruction::JumpIfTrue { src, target } => {
                meter.work(1)?;
                let truthy = Self::truthy(self.operand(src)?, meter)?;
                let target = if truthy { target as usize } else { self.pc + 1 };
                if target >= code.instructions.len() {
                    return Err(Error::internal("jump target is out of bounds"));
                }
                self.pc = target;
                self.instructions_retired += 1;
            }
            Instruction::NativeCall {
                continuation,
                function,
                arguments_start,
                arguments_len,
                arguments_valid,
                diagnostic_label,
            } => {
                let arguments = Self::native_arguments(code, arguments_start, arguments_len)?;
                let diagnostic_label = if self.foreign()? {
                    None
                } else {
                    diagnostic_label
                };
                let calling_home = self.home()?.clone();
                let root = self.root_registers()?;
                let job = NativeCallJob::call_with_home(
                    function,
                    diagnostic_label,
                    arguments,
                    &self.registers,
                    arguments_valid,
                    Some((&calling_home, current, &root)),
                    meter,
                )?;
                drop(root);
                self.pending = Some(PendingOperation::Native(PendingNative {
                    job: Box::new(job),
                    continuation,
                    created: Vec::new(),
                }));
            }
            Instruction::ExpandedNativeCall {
                continuation,
                function,
                operands_start,
                operands_len,
                diagnostic_label,
            } => {
                let diagnostic_label = if self.foreign()? {
                    None
                } else {
                    diagnostic_label
                };
                let job = FunctionCallJob::new_native(
                    function,
                    FunctionCallSpec {
                        caller_home: self.home_handle()?,
                        session_home: self.session_home_handle(),
                        continuation,
                        diagnostic_label,
                        operands_start,
                        operands_len: operands_len as usize,
                        depth: self.frame_depth + 1,
                    },
                    current,
                    context,
                    meter,
                )?;
                self.pending = Some(PendingOperation::Call(Box::new(job)));
            }
            Instruction::Call {
                continuation,
                target,
                arguments_start,
                arguments_len,
                diagnostic_label,
            } => {
                let target = self.operand(target)?;
                let job = FunctionCallJob::new(
                    target,
                    FunctionCallSpec {
                        caller_home: self.home_handle()?,
                        session_home: self.session_home_handle(),
                        continuation,
                        diagnostic_label,
                        operands_start: arguments_start,
                        operands_len: arguments_len as usize,
                        depth: self.frame_depth + 1,
                    },
                    current,
                    context,
                    meter,
                )?;
                self.pending = Some(PendingOperation::Call(Box::new(job)));
            }
            Instruction::CheckProducer { source } => {
                if !matches!(self.operand(source)?, Value::Function(_)) {
                    return Err(Error::type_error("for producer must be a function"));
                }
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::IterReset { iterator } | Instruction::IterDrop { iterator } => {
                if let Some(job) = self
                    .iterators
                    .get_mut(iterator as usize)
                    .ok_or_else(|| Error::internal("iterator slot is out of bounds"))?
                    .take()
                {
                    job.abort(meter)?;
                }
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::IterNext {
                iterator,
                source,
                continuation,
            } => {
                let source = self.operand(source)?;
                let job = match self
                    .iterators
                    .get_mut(iterator as usize)
                    .and_then(Option::take)
                {
                    Some(job) => job,
                    None => NextJob::new(source, meter)?,
                };
                self.pending = Some(PendingOperation::Iteration(PendingIteration {
                    job,
                    continuation,
                    iterator: iterator as usize,
                }));
            }
            Instruction::Unpack {
                source,
                destinations_start,
                destinations_len,
            } => {
                let source = self.operand(source)?;
                let job = NextJob::new(source, meter)?;
                self.pending = Some(PendingOperation::Unpack(PendingUnpack {
                    job,
                    destinations_start,
                    expected: destinations_len as usize,
                    position: 0,
                }));
            }
            Instruction::Print {
                continuation,
                operands_start,
                operands_len,
            } => {
                let capture_output = home.borrow().output_writer.is_some();
                home.borrow_mut().stdout.begin_output_event();
                let job = PrintCallJob::new(operands_start, operands_len, capture_output, meter)?;
                self.pending = Some(PendingOperation::Print(PendingPrint { job, continuation }));
            }
            Instruction::Raise {
                source,
                scopes_start,
                scopes_len,
            } => {
                if let Some(source) = source {
                    let job = RaiseJob::new(self.operand(source)?, meter)?;
                    self.pending = Some(PendingOperation::Raise(job));
                } else {
                    let job = BareRaiseJob::new(scopes_start, scopes_len, meter)?;
                    self.pending = Some(PendingOperation::BareRaise(job));
                }
            }
            Instruction::BindException {
                error_slot,
                binding,
            } => {
                let error = self
                    .errors
                    .get(error_slot as usize)
                    .and_then(Option::as_ref)
                    .cloned()
                    .ok_or_else(|| Error::internal("exception handler has no active error"))?;
                self.pending = Some(PendingOperation::ExceptionRecord(PendingExceptionRecord {
                    job: ExceptionRecordJob::new(error),
                    binding,
                }));
            }
            Instruction::EnterFinally { target, error_slot } => {
                let slot = self
                    .errors
                    .get_mut(error_slot as usize)
                    .ok_or_else(|| Error::internal("exception slot is out of bounds"))?;
                *slot = None;
                self.finally_exit = Some(FinallyExit::Normal);
                self.pc = target as usize;
                self.instructions_retired += 1;
            }
            Instruction::FinishFinally { next } => {
                let exit = self
                    .finally_exit
                    .take()
                    .ok_or_else(|| Error::internal("finally exit state is missing"))?;
                match exit {
                    FinallyExit::Normal => self.pc = next as usize,
                    FinallyExit::Error(error) => {
                        self.unwinding = Some(UnwindJob::new(UnwindReason::Error(error)));
                    }
                    FinallyExit::Exit(reason) => {
                        let reason = match (reason, self.finally_body.take()) {
                            (ExitReason::Break(target), Some((start, end)))
                                if start <= target && target < end =>
                            {
                                ExitReason::Break(next)
                            }
                            (reason, _) => reason,
                        };
                        self.unwinding = Some(UnwindJob::new(UnwindReason::Exit(reason)));
                    }
                }
                self.instructions_retired += 1;
            }
            Instruction::Unwind { action } => {
                let reason = match action {
                    ExitAction::Return { source } => ExitReason::Return(match source {
                        Some(source) => ReturnPayload::Value(self.operand(source)?),
                        None => ReturnPayload::Vacuum,
                    }),
                    ExitAction::Break { target } => ExitReason::Break(target),
                    ExitAction::Continue { target } => ExitReason::Continue(target),
                };
                self.unwinding = Some(UnwindJob::new(UnwindReason::Exit(reason)));
                self.instructions_retired += 1;
            }
            Instruction::Return { source } => {
                let payload = match source {
                    Some(source) => ReturnPayload::Value(self.operand(source)?),
                    None => ReturnPayload::Vacuum,
                };
                let job = self.begin_return(payload, meter)?;
                self.pending = Some(PendingOperation::FrameReturn(job));
            }
            Instruction::Stop => {
                let home = std::rc::Rc::clone(&self.home()?.state);
                if let Some(module) = home.borrow().module(self.code.home()) {
                    let is_pending_import = self
                        .module_import
                        .as_ref()
                        .is_some_and(|pending| pending.code() == Some(self.code.home()));
                    if !is_pending_import {
                        return Err(Error::internal("module import pending state is missing"));
                    }
                    module
                        .state
                        .borrow_mut()
                        .environment_mut()
                        .adopt_stopped_root(
                            code,
                            &mut self.registers,
                            &mut self.frame_receipts,
                            meter,
                        )?;
                    let handle = self
                        .module_import
                        .as_mut()
                        .ok_or_else(|| Error::internal("module import pending state is corrupted"))?
                        .complete(meter)?;
                    self.module_import.take();
                    let job =
                        self.begin_return(ReturnPayload::Value(Value::Module(handle)), meter)?;
                    self.pending = Some(PendingOperation::FrameReturn(job));
                    return Ok(Progress::Continue);
                }
                home.borrow_mut().module.adopt_stopped_root(
                    code,
                    &mut self.registers,
                    &mut self.frame_receipts,
                    meter,
                )?;
                self.done = true;
                self.instructions_retired += 1;
                return Ok(Progress::Done(()));
            }
        }
        Ok(Progress::Continue)
    }

    pub fn run(&mut self, program: &CompiledProgram, meter: &mut Meter<'_>) -> Result<(), Error> {
        while !self.done && !self.waiting_input {
            match self.step(program, meter)? {
                Progress::Continue => {}
                Progress::Done(()) => break,
            }
        }
        Ok(())
    }

    pub(crate) fn disposal_created_hint(&self) -> usize {
        match &self.pending {
            Some(PendingOperation::Sequence(pending)) => pending.job.created_len(),
            Some(PendingOperation::FunctionBuild(pending)) => pending.job.created_len(),
            Some(PendingOperation::Native(pending)) => pending
                .job
                .created_len()
                .saturating_add(pending.created.len()),
            Some(PendingOperation::Deep(pending)) => pending.job.disposal_hint(),
            Some(PendingOperation::Contains(pending)) => pending.job.disposal_hint(),
            Some(PendingOperation::Print(pending)) => pending.job.disposal_hint(),
            Some(PendingOperation::ExceptionRecord(pending)) => pending.job.created_len(),
            _ => 0,
        }
    }

    pub(crate) fn take_output_writer(&mut self) -> Option<Box<OutputWriterState>> {
        let mut state = self.output_writer.take()?;
        self.output_writer = state.previous.take();
        Some(state)
    }

    pub(crate) fn take_pending(&mut self) -> Option<PendingOperation> {
        self.pending.take()
    }

    pub(crate) fn pop_drive_task(&mut self) -> Option<Box<VmRunJob>> {
        self.drive_stack.pop()
    }

    pub(crate) fn pop_retired_import(
        &mut self,
    ) -> Option<(Option<Handle>, Option<crate::program::ProgramId>)> {
        self.retired_imports.pop()
    }

    pub(crate) fn take_unwind_discard(&mut self) -> Option<FrameReturnJob> {
        self.unwinding.as_mut()?.discard.take()
    }

    pub(crate) fn pop_iterator(&mut self) -> Option<NextJob> {
        for slot in &mut self.iterators {
            if let Some(job) = slot.take() {
                return Some(job);
            }
        }
        let mut caller = self.callers.as_deref_mut();
        while let Some(frame) = caller {
            for slot in &mut frame.iterators {
                if let Some(job) = slot.take() {
                    return Some(job);
                }
            }
            caller = frame.caller.as_deref_mut();
        }
        if let Some(root) = self.root_frame.as_deref_mut() {
            for slot in &mut root.iterators {
                if let Some(job) = slot.take() {
                    return Some(job);
                }
            }
        }
        None
    }

    pub(crate) fn pop_owned(&mut self) -> Option<Handle> {
        self.owned.as_mut()?.pop()
    }

    pub(crate) fn pop_receipt(&mut self) -> Option<AllocationReceipt> {
        if self.drive_stack.is_empty() && self.drive_stack.has_receipt() {
            return self.drive_stack.take_receipt();
        }
        if let Some(batch) = self.owned.take_if(|batch| batch.is_empty()) {
            let (_, receipt, next) = batch.into_parts();
            self.owned = next;
            return Some(receipt);
        }
        if let Some(receipt) = self.frame_receipts.pop() {
            return Some(receipt);
        }
        let mut caller = self.callers.as_deref_mut();
        while let Some(frame) = caller {
            if let Some(receipt) = frame.receipts.pop() {
                return Some(receipt);
            }
            caller = frame.caller.as_deref_mut();
        }
        if let Some(receipt) = self
            .root_frame
            .as_deref_mut()
            .and_then(|frame| frame.receipts.pop())
        {
            return Some(receipt);
        }
        if self.receipts.is_empty() && self.receipts.has_receipt() {
            return self.receipts.take_receipt();
        }
        self.receipts.pop()
    }

    pub(crate) fn has_receipts(&self) -> bool {
        if self.drive_stack.is_empty() && self.drive_stack.has_receipt() {
            return true;
        }
        if self.owned.as_ref().is_some_and(|batch| batch.is_empty()) {
            return true;
        }
        if !self.receipts.is_empty()
            || self.receipts.has_receipt()
            || !self.frame_receipts.is_empty()
        {
            return true;
        }
        let mut caller = self.callers.as_deref();
        while let Some(frame) = caller {
            if !frame.receipts.is_empty() {
                return true;
            }
            caller = frame.caller.as_deref();
        }
        self.root_frame
            .as_deref()
            .is_some_and(|frame| !frame.receipts.is_empty())
    }

    pub(crate) fn detach_caller(&mut self) -> Option<Frame> {
        if self.callers.is_none() {
            return self.root_frame.take().map(|frame| *frame);
        }
        let mut caller = self.callers.take()?;
        self.callers = caller.caller.take();
        Some(*caller)
    }

    pub(crate) fn take_home(&mut self) -> Option<Handle> {
        self.home.take()?;
        Some(self.session_home_handle())
    }

    pub fn dispose(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let previous = meter.disposal_mode;
        if meter.rooted_disposal && previous != crate::accounting::DisposalMode::Sweep {
            meter.disposal_mode = crate::accounting::DisposalMode::Deferred;
        }
        let result = self.dispose_inner(meter);
        meter.disposal_mode = previous;
        result
    }

    fn dispose_inner(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let session_home = self.session_home_handle();
        let mut homes = Vec::new();
        self.trace_handles(&mut |handle| {
            if handle == session_home
                && matches!(meter.heap.object(handle), Ok(crate::heap::Object::Home(_)))
                && !homes.contains(&handle)
            {
                homes.push(handle);
            }
        });
        if let Some(pending) = self.pending.take() {
            self.abort_pending(pending, meter)?;
        }
        while let Some(task) = self.drive_stack.pop() {
            task.abort(meter)?;
        }
        self.drive_stack.release(meter);
        if let Some(mut unwinding) = self.unwinding.take()
            && let Some(job) = unwinding.discard.take()
        {
            job.abort(meter)?;
        }
        for job in self.iterators.drain(..).flatten() {
            job.abort(meter)?;
        }
        for receipt in self.frame_receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        while let Some(mut caller) = self.callers.take() {
            self.callers = caller.caller.take();
            for job in caller.iterators.drain(..).flatten() {
                job.abort(meter)?;
            }
            for receipt in caller.receipts.drain(..) {
                meter.release_scratch(receipt);
            }
        }
        if let Some(mut root) = self.root_frame.take() {
            for job in root.iterators.drain(..).flatten() {
                job.abort(meter)?;
            }
            for receipt in root.receipts.drain(..) {
                meter.release_scratch(receipt);
            }
        }
        while self.output_writer.is_some() {
            self.abort_output_writer(meter)?;
        }
        if let Some(mut import) = self.module_import.take() {
            import.abort(meter)?;
        }
        self.release_retired_imports(meter)?;
        release_owned(self.owned.take(), meter)?;
        release_receipts(std::mem::take(&mut self.receipts), meter)?;
        self.home.take();
        for home in homes {
            if self.preserved_home != Some(home) && meter.is_live(home) {
                meter.release(home)?;
            }
        }
        meter.process_pending_retirements();
        Ok(())
    }
}

impl Trace for RegisterVm {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.trace_session_home(visitor);
        self.home
            .as_ref()
            .map(|home| home.handle)
            .trace_handles(visitor);
        for value in self.registers.iter().flatten() {
            value.trace_handles(visitor);
        }
        if let Some(contract) = self.return_contract {
            contract.trace_handles(visitor);
        }
        self.module_import.trace_handles(visitor);
        for (handle, _) in &self.retired_imports {
            handle.trace_handles(visitor);
        }
        for handle in &self.cells {
            handle.trace_handles(visitor);
        }
        self.callers.trace_handles(visitor);
        self.root_frame.trace_handles(visitor);
        for task in self.drive_stack.iter() {
            task.trace_handles(visitor);
        }
        self.output_writer.trace_handles(visitor);
        if let Some(pending) = &self.pending {
            match pending {
                PendingOperation::Arithmetic(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Concat(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Compare(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Deep(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Contains(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Native(pending) => {
                    pending.job.trace_handles(visitor);
                    for handle in &pending.created {
                        handle.trace_handles(visitor);
                    }
                }
                PendingOperation::Import(pending) => pending.job.trace_handles(visitor),
                PendingOperation::ModuleAttribute(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Numeric(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Sequence(pending) => pending.job.trace_handles(visitor),
                PendingOperation::FunctionBuild(pending) => pending.job.trace_handles(visitor),
                PendingOperation::SchemaBuild(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Attribute(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Contract(pending) => {
                    pending.job.trace_handles(visitor);
                    pending.value.trace_handles(visitor);
                }
                PendingOperation::Call(job) => job.trace_handles(visitor),
                PendingOperation::FrameReturn(job) => job.trace_handles(visitor),
                PendingOperation::ListAppend(job) => job.trace_handles(visitor),
                PendingOperation::Index(pending) => pending.job.trace_handles(visitor),
                PendingOperation::DictAccess(pending) => pending.job.trace_handles(visitor),
                PendingOperation::DictBuild(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Iteration(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Unpack(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Print(pending) => pending.job.trace_handles(visitor),
                PendingOperation::Raise(job) => job.trace_handles(visitor),
                PendingOperation::BareRaise(_) | PendingOperation::Capture(_) => {}
                PendingOperation::ExceptionRecord(pending) => pending.job.trace_handles(visitor),
            }
        }
        self.finally_exit.trace_handles(visitor);
        self.unwinding.trace_handles(visitor);
        for frame in &self.trace {
            frame.trace_handles(visitor);
        }
        for job in self.iterators.iter().flatten() {
            job.trace_handles(visitor);
        }
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::engine::{EngineError, EngineRoots};
    use crate::metered::{CREATED_BATCH_OVERHEAD_BYTES, CreatedObjects};

    fn session(source: &str) -> (Kernel, CompiledProgram, RegisterVm) {
        let mut kernel = Kernel::new(ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        });
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let vm = RegisterVm::new(&program, &mut meter).unwrap();
        drop(meter);
        (kernel, program, vm)
    }

    fn root_meter(kernel: &mut Kernel) -> Meter<'_> {
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        kernel.meter(route)
    }

    #[test]
    fn required_home_and_workspace_report_missing_state() {
        let (mut kernel, program, mut vm) = session("x = 1\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);

        let workspace = vm.take_workspace().unwrap();
        let error = vm.workspace().unwrap_err();
        assert_eq!(error.kind, ErrorKind::InternalError);
        vm.session().state.borrow_mut().workspace = Some(workspace);

        let home = vm.home.take().unwrap();
        let error = vm.home_handle().unwrap_err();
        assert_eq!(error.kind, ErrorKind::InternalError);
        vm.home = Some(home);

        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn adopted_sequence_preserves_the_created_buffer_and_receipt() {
        let (mut kernel, program, mut vm) = session("values = list('abcdef')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        vm.run(&program, &mut meter).unwrap();
        let batch = vm.owned.as_ref().unwrap();
        assert!(batch.capacity() >= 6);
        assert_eq!(
            batch.receipt_bytes(),
            batch.capacity() as u64 * size_of::<Handle>() as u64 + CREATED_BATCH_OVERHEAD_BYTES
        );
        assert!(batch.next.is_some());
        assert!(batch.next.as_ref().unwrap().next.is_none());
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn owned_push_grows_capacity_and_receipt_together() {
        let (mut kernel, program, mut vm) = session("x = 1\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        let initial = vm.owned.as_ref().unwrap().capacity();
        for _ in 0..16 {
            let handle = meter.allocate_bigint(0).unwrap();
            own_handle(&mut vm.owned, handle, &mut meter).unwrap();
        }
        let batch = vm.owned.as_ref().unwrap();
        assert!(batch.capacity() > initial);
        assert_eq!(
            batch.receipt_bytes(),
            batch.capacity() as u64 * size_of::<Handle>() as u64 + CREATED_BATCH_OVERHEAD_BYTES
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn rejected_adoption_releases_every_new_object_and_its_receipt() {
        let (mut kernel, program, vm) = session("x = 1\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        let baseline = meter.live_heap_bytes(root).unwrap();
        let handles = (0..4)
            .map(|_| meter.allocate_string(1).unwrap())
            .collect::<Vec<_>>();
        for &handle in &handles {
            meter.string_mut(handle).unwrap().bytes.push(b'x');
            meter.string_mut(handle).unwrap().codepoints = 1;
        }
        let before = meter.live_heap_bytes(root).unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_live_heap_bytes: before,
                ..ResourceLimits::default()
            },
        );
        let error = CreatedBatch::from_objects(
            CreatedObjects {
                handles: handles.clone(),
                receipt: None,
            },
            &mut meter,
        )
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(meter.live_heap_bytes(root).unwrap(), baseline);
        for handle in handles {
            assert!(!meter.is_live(handle));
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn take_workspace_reserves_result_ownership_before_detaching() {
        let (mut kernel, program, mut vm) =
            session("vm = VM('x = 1')\nvm.run()\nreturned = vm.take_fs()\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        loop {
            if matches!(vm.pending.as_ref(), Some(PendingOperation::Call(job)) if job.takes_workspace())
            {
                break;
            }
            vm.step(&program, &mut meter).unwrap();
        }
        while vm.owned.as_ref().unwrap().len() < vm.owned.as_ref().unwrap().capacity() {
            let handle = meter.allocate_bigint(0).unwrap();
            own_handle(&mut vm.owned, handle, &mut meter).unwrap();
        }
        let baseline = meter.live_heap_bytes(root).unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_work: None,
                max_live_heap_bytes: baseline,
                ..ResourceLimits::default()
            },
        );
        let error = vm.step(&program, &mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        let target = vm.register(&program, "vm").unwrap().as_vm().unwrap();
        assert!(meter.vm(target).unwrap().workspace().is_some());
        assert_eq!(
            meter
                .vm(target)
                .unwrap()
                .execution
                .as_ref()
                .unwrap()
                .workspace()
                .unwrap(),
            meter.vm(target).unwrap().workspace().unwrap()
        );
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_work: None,
                ..ResourceLimits::default()
            },
        );
        vm.run(&program, &mut meter).unwrap();
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn rejected_workspace_migration_preserves_vm_and_account_ownership() {
        let (mut kernel, program, mut vm) =
            session("vm = VM(\"write_file('/child', 'kept')\")\nvm.run()\nmarker = True\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        while vm.register(&program, "marker").is_none() {
            vm.step(&program, &mut meter).unwrap();
        }
        let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
        let child = meter.vm(target).unwrap().child_account().unwrap();
        let workspace = meter.vm(target).unwrap().workspace().unwrap();
        let root_before = meter.live_heap_bytes(root).unwrap();
        let child_before = meter.live_heap_bytes(child).unwrap();
        drop(meter);
        let rejected = kernel
            .create_child(
                root,
                ResourceLimits {
                    max_work: None,
                    max_live_heap_bytes: 0,
                    ..ResourceLimits::default()
                },
            )
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[rejected]).unwrap());
        let error = meter.take_vm_workspace(target).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(
            error.resource,
            Some(crate::error::ResourceKind::LiveHeapBytes)
        );
        assert_eq!(meter.vm(target).unwrap().workspace(), Some(workspace));
        assert_eq!(
            meter
                .vm(target)
                .unwrap()
                .execution
                .as_deref()
                .unwrap()
                .workspace_handle(),
            Some(workspace)
        );
        assert_eq!(meter.live_heap_bytes(root).unwrap(), root_before);
        assert_eq!(meter.live_heap_bytes(child).unwrap(), child_before);
        assert_eq!(meter.live_heap_bytes(rejected).unwrap(), 0);
        drop(meter);
        let mut meter = root_meter(&mut kernel);
        let returned = meter.take_vm_workspace(target).unwrap();
        assert_eq!(returned, workspace);
        assert_eq!(meter.workspace(returned).unwrap().file_count(), 1);
        meter.release(returned).unwrap();
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        meter.retire_nested_target(rejected).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn detached_foreign_callers_require_a_direct_session_home_gc_root() {
        for incremental in [false, true] {
            let (mut kernel, program, mut vm) = session(
                "write_file('/parent', 'parent')\ndef spin():\n    while True:\n        pass\nchild = VM(\"write_file('/child', 'child')\\nprint('child output')\\nfrom __addon__ import spin\\nspin()\", addons={'spin': spin}, max_work=80)\ntry:\n    child.run()\nexcept resource_exhausted:\n    pass\ncollected = True\nsnapshot = child.snapshot()\nprint(snapshot['stdout'], end='')\nprint(child.stdout(), end='')\nreturned = child.take_fs()\nprint(returned.read_file('/child'))\nprint(read_file('/parent'))\nchild.dispose()\n",
            );
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            while vm.register(&program, "collected").is_none() {
                vm.step(&program, &mut meter).unwrap();
            }
            let target = vm
                .register(&program, "child")
                .and_then(Value::as_vm)
                .unwrap();
            let parent_home = vm.home_handle().unwrap();
            let child_home = meter.vm(target).unwrap().home_handle().unwrap();
            loop {
                let frame = {
                    let (target, _) = meter.heap.vm_with_receipt_mut(target).unwrap();
                    target.execution.as_deref_mut().unwrap().detach_caller()
                };
                let Some(frame) = frame else {
                    break;
                };
                frame.abort(&mut meter).unwrap();
            }
            let mut session_edges = 0;
            {
                let programs = &meter.programs;
                let execution = meter.vm(target).unwrap().execution.as_deref().unwrap();
                execution.trace_for_program(&program, programs, &mut |handle| {
                    if handle == child_home {
                        session_edges += 1;
                    }
                });
            }
            assert_eq!(session_edges, 1, "incremental={incremental}");
            drop(meter);
            let mut roots = EngineRoots::default();
            roots.add_session(&program, &vm);
            if incremental {
                let mut job = kernel.begin_collection(&roots);
                kernel.set_engine_work_limit(Some(kernel.engine_work_used() + 3));
                loop {
                    match job.step(&mut kernel) {
                        Ok(Progress::Continue) => {}
                        Ok(Progress::Done(_)) => {
                            panic!(
                                "incremental collection unexpectedly completed within its budget"
                            )
                        }
                        Err(EngineError::WorkLimitExceeded) => break,
                        Err(error) => panic!("unexpected collection error: {error:?}"),
                    }
                }
                kernel.set_engine_work_limit(None);
                loop {
                    if let Progress::Done(_) = job.step(&mut kernel).unwrap() {
                        break;
                    }
                }
            } else {
                kernel.run_collection(&roots).unwrap();
            }
            assert!(
                kernel.object(parent_home).is_ok(),
                "incremental={incremental}"
            );
            assert!(
                kernel.object(child_home).is_ok(),
                "incremental={incremental}"
            );
            let mut meter = root_meter(&mut kernel);
            vm.run(&program, &mut meter).unwrap();
            assert_eq!(
                String::from_utf8(vm.stdout().bytes()).unwrap(),
                "child output\nchild output\nchild\nparent\n",
                "incremental={incremental}"
            );
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
            assert_eq!(kernel.account(root).unwrap().live_descendants(), 0);
        }
    }

    #[test]
    fn nested_disposal_releases_each_batch_and_empty_receipt_vector() {
        let (mut kernel, program, mut vm) =
            session("vm = VM(\"a = list('ab')\\nb = list('cd')\")\nvm.run()\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        vm.run(&program, &mut meter).unwrap();
        let target = vm.register(&program, "vm").unwrap().as_vm().unwrap();
        let child = meter.vm(target).unwrap().child_account().unwrap();
        meter.dispose_vm(target).unwrap();
        assert_eq!(meter.live_heap_bytes(child).unwrap(), 0);
        assert_eq!(meter.ledger.account(child).unwrap().heap_objects(), 0);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
