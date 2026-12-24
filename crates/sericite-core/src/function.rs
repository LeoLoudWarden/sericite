use crate::accounting::{AccountRoute, AllocationReceipt, Meter};
use crate::call_arguments::{ArgumentPack, CollectedArgument};
use crate::compiler::CompiledProgram;
use crate::diagnostic::{DiagnosticView, contract_violation, string_text};
use crate::dict::DictAccessJob;
use crate::error::{Error, ErrorKind};
use crate::heap::Handle;
use crate::home::HomeReference;
use crate::host_value::{HostResponse, ValueDecoder, ValueEncoder, parse_host_response};
use crate::isa::{CallContinuation, CaptureOperand, CodeUnit, ContractOperand, NativeFunction};
use crate::iteration::NextJob;
use crate::job::Progress;
use crate::metered::{CreatedObjects, MeteredVec};
use crate::module::CodeIdentity;
use crate::native::VmRunJob;
use crate::program::{ProgramContext, ProgramId};
use crate::record::{ContractCheckJob, resolve_contract};
use crate::sequence::{ListAppendJob, append_sequence_element};
use crate::trace::Trace;
use crate::value::{Contract, ReturnPayload, SequenceKind, Value};
use crate::vm::FinallyExit;

const FRAME_OVERHEAD_BYTES: u64 = 64;
const REGISTER_SLOT_BYTES: u64 = size_of::<Option<Value>>() as u64;
const ITERATOR_SLOT_BYTES: u64 = size_of::<Option<NextJob>>() as u64;
const CELL_SLOT_BYTES: u64 = size_of::<Handle>() as u64;
const ERROR_SLOT_BYTES: u64 = size_of::<Option<Error>>() as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameCode {
    Root(CodeIdentity),
    Function { home: CodeIdentity, definition: u32 },
}

