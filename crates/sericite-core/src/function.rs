use crate::accounting::{AllocationReceipt, Meter};
use crate::compiler::CompiledProgram;
use crate::error::Error;
use crate::heap::Handle;
use crate::isa::{CallContinuation, CodeUnit};
use crate::iteration::NextJob;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::{ReturnPayload, Value};

const FRAME_OVERHEAD_BYTES: u64 = 64;
const REGISTER_SLOT_BYTES: u64 = size_of::<Option<Value>>() as u64;
const ITERATOR_SLOT_BYTES: u64 = size_of::<Option<NextJob>>() as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameCode {
    Root,
    Function(u32),
}

#[derive(Debug)]
pub(crate) struct Frame {
    pub(crate) code: FrameCode,
    pub(crate) registers: Vec<Option<Value>>,
    pub(crate) pc: usize,
    pub(crate) iterators: Vec<Option<NextJob>>,
    pub(crate) register_count: usize,
    pub(crate) iterator_count: usize,
    pub(crate) receipts: Vec<AllocationReceipt>,
    pub(crate) continuation: Option<CallContinuation>,
    pub(crate) caller: Option<Box<Frame>>,
}

impl Frame {
    pub(crate) fn allocate(
        code: FrameCode,
        unit: &CodeUnit,
        continuation: Option<CallContinuation>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let register_count = unit.register_count as usize;
        let iterator_count = unit.iterator_count as usize;
        let estimated = FRAME_OVERHEAD_BYTES
            + register_count as u64 * REGISTER_SLOT_BYTES
            + iterator_count as u64 * ITERATOR_SLOT_BYTES;
        let base = meter.allocate_scratch(estimated)?;
        let mut registers = Vec::new();
        let mut iterators = Vec::new();
        if registers.try_reserve_exact(register_count).is_err()
            || iterators.try_reserve_exact(iterator_count).is_err()
        {
            meter.release_scratch(base);
            return Err(Error::internal("frame buffer allocation failed"));
        }
        let actual = FRAME_OVERHEAD_BYTES
            + registers.capacity() as u64 * REGISTER_SLOT_BYTES
            + iterators.capacity() as u64 * ITERATOR_SLOT_BYTES;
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
        Ok(Self {
            code,
            registers,
            pc: 0,
            iterators,
            register_count,
            iterator_count,
            receipts,
            continuation,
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
        Ok(true)
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for job in self.iterators.drain(..).flatten() {
            job.abort(meter)?;
        }
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        Ok(())
    }
}

impl Trace for Frame {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for value in self.registers.iter().flatten() {
            value.trace_handles(visitor);
        }
        for job in self.iterators.iter().flatten() {
            job.trace_handles(visitor);
        }
        if let Some(caller) = &self.caller {
            caller.trace_handles(visitor);
        }
    }
}

#[derive(Debug)]
pub(crate) struct FunctionBuildJob {
    output: Handle,
    defaults_start: u32,
    defaults_len: usize,
    position: usize,
    finished: bool,
}

impl FunctionBuildJob {
    pub(crate) fn new(
        definition: u32,
        defaults_start: u32,
        defaults_len: usize,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let output = meter.allocate_function(definition, defaults_len)?;
        Ok(Self {
            output,
            defaults_start,
            defaults_len,
            position: 0,
            finished: false,
        })
    }

    pub(crate) fn step_with(
        &mut self,
        registers: &[Option<Value>],
        operands: &[u32],
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("function build job has already finished"));
        }
        if self.position == self.defaults_len {
            self.finished = true;
            return Ok(Progress::Done(Value::Function(self.output)));
        }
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
        Ok(Progress::Continue)
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        meter.release(self.output)
    }
}

impl Trace for FunctionBuildJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub(crate) struct FunctionCallJob {
    target: Handle,
    definition: u32,
    continuation: CallContinuation,
    operands_start: u32,
    operands_len: usize,
    bindings: Vec<Option<Value>>,
    bindings_receipt: Option<AllocationReceipt>,
    argument_index: usize,
    keyword_candidate: usize,
    resolved_parameter: Option<usize>,
    default_index: usize,
    frame: Option<Frame>,
    parameter_index: usize,
    finished: bool,
}

impl FunctionCallJob {
    pub(crate) fn new(
        target: Value,
        continuation: CallContinuation,
        operands_start: u32,
        operands_len: usize,
        depth: u32,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let target = target
            .as_function()
            .ok_or_else(|| Error::type_error("value is not callable"))?;
        let definition = meter.function(target)?.definition;
        let parameters = program.function_definition(definition)?.parameters.len();
        meter.check_frames(depth)?;
        let requested_bytes = parameters as u64 * size_of::<Option<Value>>() as u64;
        let base = meter.allocate_scratch(requested_bytes)?;
        let mut bindings = Vec::new();
        if bindings.try_reserve_exact(parameters).is_err() {
            meter.release_scratch(base);
            return Err(Error::internal("call binding allocation failed"));
        }
        let actual_bytes = bindings.capacity() as u64 * size_of::<Option<Value>>() as u64;
        let bindings_receipt = if actual_bytes > requested_bytes {
            let extra = match meter.allocate_scratch(actual_bytes - requested_bytes) {
                Ok(receipt) => receipt,
                Err(error) => {
                    meter.release_scratch(base);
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
        Ok(Self {
            target,
            definition,
            continuation,
            operands_start,
            operands_len,
            bindings,
            bindings_receipt: Some(bindings_receipt),
            argument_index: 0,
            keyword_candidate: 0,
            resolved_parameter: None,
            default_index: 0,
            frame: None,
            parameter_index: 0,
            finished: false,
        })
    }

    pub(crate) fn step_with(
        &mut self,
        unit: &CodeUnit,
        registers: &[Option<Value>],
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Frame>, Error> {
        if self.finished {
            return Err(Error::internal("function call job has already finished"));
        }
        let definition = program.function_definition(self.definition)?;
        let parameter_count = definition.parameters.len();
        if self.bindings.len() < parameter_count {
            meter.work(1)?;
            self.bindings.push(None);
            return Ok(Progress::Continue);
        }
        if self.argument_index < self.operands_len {
            let operand = unit
                .call_operands
                .get(self.operands_start as usize + self.argument_index)
                .copied()
                .ok_or_else(|| Error::internal("call operand is out of bounds"))?;
            if let Some(keyword) = operand.keyword
                && self.resolved_parameter.is_none()
            {
                if self.keyword_candidate == parameter_count {
                    return Err(Error::arity("unexpected keyword argument"));
                }
                let name = unit
                    .call_keywords
                    .get(keyword as usize)
                    .ok_or_else(|| Error::internal("call keyword is out of bounds"))?;
                meter.work(1)?;
                if definition.parameters[self.keyword_candidate] == *name {
                    self.resolved_parameter = Some(self.keyword_candidate);
                } else {
                    self.keyword_candidate += 1;
                }
                return Ok(Progress::Continue);
            }
            let parameter = self.resolved_parameter.unwrap_or(self.argument_index);
            let value = registers
                .get(operand.register as usize)
                .copied()
                .flatten()
                .ok_or_else(|| Error::name("undefined call argument at runtime"))?;
            meter.work(1)?;
            if parameter >= parameter_count {
                return Err(Error::arity("too many positional arguments"));
            }
            if self.bindings[parameter].is_some() {
                return Err(Error::arity("argument was bound more than once"));
            }
            self.bindings[parameter] = Some(value);
            self.argument_index += 1;
            self.keyword_candidate = 0;
            self.resolved_parameter = None;
            return Ok(Progress::Continue);
        }
        if self.default_index < parameter_count {
            let index = self.default_index;
            meter.work(1)?;
            if self.bindings[index].is_none() {
                if index < definition.required {
                    return Err(Error::arity("missing required argument"));
                }
                let default = meter
                    .function(self.target)?
                    .defaults
                    .get(index - definition.required)
                    .copied()
                    .ok_or_else(|| Error::internal("function default is missing"))?;
                self.bindings[index] = Some(default);
            }
            self.default_index += 1;
            return Ok(Progress::Continue);
        }
        if self.frame.is_none() {
            self.frame = Some(Frame::allocate(
                FrameCode::Function(self.definition),
                &definition.code,
                Some(self.continuation),
                meter,
            )?);
            return Ok(Progress::Continue);
        }
        if !self.frame.as_mut().unwrap().initialize_step(meter)? {
            return Ok(Progress::Continue);
        }
        if self.parameter_index < parameter_count {
            meter.work(1)?;
            self.frame.as_mut().unwrap().registers[self.parameter_index] =
                self.bindings[self.parameter_index].take();
            self.parameter_index += 1;
            return Ok(Progress::Continue);
        }
        self.finished = true;
        meter.release_scratch(self.bindings_receipt.take().unwrap());
        Ok(Progress::Done(self.frame.take().unwrap()))
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(receipt) = self.bindings_receipt {
            meter.release_scratch(receipt);
        }
        if let Some(frame) = self.frame {
            frame.abort(meter)?;
        }
        Ok(())
    }
}

impl Trace for FunctionCallJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        for value in self.bindings.iter().flatten() {
            value.trace_handles(visitor);
        }
        self.frame.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub(crate) struct FrameReturnJob {
    frame: Frame,
    payload: ReturnPayload,
    iterator_index: usize,
}

impl FrameReturnJob {
    pub(crate) fn new(frame: Frame, payload: ReturnPayload) -> Self {
        Self {
            frame,
            payload,
            iterator_index: 0,
        }
    }

    pub(crate) fn continuation(&self) -> CallContinuation {
        self.frame
            .continuation
            .expect("function frame continuation is missing")
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<ReturnPayload>, Error> {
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
        if let Some(receipt) = self.frame.receipts.pop() {
            meter.work(1)?;
            meter.release_scratch(receipt);
            return Ok(Progress::Continue);
        }
        Ok(Progress::Done(self.payload))
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.frame.abort(meter)
    }
}

impl Trace for FrameReturnJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for job in self.frame.iterators.iter().flatten() {
            job.trace_handles(visitor);
        }
        self.payload.trace_handles(visitor);
    }
}