impl FrameCode {
    pub(crate) fn home(self) -> CodeIdentity {
        match self {
            Self::Root(home) | Self::Function { home, .. } => home,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Frame {
    pub(crate) home: Option<HomeReference>,
    pub(crate) program: Option<ProgramId>,
    pub(crate) route: Option<AccountRoute>,
    pub(crate) foreign: bool,
    pub(crate) display_name: Option<Handle>,
    pub(crate) code: FrameCode,
    pub(crate) registers: Vec<Option<Value>>,
    pub(crate) pc: usize,
    pub(crate) iterators: Vec<Option<NextJob>>,
    pub(crate) cells: Vec<Handle>,
    pub(crate) errors: Vec<Option<Error>>,
    pub(crate) finally_exit: Option<FinallyExit>,
    pub(crate) register_count: usize,
    pub(crate) iterator_count: usize,
    pub(crate) receipts: Vec<AllocationReceipt>,
    pub(crate) continuation: Option<CallContinuation>,
    pub(crate) module_import: Option<Box<crate::import::ModuleImportJob>>,
    pub(crate) return_contract: Option<Contract>,
    pub(crate) caller: Option<Box<Frame>>,
}

impl Frame {
    pub(crate) fn allocate(
        code: FrameCode,
        unit: &CodeUnit,
        continuation: Option<CallContinuation>,
        return_contract: Option<Contract>,
        cell_count: usize,
        home: Option<HomeReference>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let register_count = unit.register_count as usize;
        let iterator_count = unit.iterator_count as usize;
        let estimated = FRAME_OVERHEAD_BYTES
            + register_count as u64 * REGISTER_SLOT_BYTES
            + iterator_count as u64 * ITERATOR_SLOT_BYTES
            + cell_count as u64 * CELL_SLOT_BYTES
            + unit.error_count as u64 * ERROR_SLOT_BYTES;
        let base = meter.allocate_scratch(estimated)?;
        let mut registers = Vec::new();
        let mut iterators = Vec::new();
        let mut cells = Vec::new();
        let mut errors = Vec::new();
        if registers.try_reserve_exact(register_count).is_err()
            || iterators.try_reserve_exact(iterator_count).is_err()
            || cells.try_reserve_exact(cell_count).is_err()
            || errors.try_reserve_exact(unit.error_count as usize).is_err()
        {
            meter.release_scratch(base);
            return Err(Error::internal("frame buffer allocation failed"));
        }
        let actual = FRAME_OVERHEAD_BYTES
            + registers.capacity() as u64 * REGISTER_SLOT_BYTES
            + iterators.capacity() as u64 * ITERATOR_SLOT_BYTES
            + cells.capacity() as u64 * CELL_SLOT_BYTES
            + errors.capacity() as u64 * ERROR_SLOT_BYTES;
        let mut receipts = vec![base];
        if actual > estimated {
            match meter.allocate_scratch(actual - estimated) {
                Ok(extra) => receipts.push(extra),
                Err(error) => {
                    for receipt in receipts {
                        meter.release_scratch(receipt);
                    }
                    return Err(error);
                }
            }
        }
        let program = home.as_ref().and_then(|home| home.state.borrow().program);
        Ok(Self {
            home,
            program,
            route: None,
            foreign: false,
            display_name: None,
            code,
            registers,
            pc: 0,
            iterators,
            cells,
            errors,
            finally_exit: None,
            register_count,
            iterator_count,
            receipts,
            continuation,
            module_import: None,
            return_contract,
            caller: None,
        })
    }

    pub(crate) fn initialize_step(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        if self.registers.len() < self.register_count {
            meter.work(1)?;
            self.registers.push(None);
            return Ok(false);
        }
        if self.iterators.len() < self.iterator_count {
            meter.work(1)?;
            self.iterators.push(None);
            return Ok(false);
        }
        if self.errors.len() < self.errors.capacity() {
            meter.work(1)?;
            self.errors.push(None);
            return Ok(false);
        }
        Ok(true)
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(mut import) = self.module_import.take() {
            import.abort(meter)?;
        }
        for job in self.iterators.drain(..).flatten() {
            job.abort(meter)?;
        }
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        let mut caller = self.caller.take();
        while let Some(mut frame) = caller {
            caller = frame.caller.take();
            frame.abort(meter)?;
        }
        Ok(())
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let mut caller = self.caller.take();
        while let Some(mut frame) = caller {
            caller = frame.caller.take();
        }
    }
}

impl Trace for Frame {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        let mut current = Some(self);
        while let Some(frame) = current {
            frame.home.trace_handles(visitor);
            frame.display_name.trace_handles(visitor);
            for value in frame.registers.iter().flatten() {
                value.trace_handles(visitor);
            }
            for job in frame.iterators.iter().flatten() {
                job.trace_handles(visitor);
            }
            for handle in &frame.cells {
                handle.trace_handles(visitor);
            }
            if let Some(contract) = frame.return_contract {
                contract.trace_handles(visitor);
            }
            frame.module_import.trace_handles(visitor);
            frame.finally_exit.trace_handles(visitor);
            current = frame.caller.as_deref();
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FunctionOperands {
    pub(crate) defaults_start: u32,
    pub(crate) defaults_len: usize,
    pub(crate) captures_start: u32,
    pub(crate) captures_len: usize,
    pub(crate) contracts_start: u32,
    pub(crate) contracts_len: usize,
}

#[derive(Debug)]
pub(crate) struct FunctionBuildJob {
    output: Handle,
    defaults_start: u32,
    defaults_len: usize,
    captures_start: u32,
    captures_len: usize,
    contracts_start: u32,
    contracts_len: usize,
    position: usize,
    created: MeteredVec<Handle>,
    finished: bool,
}

impl FunctionBuildJob {
    pub(crate) fn new(
        home: CodeIdentity,
        home_ref: HomeReference,
        definition: u32,
        operands: FunctionOperands,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let output = meter.allocate_function(
            home,
            home_ref,
            definition,
            operands.defaults_len,
            operands.captures_len,
            operands.contracts_len.saturating_sub(1),
        )?;
        Ok(Self {
            output,
            defaults_start: operands.defaults_start,
            defaults_len: operands.defaults_len,
            captures_start: operands.captures_start,
            captures_len: operands.captures_len,
            contracts_start: operands.contracts_start,
            contracts_len: operands.contracts_len,
            position: 0,
            created: MeteredVec::default(),
            finished: false,
        })
    }

    pub(crate) fn step_with(
        &mut self,
        registers: &[Option<Value>],
        operands: &[u32],
        cells: &[Handle],
        cell_operands: &[CaptureOperand],
        contracts: &[ContractOperand],
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("function build job has already finished"));
        }
        if self.position < self.defaults_len {
            let register = operands
                .get(self.defaults_start as usize + self.position)
                .copied()
                .ok_or_else(|| Error::internal("function default operand is out of bounds"))?;
            let value = registers
                .get(register as usize)
                .copied()
                .flatten()
                .ok_or_else(|| Error::name("undefined function default at runtime"))?;
            meter.work(1)?;
            meter.function_mut(self.output)?.defaults.push(value);
            self.position += 1;
            return Ok(Progress::Continue);
        }
        let capture = self.position - self.defaults_len;
        if capture < self.captures_len {
            let operand = cell_operands
                .get(self.captures_start as usize + capture)
                .copied()
                .ok_or_else(|| Error::internal("function capture operand is out of bounds"))?;
            let handle = match operand {
                CaptureOperand::Cell(cell) => cells
                    .get(cell as usize)
                    .copied()
                    .ok_or_else(|| Error::internal("function capture cell is out of bounds"))?,
                CaptureOperand::Value(register) => {
                    let value = registers
                        .get(register as usize)
                        .copied()
                        .flatten()
                        .ok_or_else(|| Error::internal("undefined capture value at runtime"))?;
                    let handle = meter.allocate_cell(Some(value))?;
                    if let Err(error) = self.created.push(handle, meter) {
                        meter.release(handle)?;
                        return Err(error);
                    }
                    handle
                }
            };
            meter.work(1)?;
            meter.function_mut(self.output)?.captures.push(handle);
            self.position += 1;
            return Ok(Progress::Continue);
        }
        let contract_index = self.position - self.defaults_len - self.captures_len;
        if contract_index < self.contracts_len {
            let operand = contracts
                .get(self.contracts_start as usize + contract_index)
                .copied()
                .ok_or_else(|| Error::internal("function contract operand is out of bounds"))?;
            let contract = resolve_contract(operand, registers)?;
            meter.work(1)?;
            if contract_index + 1 == self.contracts_len {
                meter.function_mut(self.output)?.return_contract = contract;
            } else {
                meter
                    .function_mut(self.output)?
                    .parameter_contracts
                    .push(contract);
            }
            self.position += 1;
            return Ok(Progress::Continue);
        }
        self.finished = true;
        Ok(Progress::Done(Value::Function(self.output)))
    }

    pub(crate) fn take_created(&mut self) -> Option<CreatedObjects> {
        if self.created.is_empty() && !self.created.has_receipt() {
            return None;
        }
        let (handles, receipt) = std::mem::take(&mut self.created).into_parts();
        Some(CreatedObjects { handles, receipt })
    }

    pub(crate) fn created_len(&self) -> usize {
        self.created.len() + 1
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let mut result = Ok(());
        let (handles, receipt) = std::mem::take(&mut self.created).into_parts();
        for handle in handles {
            result = result.and(meter.release(handle));
        }
        if let Some(receipt) = receipt {
            meter.release_scratch(receipt);
        }
        result.and(meter.release(self.output))
    }
}

impl Trace for FunctionBuildJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
        for handle in self.created.as_slice() {
            handle.trace_handles(visitor);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallPhase {
    InitializeBindings,
    InitializeKeywordTables,
    Collect,
    BindPositionals,
    BindKeywords,
    FillDefaults,
    AllocateRecord,
    CheckRecordFields,
    PrepareVarargs,
    CopyVarargs,
    AllocateFrame,
    InitializeFrame,
    AllocateLocalCells,
    CopyCaptures,
    CopyParameters,
    CheckParameters,
    HostRequest,
    HostResponse,
    NativeRequest,
    Done,
}

#[derive(Debug)]
pub(crate) struct PreparedCall {
    pub(crate) frame: Box<Frame>,
    pub(crate) created: Vec<Handle>,
}

#[derive(Debug)]
pub(crate) enum CallCompletion {
    Frame(PreparedCall),
    Payload {
        payload: ReturnPayload,
        created: Vec<Handle>,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct FunctionCallSpec {
    pub(crate) caller_home: Handle,
    pub(crate) session_home: Handle,
    pub(crate) continuation: CallContinuation,
    pub(crate) diagnostic_label: Option<u32>,
    pub(crate) operands_start: u32,
    pub(crate) operands_len: usize,
    pub(crate) depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCallView {
    pub call_id: u64,
    pub callback_id: u64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
enum Callable {
    Script(Handle),
    Schema(Handle),
    Native(NativeFunction),
    HostCallback {
        target: Handle,
        callback_id: u64,
    },
    NativeMethod {
        target: Handle,
        method: crate::isa::NativeMethod,
    },
}

impl Callable {
    fn target(self) -> Option<Handle> {
        match self {
            Self::Script(target)
            | Self::Schema(target)
            | Self::HostCallback { target, .. }
            | Self::NativeMethod { target, .. } => Some(target),
            Self::Native(_) => None,
        }
    }

    fn required_target(self) -> Result<Handle, Error> {
        self.target()
            .ok_or_else(|| Error::internal("callable target is missing"))
    }

    fn script_target(self) -> Option<Handle> {
        match self {
            Self::Script(target) => Some(target),
            _ => None,
        }
    }

    fn schema(self) -> Option<Handle> {
        match self {
            Self::Schema(schema) => Some(schema),
            _ => None,
        }
    }

    fn required_schema(self) -> Result<Handle, Error> {
        self.schema()
            .ok_or_else(|| Error::internal("schema call target is missing"))
    }

    fn native(self) -> Option<NativeFunction> {
        match self {
            Self::Native(function) => Some(function),
            _ => None,
        }
    }

    fn host_callback(self) -> Option<u64> {
        match self {
            Self::HostCallback { callback_id, .. } => Some(callback_id),
            _ => None,
        }
    }

    fn required_host_callback(self) -> Result<u64, Error> {
        self.host_callback()
            .ok_or_else(|| Error::internal("host callback target is missing"))
    }

    fn native_method(self) -> Option<crate::isa::NativeMethod> {
        match self {
            Self::NativeMethod { method, .. } => Some(method),
            _ => None,
        }
    }

    fn has_resolved_definition(self) -> bool {
        !matches!(self, Self::Script(_))
    }
}

#[derive(Debug, Clone, Copy)]
struct BindingPlan {
    positional_consumed: usize,
    rest_len: usize,
}

impl BindingPlan {
    fn new(positional_len: usize, fixed_len: usize) -> Self {
        let positional_consumed = positional_len.min(fixed_len);
        Self {
            positional_consumed,
            rest_len: positional_len - positional_consumed,
        }
    }
}

#[derive(Debug)]
pub(crate) struct FunctionCallJob {
    callable: Callable,
    definition: u32,
    foreign: bool,
    diagnostic_label: Option<u32>,
    record: Option<Handle>,
    contract_check: Option<ContractCheckJob>,
    contract_value: Option<Value>,
    continuation: CallContinuation,
    arguments: ArgumentPack,
    phase: CallPhase,
    keywords: Handle,
    varargs: Option<Handle>,
    binding_plan: Option<BindingPlan>,
    kwargs: Option<Handle>,
    created: Vec<Handle>,
    append: Option<ListAppendJob>,
    commit_argument: bool,
    write: Option<DictAccessJob>,
    reject_duplicate_write: bool,
    bindings: Vec<Option<Value>>,
    bindings_receipt: Option<AllocationReceipt>,
    positional_index: usize,
    keyword_index: usize,
    keyword_candidate: usize,
    keyword_byte_index: usize,
    default_index: usize,
    varargs_index: usize,
    frame: Option<Frame>,
    local_cell_index: usize,
    capture_index: usize,
    parameter_index: usize,
    native_call: Option<Box<crate::native::NativeCallJob>>,
    host_call_id: Option<u64>,
    host_encoder: Option<ValueEncoder>,
    host_decoder: Option<ValueDecoder>,
    host_error: Option<Error>,
    host_name: Option<String>,
    host_io: bool,
}

impl FunctionCallJob {
    pub(crate) fn new(
        target: Value,
        spec: FunctionCallSpec,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Self::new_inner(Some(target), None, spec, program, context, meter)
    }

    pub(crate) fn new_native(
        function: NativeFunction,
        spec: FunctionCallSpec,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Self::new_inner(None, Some(function), spec, program, context, meter)
    }

    fn new_inner(
        target: Option<Value>,
        native_function: Option<NativeFunction>,
        spec: FunctionCallSpec,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let FunctionCallSpec {
            caller_home,
            session_home,
            continuation,
            diagnostic_label,
            operands_start,
            operands_len,
            depth,
        } = spec;
        meter.work(1)?;
        let callable = match (target, native_function) {
            (Some(Value::Function(target)), None) => {
                let function = meter.function(target)?;
                match (function.host_callback, function.native_method) {
                    (Some(callback_id), None) => Callable::HostCallback {
                        target,
                        callback_id,
                    },
                    (None, Some(method)) => Callable::NativeMethod { target, method },
                    (None, None) => Callable::Script(target),
                    (Some(_), Some(_)) => {
                        return Err(Error::internal("function has multiple callable roles"));
                    }
                }
            }
            (Some(Value::Schema(schema)), None) => Callable::Schema(schema),
            (None, Some(function)) => Callable::Native(function),
            _ => return Err(Error::type_error("value is not callable")),
        };
        if !matches!(callable, Callable::Schema(_) | Callable::Native(_)) {
            let target = callable
                .target()
                .ok_or_else(|| Error::internal("callable target is missing"))?;
            let home = meter.function(target)?.home_ref.state.borrow();
            if !home.alive {
                return Err(Error::new(
                    crate::error::ErrorKind::RuntimeError,
                    "VM home has been disposed",
                ));
            }
        }
        let code_home = if matches!(callable, Callable::Schema(_) | Callable::Native(_)) {
            caller_home
        } else {
            let target = callable
                .target()
                .ok_or_else(|| Error::internal("callable target is missing"))?;
            meter.function(target)?.home_ref.handle
        };
        let foreign = !matches!(callable, Callable::Native(_))
            && DiagnosticView::new(session_home).hides_definition(code_home);
        let diagnostic_label = if foreign { None } else { diagnostic_label };
        let (definition_index, parameter_count, has_kwargs) = match callable {
            Callable::HostCallback { .. } | Callable::NativeMethod { .. } | Callable::Native(_) => {
                (u32::MAX, 0, false)
            }
            Callable::Schema(schema) => (u32::MAX, meter.schema(schema)?.fields.len(), false),
            Callable::Script(target) => {
                let home = meter.function(target)?.home;
                let program = if home == program.identity() {
                    program
                } else if let Some(program) = context.get(home) {
                    program
                } else {
                    meter.programs.get(home)?
                };
                if program.identity() != home {
                    return Err(Error::internal("function home program is unavailable"));
                }
                let definition_index = meter.function(target)?.definition;
                let definition = program.function_definition(definition_index)?;
                (
                    definition_index,
                    definition.parameters.len(),
                    definition.kwargs.is_some(),
                )
            }
        };
        if matches!(callable, Callable::Script(_)) {
            meter.check_frames(depth)?;
        }
        let argument_home = match callable {
            Callable::Script(target)
            | Callable::HostCallback { target, .. }
            | Callable::NativeMethod { target, .. } => {
                Some(meter.function(target)?.home_ref.clone())
            }
            Callable::Schema(_) | Callable::Native(_) => None,
        };
        let mut created = Vec::new();
        created
            .try_reserve_exact(operands_len + 4)
            .map_err(|_| Error::internal("call ownership allocation failed"))?;
        let arguments = ArgumentPack::new(operands_start, operands_len, argument_home, meter)?;
        let table_capacity = operands_len
            .checked_mul(2)
            .and_then(|value| value.checked_next_power_of_two())
            .unwrap_or(1);
        let keywords = match meter.allocate_dict(operands_len, table_capacity) {
            Ok(handle) => handle,
            Err(error) => {
                arguments.abort(meter)?;
                return Err(error);
            }
        };
        let kwargs = if has_kwargs {
            match meter.allocate_dict(operands_len, table_capacity) {
                Ok(handle) => Some(handle),
                Err(error) => {
                    arguments.abort(meter)?;
                    meter.release(keywords)?;
                    return Err(error);
                }
            }
        } else {
            None
        };
        let requested_bytes = parameter_count as u64 * size_of::<Option<Value>>() as u64;
        let base = match meter.allocate_scratch(requested_bytes) {
            Ok(receipt) => receipt,
            Err(error) => {
                arguments.abort(meter)?;
                meter.release(keywords)?;
                if let Some(kwargs) = kwargs {
                    meter.release(kwargs)?;
                }
                return Err(error);
            }
        };
        let mut bindings = Vec::new();
        if bindings.try_reserve_exact(parameter_count).is_err() {
            meter.release_scratch(base);
            arguments.abort(meter)?;
            meter.release(keywords)?;
            if let Some(kwargs) = kwargs {
                meter.release(kwargs)?;
            }
            return Err(Error::internal("call binding allocation failed"));
        }
        let actual_bytes = bindings.capacity() as u64 * size_of::<Option<Value>>() as u64;
        let bindings_receipt = if actual_bytes > requested_bytes {
            let extra = match meter.allocate_scratch(actual_bytes - requested_bytes) {
                Ok(receipt) => receipt,
                Err(error) => {
                    meter.release_scratch(base);
                    arguments.abort(meter)?;
                    meter.release(keywords)?;
                    if let Some(kwargs) = kwargs {
                        meter.release(kwargs)?;
                    }
                    return Err(error);
                }
            };
            AllocationReceipt {
                route: extra.route.clone(),
                bytes: actual_bytes,
                objects: 0,
            }
        } else {
            base
        };
        created.push(keywords);
        if let Some(kwargs) = kwargs {
            created.push(kwargs);
        }
        Ok(Self {
            callable,
            definition: definition_index,
            foreign,
            diagnostic_label,
            record: None,
            contract_check: None,
            contract_value: None,
            continuation,
            arguments,
            phase: CallPhase::InitializeBindings,
            keywords,
            varargs: None,
            binding_plan: None,
            kwargs,
            created,
            append: None,
            commit_argument: false,
            write: None,
            reject_duplicate_write: false,
            bindings,
            bindings_receipt: Some(bindings_receipt),
            positional_index: 0,
            keyword_index: 0,
            keyword_candidate: 0,
            keyword_byte_index: 0,
            default_index: 0,
            varargs_index: 0,
            frame: None,
            local_cell_index: 0,
            capture_index: 0,
            parameter_index: 0,
            native_call: None,
            host_call_id: None,
            host_encoder: None,
            host_decoder: None,
            host_error: None,
            host_name: None,
            host_io: false,
        })
    }

    pub(crate) fn new_output_writer(
        target: Handle,
        text: Handle,
        spec: FunctionCallSpec,
        host_io: bool,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let mut job = Self::new(Value::Function(target), spec, program, context, meter)?;
        job.arguments.push_leading(Value::String(text));
        job.host_io = host_io;
        Ok(job)
    }

    pub(crate) fn continuation(&self) -> CallContinuation {
        self.continuation
    }

    fn take_created(&mut self) -> Vec<Handle> {
        let mut created = self.arguments.take_created();
        created.append(&mut self.created);
        created
    }

    fn release_bindings(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let receipt = self
            .bindings_receipt
            .take()
            .ok_or_else(|| Error::internal("call bindings receipt is missing"))?;
        meter.release_scratch(receipt);
        Ok(())
    }

    pub(crate) fn needs_native_home(&self) -> bool {
        self.phase == CallPhase::NativeRequest
            && self.native_call.is_none()
            && self.callable.native().is_some()
    }

    pub(crate) fn prepare_expanded_native(
        &mut self,
        home: &HomeReference,
        program: &CompiledProgram,
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if !self.needs_native_home() {
            return Err(Error::internal(
                "expanded native call does not need caller preparation",
            ));
        }
        let function = self
            .callable
            .native()
            .ok_or_else(|| Error::internal("expanded native function is missing"))?;
        self.native_call = Some(Box::new(
            crate::native::NativeCallJob::call_expanded_with_home(
                function,
                self.diagnostic_label,
                self.arguments.positionals,
                self.keywords,
                Some((home, program, registers)),
                meter,
            )?,
        ));
        Ok(())
    }

    pub(crate) fn take_expanded_native(
        &mut self,
    ) -> Result<(Box<crate::native::NativeCallJob>, Vec<Handle>), Error> {
        if self.phase != CallPhase::NativeRequest || self.callable.native().is_none() {
            return Err(Error::internal("expanded native job is not ready"));
        }
        let job = self
            .native_call
            .take()
            .ok_or_else(|| Error::internal("expanded native job is missing"))?;
        self.phase = CallPhase::Done;
        Ok((job, self.take_created()))
    }

    pub(crate) fn take_delegated_vm(&mut self, target: Handle) -> Result<Box<VmRunJob>, Error> {
        self.native_call
            .as_deref_mut()
            .ok_or_else(|| Error::internal("bound native VM call is missing"))?
            .take_delegated_vm(target)
    }

    pub(crate) fn restore_delegated_vm(
        &mut self,
        child: &mut Option<Box<VmRunJob>>,
    ) -> Result<(), Error> {
        self.native_call
            .as_deref_mut()
            .ok_or_else(|| Error::internal("bound native VM call is missing"))?
            .restore_delegated_vm(child)
    }

    pub(crate) fn takes_workspace(&self) -> bool {
        self.native_call
            .as_ref()
            .is_some_and(|call| call.takes_workspace())
    }

    pub(crate) fn trace_native_with_programs(
        &self,
        programs: &crate::program::ProgramStore,
        visitor: &mut dyn FnMut(Handle),
    ) {
        if let Some(call) = &self.native_call {
            call.trace_with_programs(programs, visitor);
        }
    }

    pub(crate) fn host_call(&self) -> Option<HostCallView> {
        if let Some(call) = &self.native_call
            && let Some(host_call) = call.host_call()
        {
            return Some(host_call);
        }
        if self.phase != CallPhase::HostResponse
            || self.host_decoder.is_some()
            || self.host_error.is_some()
        {
            return None;
        }
        let encoder = self.host_encoder.as_ref()?;
        Some(HostCallView {
            call_id: self.host_call_id?,
            callback_id: self.callable.host_callback()?,
            payload: encoder.output.clone(),
        })
    }

    pub(crate) fn complete_host_call(
        &mut self,
        call_id: u64,
        response: &[u8],
    ) -> Result<(), Error> {
        if let Some(call) = &mut self.native_call {
            return call.complete_host_call(call_id, response);
        }
        if self.phase != CallPhase::HostResponse || self.host_call_id != Some(call_id) {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "host call response does not match the pending call",
            ));
        }
        if self.host_decoder.is_some() || self.host_error.is_some() {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "host call already has a response",
            ));
        }
        match parse_host_response(response)? {
            HostResponse::Value(decoder) => self.host_decoder = Some(decoder),
            HostResponse::ContractFailure { kind, message } => {
                let kind = if self.host_io {
                    ErrorKind::from_host(&kind)
                } else {
                    ErrorKind::from_filter(&kind).filter(|kind| {
                        !matches!(
                            kind,
                            ErrorKind::HostError
                                | ErrorKind::InternalError
                                | ErrorKind::CompileResourceExhausted
                        )
                    })
                };
                let Some(kind) = kind else {
                    return Err(Error::new(
                        ErrorKind::AddonError,
                        "host error kind is invalid",
                    ));
                };
                let message_kind = if self.host_io {
                    "host virtual IO failed"
                } else {
                    "host addon failed"
                };
                self.host_error = Some(Error::new(kind, message_kind).with_diagnostic(message));
            }
            HostResponse::HostFailure { exception_type } => {
                if self.host_io {
                    self.host_error = Some(Error::internal("internal runtime error"));
                } else {
                    let name = self.host_name.as_deref().unwrap_or("addon");
                    self.host_error = Some(
                        Error::new(ErrorKind::HostError, "host addon failed").with_diagnostic(
                            format!("host addon '{name}' failed with {exception_type}"),
                        ),
                    );
                }
            }
        }
        Ok(())
    }

    fn step_native_request(
        &mut self,
        call_site: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<CallCompletion>, Error> {
        if self.native_call.is_none() {
            match self.callable {
                Callable::NativeMethod { target, method } => {
                    let function = meter.function(target)?;
                    let capture = *function
                        .captures
                        .first()
                        .ok_or_else(|| Error::internal("native receiver capture is missing"))?;
                    let receiver = meter
                        .cell(capture)?
                        .value
                        .ok_or_else(|| Error::internal("native receiver is uninitialized"))?;
                    self.native_call = Some(Box::new(crate::native::NativeCallJob::method_bound(
                        method,
                        receiver,
                        self.arguments.positionals,
                        self.keywords,
                        meter,
                    )?));
                }
                Callable::Native(_) => {
                    return Err(Error::internal(
                        "expanded native caller preparation is missing",
                    ));
                }
                _ => return Err(Error::internal("native call target is invalid")),
            }
            return Ok(Progress::Continue);
        }
        let call = self
            .native_call
            .as_mut()
            .ok_or_else(|| Error::internal("native call job is missing"))?;
        match call.step_bound(call_site, context, meter)? {
            Progress::Continue => {}
            Progress::Done(payload) => {
                if let Some(created) = call.take_created() {
                    self.created.extend(created.handles);
                    if let Some(receipt) = created.receipt {
                        meter.release_scratch(receipt);
                    }
                }
                if matches!(
                    self.callable.native_method(),
                    Some(
                        crate::isa::NativeMethod::VmRun
                            | crate::isa::NativeMethod::VmExec
                            | crate::isa::NativeMethod::VmStdout
                            | crate::isa::NativeMethod::VmTakeFs
                    )
                ) && let ReturnPayload::Value(value) = payload
                    && let Some(handle) = value.as_handle()
                {
                    self.created.push(handle);
                }
                self.phase = CallPhase::Done;
                self.release_bindings(meter)?;
                return Ok(Progress::Done(CallCompletion::Payload {
                    payload,
                    created: self.take_created(),
                }));
            }
        }
        Ok(Progress::Continue)
    }

    fn call_name(&self, definition_name: &str, meter: &mut Meter<'_>) -> Result<String, Error> {
        if !self.foreign {
            return Ok(definition_name.to_owned());
        }
        match meter
            .function(self.callable.required_target()?)?
            .granted_name
        {
            Some(name) => string_text(name, meter),
            None => Ok("function".to_owned()),
        }
    }

    fn argument_error(&self, message: &'static str) -> Error {
        if self.callable.schema().is_some() {
            Error::contract(message)
        } else {
            Error::arity(message)
        }
    }

    fn schema_call_name(&self, program: &CompiledProgram) -> String {
        format!(
            "{}()",
            program
                .diagnostic_name(self.diagnostic_label)
                .unwrap_or("schema")
        )
    }

    fn schema_field_error(
        &self,
        action: &str,
        field: Handle,
        quoted: bool,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Error, Error> {
        let field = string_text(field, meter)?;
        let suffix = if quoted { "'" } else { "" };
        Ok(Error::contract_diagnostic(format!(
            "{} {action}{field}{suffix}",
            self.schema_call_name(program)
        )))
    }

    fn start_write(
        &mut self,
        target: Handle,
        key: Value,
        value: Value,
        reject_duplicate: bool,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if !matches!(key, Value::String(_)) {
            return Err(Error::type_error("keyword keys must be strings"));
        }
        self.write = Some(DictAccessJob::set(target, key, value, meter)?);
        self.reject_duplicate_write = reject_duplicate;
        Ok(())
    }

    fn finish_write(
        &mut self,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<bool, Error> {
        let matched = self
            .write
            .as_ref()
            .and_then(DictAccessJob::matched)
            .unwrap_or(false);
        let key = self.write.as_ref().map(|job| job.key());
        self.write = None;
        if self.reject_duplicate_write && matched {
            if self.callable.schema().is_some() {
                return Err(self.schema_field_error(
                    "got multiple values for field '",
                    key.and_then(Value::as_string)
                        .ok_or_else(|| Error::internal("duplicate keyword key is missing"))?,
                    true,
                    program,
                    meter,
                )?);
            }
            return Err(self.argument_error("keyword argument was provided more than once"));
        }
        Ok(matched)
    }

    pub(crate) fn step_with(
        &mut self,
        unit: &CodeUnit,
        registers: &[Option<Value>],
        program: &CompiledProgram,
        call_site: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<CallCompletion>, Error> {
        if self.phase == CallPhase::NativeRequest {
            return self.step_native_request(call_site, context, meter);
        }
        let Some(target) = self.callable.script_target() else {
            return self.step_with_resolved(unit, registers, program, call_site, context, meter);
        };
        let id = meter.function(target)?.home;
        if id == program.identity() {
            return self.step_with_resolved(unit, registers, program, call_site, context, meter);
        }
        if let Some(home) = context.get(id) {
            return self.step_with_resolved(unit, registers, home, call_site, context, meter);
        }
        let home = meter.take_program(id)?;
        let result = self.step_with_resolved(unit, registers, &home, call_site, context, meter);
        meter.restore_program(home);
        result
    }

    fn step_with_resolved(
        &mut self,
        unit: &CodeUnit,
        registers: &[Option<Value>],
        program: &CompiledProgram,
        call_site: &CompiledProgram,
        _context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<CallCompletion>, Error> {
        if self.phase == CallPhase::Done {
            return Err(Error::internal("function call job has already finished"));
        }
        let definition_program = if self.callable.has_resolved_definition() {
            program
        } else {
            let target = self
                .callable
                .script_target()
                .ok_or_else(|| Error::internal("script call target is missing"))?;
            let home = meter.function(target)?.home;
            if program.identity() != home {
                return Err(Error::internal("function home program is unavailable"));
            }
            program
        };
        let definition = if self.callable.has_resolved_definition() {
            None
        } else {
            Some(definition_program.function_definition(self.definition)?)
        };
        let script_definition =
            || definition.ok_or_else(|| Error::internal("script function metadata is missing"));
        let parameter_count = match self.callable {
            Callable::HostCallback { .. } | Callable::NativeMethod { .. } | Callable::Native(_) => {
                0
            }
            Callable::Schema(schema) => meter.schema(schema)?.fields.len(),
            Callable::Script(_) => definition
                .ok_or_else(|| Error::internal("script function metadata is missing"))?
                .parameters
                .len(),
        };
        if let Some(job) = &mut self.contract_check {
            match job.step(meter)? {
                Progress::Continue => return Ok(Progress::Continue),
                Progress::Done(false) => {
                    if self.phase == CallPhase::CheckRecordFields {
                        let field = meter.schema(self.callable.required_schema()?)?.fields
                            [self.positional_index];
                        let name = string_text(field.name, meter)?;
                        return Err(contract_violation(
                            &format!("field {name}"),
                            field.contract,
                            call_site.diagnostic_name(
                                call_site.diagnostic_field_label(self.diagnostic_label, &name),
                            ),
                            self.contract_value
                                .ok_or_else(|| Error::internal("contract value is missing"))?,
                            meter,
                        )?);
                    }
                    let definition = script_definition()?;
                    let contract = meter
                        .function(self.callable.required_target()?)?
                        .parameter_contracts
                        .get(self.parameter_index)
                        .copied()
                        .flatten()
                        .ok_or_else(|| Error::internal("parameter contract is missing"))?;
                    let call_name = self.call_name(&definition.name, meter)?;
                    let location = if self.foreign {
                        format!("argument of {call_name}")
                    } else {
                        let parameter_name = if self.parameter_index < definition.parameters.len() {
                            &definition.parameters[self.parameter_index]
                        } else if definition.varargs == Some(self.parameter_index) {
                            definition.varargs_name.as_ref().ok_or_else(|| {
                                Error::internal("varargs parameter name is missing")
                            })?
                        } else {
                            definition.kwargs_name.as_ref().ok_or_else(|| {
                                Error::internal("kwargs parameter name is missing")
                            })?
                        };
                        format!("argument {parameter_name} of {call_name}")
                    };
                    let label = if self.foreign {
                        None
                    } else {
                        definition_program
                            .diagnostic_name(definition.parameter_labels[self.parameter_index])
                    };
                    return Err(contract_violation(
                        &location,
                        contract,
                        label,
                        self.contract_value
                            .ok_or_else(|| Error::internal("contract value is missing"))?,
                        meter,
                    )?);
                }
                Progress::Done(true) => {
                    self.contract_check = None;
                    let value = self
                        .contract_value
                        .take()
                        .ok_or_else(|| Error::internal("contract value is missing"))?;
                    if self.phase == CallPhase::CheckRecordFields {
                        meter
                            .record_mut(
                                self.record
                                    .ok_or_else(|| Error::internal("call record is missing"))?,
                            )?
                            .fields
                            .push(value);
                        self.bindings[self.positional_index] = None;
                        self.positional_index += 1;
                    } else {
                        self.parameter_index += 1;
                    }
                    return Ok(Progress::Continue);
                }
            }
        }
        if let Some(job) = &mut self.append {
            if job.step(meter)? == Progress::Done(()) {
                self.append = None;
                if self.commit_argument {
                    self.arguments.commit();
                    self.commit_argument = false;
                }
            }
            return Ok(Progress::Continue);
        }
        if let Some(job) = &mut self.write {
            if job.step(meter)? == Progress::Done(Value::None) {
                self.finish_write(call_site, meter)?;
                if self.commit_argument {
                    self.arguments.commit();
                    self.commit_argument = false;
                }
            }
            return Ok(Progress::Continue);
        }
        match self.phase {
            CallPhase::InitializeBindings => {
                if self.bindings.len() == parameter_count {
                    self.phase = CallPhase::InitializeKeywordTables;
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                self.bindings.push(None);
            }
            CallPhase::InitializeKeywordTables => {
                let keywords_ready = meter.dict(self.keywords)?.table.len()
                    == meter.dict(self.keywords)?.table.capacity();
                let kwargs_ready = self.kwargs.is_none_or(|handle| {
                    meter
                        .dict(handle)
                        .is_ok_and(|dict| dict.table.len() == dict.table.capacity())
                });
                if keywords_ready && kwargs_ready {
                    self.phase = CallPhase::Collect;
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                if !keywords_ready {
                    meter.dict_mut(self.keywords)?.table.push(None);
                } else if let Some(kwargs) = self.kwargs {
                    meter.dict_mut(kwargs)?.table.push(None);
                }
            }
            CallPhase::Collect => {
                match self
                    .arguments
                    .step_with(&unit.call_operands, registers, meter)?
                {
                    Progress::Continue => {}
                    Progress::Done(Some(CollectedArgument::Positional(value))) => {
                        self.commit_argument = true;
                        self.append = Some(ListAppendJob::new(
                            self.arguments.positionals,
                            value,
                            meter,
                        )?);
                    }
                    Progress::Done(Some(CollectedArgument::ExpandedPositional(value))) => {
                        self.commit_argument = false;
                        self.append = Some(ListAppendJob::new(
                            self.arguments.positionals,
                            value,
                            meter,
                        )?);
                    }
                    Progress::Done(Some(CollectedArgument::Keyword { key, value })) => {
                        self.commit_argument = true;
                        self.start_write(self.keywords, key, value, true, meter)?;
                    }
                    Progress::Done(Some(CollectedArgument::ExpandedKeyword { key, value })) => {
                        self.commit_argument = false;
                        self.start_write(self.keywords, key, value, true, meter)?;
                    }
                    Progress::Done(None) => {
                        if self.callable.native().is_some() {
                            self.release_bindings(meter)?;
                        }
                        self.phase = if self.callable.native().is_some()
                            || self.callable.native_method().is_some()
                        {
                            CallPhase::NativeRequest
                        } else if self.callable.host_callback().is_some() {
                            CallPhase::HostRequest
                        } else {
                            CallPhase::BindPositionals
                        };
                    }
                }
            }
            CallPhase::BindPositionals => {
                let length = meter.sequence(self.arguments.positionals)?.elements.len();
                if self.positional_index == length {
                    self.phase = CallPhase::BindKeywords;
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                let value =
                    meter.sequence(self.arguments.positionals)?.elements[self.positional_index];
                if self.positional_index < parameter_count {
                    self.bindings[self.positional_index] = Some(value);
                } else if definition.is_none_or(|definition| definition.varargs.is_none()) {
                    if self.callable.schema().is_some() {
                        return Err(Error::contract_diagnostic(format!(
                            "{} takes {} positional argument(s), got {}",
                            self.schema_call_name(call_site),
                            parameter_count,
                            length
                        )));
                    }
                    return Err(self.argument_error("too many positional arguments"));
                }
                self.positional_index += 1;
            }
            CallPhase::BindKeywords => {
                let entry = meter
                    .dict(self.keywords)?
                    .entries
                    .get(self.keyword_index)
                    .map(|entry| (entry.key, entry.value));
                let Some((_, value)) = entry else {
                    self.phase = CallPhase::FillDefaults;
                    return Ok(Progress::Continue);
                };
                if self.keyword_candidate == parameter_count {
                    if definition.is_none_or(|definition| definition.kwargs.is_none()) {
                        if self.callable.schema().is_some() {
                            let key = meter.dict(self.keywords)?.entries[self.keyword_index].key;
                            return Err(self.schema_field_error(
                                "got unexpected field '",
                                key.as_string().ok_or_else(|| {
                                    Error::internal("keyword key is not a string")
                                })?,
                                true,
                                call_site,
                                meter,
                            )?);
                        }
                        return Err(self.argument_error("unexpected keyword argument"));
                    }
                    let key = meter.dict(self.keywords)?.entries[self.keyword_index].key;
                    let target = self.kwargs.ok_or_else(|| {
                        Error::internal("variadic keyword destination is missing")
                    })?;
                    self.start_write(target, key, value, false, meter)?;
                    self.keyword_index += 1;
                    self.keyword_candidate = 0;
                    self.keyword_byte_index = 0;
                    return Ok(Progress::Continue);
                }
                let key = meter.dict(self.keywords)?.entries[self.keyword_index].key;
                let key_handle = key
                    .as_string()
                    .ok_or_else(|| Error::internal("keyword key is not a string"))?;
                let candidate = match definition {
                    Some(definition) => definition.parameters[self.keyword_candidate].as_bytes(),
                    None => {
                        let name = meter.schema(self.callable.required_schema()?)?.fields
                            [self.keyword_candidate]
                            .name;
                        meter.string(name)?.as_bytes()
                    }
                };
                let key_length = meter.string(key_handle)?.as_bytes().len();
                if key_length != candidate.len() {
                    meter.work(1)?;
                    self.keyword_candidate += 1;
                    self.keyword_byte_index = 0;
                    return Ok(Progress::Continue);
                }
                if self.keyword_byte_index < candidate.len() {
                    let matches = meter.string(key_handle)?.as_bytes()[self.keyword_byte_index]
                        == candidate[self.keyword_byte_index];
                    meter.work(1)?;
                    self.keyword_byte_index += 1;
                    if !matches {
                        self.keyword_candidate += 1;
                        self.keyword_byte_index = 0;
                    }
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                if self.bindings[self.keyword_candidate].is_some() {
                    if self.callable.schema().is_some() {
                        return Err(self.schema_field_error(
                            "got multiple values for field '",
                            key_handle,
                            true,
                            call_site,
                            meter,
                        )?);
                    }
                    return Err(self.argument_error("argument was bound more than once"));
                }
                self.bindings[self.keyword_candidate] = Some(value);
                self.keyword_index += 1;
                self.keyword_candidate = 0;
                self.keyword_byte_index = 0;
            }
            CallPhase::FillDefaults => {
                if self.default_index == parameter_count {
                    self.phase = if self.callable.host_callback().is_some() {
                        CallPhase::HostRequest
                    } else if self.callable.schema().is_some() {
                        CallPhase::AllocateRecord
                    } else if script_definition()?.varargs.is_some() {
                        CallPhase::PrepareVarargs
                    } else {
                        CallPhase::AllocateFrame
                    };
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                if self.bindings[self.default_index].is_none() {
                    if let Some(schema) = self.callable.schema() {
                        let field = meter.schema(schema)?.fields[self.default_index].name;
                        return Err(self.schema_field_error(
                            "missing field(s): ",
                            field,
                            false,
                            call_site,
                            meter,
                        )?);
                    }
                    let definition = script_definition()?;
                    if self.default_index < definition.required {
                        return Err(Error::arity("missing required argument"));
                    }
                    let default = meter
                        .function(self.callable.required_target()?)?
                        .defaults
                        .get(self.default_index - definition.required)
                        .copied()
                        .ok_or_else(|| Error::internal("function default is missing"))?;
                    self.bindings[self.default_index] = Some(default);
                }
                self.default_index += 1;
            }
            CallPhase::AllocateRecord => {
                let output =
                    meter.allocate_record(self.callable.required_schema()?, parameter_count)?;
                self.created.push(output);
                self.record = Some(output);
                self.positional_index = 0;
                self.phase = CallPhase::CheckRecordFields;
            }
            CallPhase::CheckRecordFields => {
                if self.positional_index == parameter_count {
                    self.phase = CallPhase::Done;
                    self.release_bindings(meter)?;
                    return Ok(Progress::Done(CallCompletion::Payload {
                        payload: ReturnPayload::Value(Value::Record(
                            self.record
                                .ok_or_else(|| Error::internal("call record is missing"))?,
                        )),
                        created: self.take_created(),
                    }));
                }
                let value = self.bindings[self.positional_index]
                    .take()
                    .ok_or_else(|| Error::internal("record field binding is missing"))?;
                let contract = meter.schema(self.callable.required_schema()?)?.fields
                    [self.positional_index]
                    .contract;
                self.contract_value = Some(value);
                self.contract_check = Some(ContractCheckJob::new(value, contract));
            }
            CallPhase::PrepareVarargs => {
                let length = meter.sequence(self.arguments.positionals)?.elements.len();
                let plan = *self
                    .binding_plan
                    .get_or_insert_with(|| BindingPlan::new(length, parameter_count));
                let output = meter.allocate_sequence(SequenceKind::Tuple, plan.rest_len)?;
                self.created.push(output);
                self.varargs = Some(output);
                self.phase = CallPhase::CopyVarargs;
            }
            CallPhase::CopyVarargs => {
                let output = self
                    .varargs
                    .ok_or_else(|| Error::internal("varargs tuple is missing"))?;
                let plan = self
                    .binding_plan
                    .ok_or_else(|| Error::internal("varargs binding plan is missing"))?;
                if self.varargs_index == plan.rest_len {
                    self.phase = CallPhase::AllocateFrame;
                    return Ok(Progress::Continue);
                }
                let source_index = plan
                    .positional_consumed
                    .checked_add(self.varargs_index)
                    .ok_or_else(|| Error::internal("varargs source index overflow"))?;
                let value = meter
                    .sequence(self.arguments.positionals)?
                    .elements
                    .get(source_index)
                    .copied()
                    .ok_or_else(|| Error::internal("varargs source is out of bounds"))?;
                meter.work(1)?;
                append_sequence_element(meter, output, value)?;
                self.varargs_index += 1;
            }
            CallPhase::AllocateFrame => {
                let cell_count =
                    script_definition()?.code.variables.len() + script_definition()?.captures.len();
                self.frame = Some(Frame::allocate(
                    FrameCode::Function {
                        home: meter.function(self.callable.required_target()?)?.home,
                        definition: self.definition,
                    },
                    &script_definition()?.code,
                    Some(self.continuation),
                    meter
                        .function(self.callable.required_target()?)?
                        .return_contract,
                    cell_count,
                    Some(
                        meter
                            .function(self.callable.required_target()?)?
                            .home_ref
                            .clone(),
                    ),
                    meter,
                )?);
                self.frame
                    .as_mut()
                    .ok_or_else(|| Error::internal("call frame is missing"))?
                    .display_name = meter
                    .function(self.callable.required_target()?)?
                    .granted_name;
                self.phase = CallPhase::InitializeFrame;
            }
            CallPhase::InitializeFrame => {
                if self
                    .frame
                    .as_mut()
                    .ok_or_else(|| Error::internal("call frame is missing"))?
                    .initialize_step(meter)?
                {
                    self.phase = CallPhase::AllocateLocalCells;
                }
            }
            CallPhase::AllocateLocalCells => {
                if self.local_cell_index == script_definition()?.code.variables.len() {
                    self.phase = CallPhase::CopyCaptures;
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                let cell = meter.allocate_cell(None)?;
                self.created.push(cell);
                self.frame
                    .as_mut()
                    .ok_or_else(|| Error::internal("call frame is missing"))?
                    .cells
                    .push(cell);
                self.local_cell_index += 1;
            }
            CallPhase::CopyCaptures => {
                let captures = meter
                    .function(self.callable.required_target()?)?
                    .captures
                    .len();
                if self.capture_index == captures {
                    self.phase = CallPhase::CopyParameters;
                    return Ok(Progress::Continue);
                }
                let cell =
                    meter.function(self.callable.required_target()?)?.captures[self.capture_index];
                meter.work(1)?;
                self.frame
                    .as_mut()
                    .ok_or_else(|| Error::internal("call frame is missing"))?
                    .cells
                    .push(cell);
                self.capture_index += 1;
            }
            CallPhase::CopyParameters => {
                let count = parameter_count
                    + usize::from(script_definition()?.varargs.is_some())
                    + usize::from(script_definition()?.kwargs.is_some());
                if self.parameter_index == count {
                    self.parameter_index = 0;
                    self.phase = CallPhase::CheckParameters;
                    return Ok(Progress::Continue);
                }
                let value = if self.parameter_index < parameter_count {
                    self.bindings[self.parameter_index]
                        .take()
                        .ok_or_else(|| Error::internal("bound parameter is missing"))?
                } else if script_definition()?.varargs == Some(self.parameter_index) {
                    Value::Tuple(
                        self.varargs
                            .ok_or_else(|| Error::internal("varargs tuple is missing"))?,
                    )
                } else if script_definition()?.kwargs == Some(self.parameter_index) {
                    Value::Dict(
                        self.kwargs
                            .ok_or_else(|| Error::internal("kwargs dictionary is missing"))?,
                    )
                } else {
                    return Err(Error::internal("parameter storage mapping is invalid"));
                };
                let cell = self
                    .frame
                    .as_ref()
                    .ok_or_else(|| Error::internal("call frame is missing"))?
                    .cells[self.parameter_index];
                meter.work(1)?;
                meter.cell_mut(cell)?.value = Some(value);
                self.parameter_index += 1;
            }
            CallPhase::CheckParameters => {
                let count = parameter_count
                    + usize::from(script_definition()?.varargs.is_some())
                    + usize::from(script_definition()?.kwargs.is_some());
                if self.parameter_index == count {
                    self.phase = CallPhase::Done;
                    self.release_bindings(meter)?;
                    return Ok(Progress::Done(CallCompletion::Frame(PreparedCall {
                        frame: Box::new(
                            self.frame
                                .take()
                                .ok_or_else(|| Error::internal("call frame is missing"))?,
                        ),
                        created: self.take_created(),
                    })));
                }
                let contract = meter
                    .function(self.callable.required_target()?)?
                    .parameter_contracts[self.parameter_index];
                let Some(contract) = contract else {
                    self.parameter_index += 1;
                    return Ok(Progress::Continue);
                };
                let cell = self
                    .frame
                    .as_ref()
                    .ok_or_else(|| Error::internal("call frame is missing"))?
                    .cells[self.parameter_index];
                let value = meter
                    .cell(cell)?
                    .value
                    .ok_or_else(|| Error::internal("parameter cell is uninitialized"))?;
                self.contract_value = Some(value);
                self.contract_check = Some(ContractCheckJob::new(value, contract));
            }
            CallPhase::HostRequest => {
                if self.host_encoder.is_none() {
                    let call_id = meter.next_host_call_id();
                    self.host_call_id = Some(call_id);
                    let callback_id = self.callable.required_host_callback()?;
                    let name = match meter
                        .function(self.callable.required_target()?)?
                        .granted_name
                    {
                        Some(name) => string_text(name, meter)?,
                        None => "addon".to_owned(),
                    };
                    self.host_name = Some(name.clone());
                    let encoder = ValueEncoder::new_host_call(
                        call_id,
                        callback_id,
                        &name,
                        self.arguments.positionals,
                        self.keywords,
                    );
                    self.host_encoder = Some(encoder);
                }
                if self
                    .host_encoder
                    .as_mut()
                    .ok_or_else(|| Error::internal("host call encoder is missing"))?
                    .step(meter)?
                {
                    self.phase = CallPhase::HostResponse;
                    self.release_bindings(meter)?;
                }
            }
            CallPhase::HostResponse => {
                if let Some(error) = self.host_error.take() {
                    self.phase = CallPhase::Done;
                    return Err(error);
                }
                let Some(decoder) = &mut self.host_decoder else {
                    return Ok(Progress::Continue);
                };
                if decoder.step(meter)? {
                    let decoder = self
                        .host_decoder
                        .take()
                        .ok_or_else(|| Error::internal("host response decoder is missing"))?;
                    let (value, created) = decoder.finish(meter)?;
                    self.created.extend(created);
                    self.phase = CallPhase::Done;
                    return Ok(Progress::Done(CallCompletion::Payload {
                        payload: ReturnPayload::Value(value),
                        created: self.take_created(),
                    }));
                }
            }
            CallPhase::NativeRequest | CallPhase::Done => {
                return Err(Error::internal("function call phase is inconsistent"));
            }
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.append.take() {
            job.abort(meter)?;
        }
        self.arguments.abort(meter)?;
        if let Some(job) = self.contract_check.take() {
            job.abort(meter);
        }
        if let Some(decoder) = self.host_decoder.take() {
            decoder.abort(meter)?;
        }
        if let Some(call) = self.native_call.take() {
            call.abort(meter)?;
        }
        if let Some(receipt) = self.bindings_receipt {
            meter.release_scratch(receipt);
        }
        if let Some(frame) = self.frame {
            frame.abort(meter)?;
        }
        for handle in self.created.drain(..) {
            meter.release(handle)?;
        }
        Ok(())
    }
}

impl Trace for FunctionCallJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.callable.target().trace_handles(visitor);
        self.arguments.trace_handles(visitor);
        self.keywords.trace_handles(visitor);
        self.varargs.trace_handles(visitor);
        self.kwargs.trace_handles(visitor);
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
        for value in self.bindings.iter().flatten() {
            value.trace_handles(visitor);
        }
        self.contract_value.trace_handles(visitor);
        self.contract_check.trace_handles(visitor);
        self.record.trace_handles(visitor);
        self.append.trace_handles(visitor);
        self.write.trace_handles(visitor);
        self.frame.trace_handles(visitor);
        self.host_encoder.trace_handles(visitor);
        self.host_decoder.trace_handles(visitor);
        self.native_call.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub(crate) struct FrameReturnJob {
    frame: Frame,
    payload: ReturnPayload,
    contract_check: Option<ContractCheckJob>,
    iterator_index: usize,
}

impl FrameReturnJob {
    pub(crate) fn new(frame: Frame, payload: ReturnPayload) -> Self {
        let contract_check = frame.return_contract.map(|contract| {
            let value = match payload {
                ReturnPayload::Value(value) => value,
                ReturnPayload::Vacuum => Value::None,
            };
            ContractCheckJob::new(value, contract)
        });
        Self {
            frame,
            payload,
            contract_check,
            iterator_index: 0,
        }
    }

    pub(crate) fn discard(frame: Frame) -> Self {
        Self {
            frame,
            payload: ReturnPayload::Vacuum,
            contract_check: None,
            iterator_index: 0,
        }
    }

    pub(crate) fn frame(&self) -> &Frame {
        &self.frame
    }

    pub(crate) fn continuation(&self) -> Result<CallContinuation, Error> {
        self.frame
            .continuation
            .ok_or_else(|| Error::internal("function frame continuation is missing"))
    }

    pub(crate) fn step_with(
        &mut self,
        program: &CompiledProgram,
        context: &ProgramContext<'_>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<ReturnPayload>, Error> {
        let id = self.frame.code.home();
        if id == program.identity() {
            return self.step_with_resolved(program, meter);
        }
        if let Some(home) = context.get(id) {
            return self.step_with_resolved(home, meter);
        }
        let home = meter.take_program(id)?;
        let result = self.step_with_resolved(&home, meter);
        meter.restore_program(home);
        result
    }

    fn step_with_resolved(
        &mut self,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<ReturnPayload>, Error> {
        if let Some(job) = &mut self.contract_check {
            match job.step(meter)? {
                Progress::Continue => return Ok(Progress::Continue),
                Progress::Done(false) => {
                    let FrameCode::Function { home, definition } = self.frame.code else {
                        return Err(Error::internal(
                            "return contract is attached to a root frame",
                        ));
                    };
                    if program.identity() != home {
                        return Err(Error::internal("function home program is unavailable"));
                    }
                    let definition = program.function_definition(definition)?;
                    let contract = self
                        .frame
                        .return_contract
                        .ok_or_else(|| Error::internal("return contract is missing"))?;
                    let call_name = if self.frame.foreign {
                        match self.frame.display_name {
                            Some(name) => string_text(name, meter)?,
                            None => "function".to_owned(),
                        }
                    } else {
                        definition.name.clone()
                    };
                    let label = if self.frame.foreign {
                        None
                    } else {
                        program.diagnostic_name(definition.return_label)
                    };
                    let value = match self.payload {
                        ReturnPayload::Value(value) => value,
                        ReturnPayload::Vacuum => Value::None,
                    };
                    return Err(contract_violation(
                        &format!("return value of {call_name}"),
                        contract,
                        label,
                        value,
                        meter,
                    )?);
                }
                Progress::Done(true) => {
                    self.contract_check = None;
                    return Ok(Progress::Continue);
                }
            }
        }
        if self.iterator_index < self.frame.iterators.len() {
            meter.work(1)?;
            let job = self.frame.iterators[self.iterator_index].take();
            self.iterator_index += 1;
            if let Some(job) = job {
                job.abort(meter)?;
            }
            return Ok(Progress::Continue);
        }
        if !self.frame.registers.is_empty() {
            meter.work(1)?;
            self.frame.registers.pop();
            return Ok(Progress::Continue);
        }
        if !self.frame.receipts.is_empty() {
            meter.work(1)?;
            let receipt = self
                .frame
                .receipts
                .pop()
                .ok_or_else(|| Error::internal("frame receipt disappeared during return"))?;
            meter.release_scratch(receipt);
            return Ok(Progress::Continue);
        }
        Ok(Progress::Done(self.payload))
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.contract_check.take() {
            job.abort(meter);
        }
        self.frame.abort(meter)
    }
}

impl Trace for FrameReturnJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for job in self.frame.iterators.iter().flatten() {
            job.trace_handles(visitor);
        }
        self.payload.trace_handles(visitor);
        self.contract_check.trace_handles(visitor);
        self.frame.finally_exit.trace_handles(visitor);
    }
}
