use crate::accounting::{AllocationReceipt, Meter, PrimitiveContext};
use crate::compare::CompareJob;
use crate::compiler::CompiledProgram;
use crate::error::Error;
use crate::heap::Handle;
use crate::isa::Instruction;
use crate::job::{Job, Progress};
use crate::native::NativeCallJob;
use crate::output::{PrintJob, VirtualStdout};
use crate::text::StringConcatJob;
use crate::value::Value;

const REGISTER_SLOT_BYTES: u64 = size_of::<Option<Value>>() as u64;
const OWNED_SLOT_BYTES: u64 = 8;

#[derive(Debug, Clone, Copy)]
enum AddPhase {
    Compare { index: usize },
    Add { index: usize, carry: u64 },
    Subtract { index: usize, borrow: i64 },
    Done,
}

#[derive(Debug)]
pub struct BigIntAddJob {
    left: Handle,
    right: Handle,
    output: Handle,
    width: usize,
    negative: bool,
    phase: AddPhase,
    finished: bool,
}

impl BigIntAddJob {
    pub fn new<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let left_value = context.bigint(left)?;
        let right_value = context.bigint(right)?;
        let width = left_value.limbs.len().max(right_value.limbs.len());
        let same_sign = left_value.negative == right_value.negative;
        let negative = left_value.negative;
        let output = context.allocate_bigint(width + 1)?;
        let phase = if width == 0 {
            AddPhase::Done
        } else if same_sign {
            AddPhase::Add { index: 0, carry: 0 }
        } else {
            AddPhase::Compare { index: width }
        };
        Ok(Self {
            left,
            right,
            output,
            width,
            negative,
            phase,
            finished: false,
        })
    }

    pub fn handle(&self) -> Handle {
        self.output
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        context.release(self.output)
    }

    fn finish<C: PrimitiveContext>(&mut self, context: &mut C, carry: u64) -> Result<(), Error> {
        let output = context.bigint_mut(self.output)?;
        if carry != 0 {
            output.limbs.push(carry as u32);
        }
        output.negative = self.negative;
        output.normalize();
        let bits = output.bit_length();
        context.check_integer_bits(bits)?;
        self.phase = AddPhase::Done;
        Ok(())
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("bigint add job has already finished"));
        }
        match self.phase {
            AddPhase::Compare { index } => {
                context.work(1)?;
                let Some(next_index) = index.checked_sub(1) else {
                    self.negative = false;
                    self.phase = AddPhase::Done;
                    return Ok(Progress::Continue);
                };
                let left = context.bigint(self.left)?;
                let right = context.bigint(self.right)?;
                let left_limb = left.limbs.get(next_index).copied().unwrap_or(0);
                let right_limb = right.limbs.get(next_index).copied().unwrap_or(0);
                if left_limb == right_limb {
                    self.phase = AddPhase::Compare { index: next_index };
                } else {
                    if left_limb < right_limb {
                        std::mem::swap(&mut self.left, &mut self.right);
                    }
                    self.negative = context.bigint(self.left)?.negative;
                    self.phase = AddPhase::Subtract {
                        index: 0,
                        borrow: 0,
                    };
                }
                Ok(Progress::Continue)
            }
            AddPhase::Add { index, carry } => {
                context.work(1)?;
                let left = context.bigint(self.left)?;
                let right = context.bigint(self.right)?;
                let sum = u64::from(left.limbs.get(index).copied().unwrap_or(0))
                    + u64::from(right.limbs.get(index).copied().unwrap_or(0))
                    + carry;
                context.bigint_mut(self.output)?.limbs.push(sum as u32);
                if index + 1 == self.width {
                    self.finish(context, sum >> 32)?;
                } else {
                    self.phase = AddPhase::Add {
                        index: index + 1,
                        carry: sum >> 32,
                    };
                }
                Ok(Progress::Continue)
            }
            AddPhase::Subtract { index, borrow } => {
                context.work(1)?;
                let left = context.bigint(self.left)?;
                let right = context.bigint(self.right)?;
                let mut value = i64::from(left.limbs.get(index).copied().unwrap_or(0))
                    - i64::from(right.limbs.get(index).copied().unwrap_or(0))
                    - borrow;
                let mut next_borrow = 0;
                if value < 0 {
                    value += 1_i64 << 32;
                    next_borrow = 1;
                }
                context.bigint_mut(self.output)?.limbs.push(value as u32);
                if index + 1 == self.width {
                    self.finish(context, 0)?;
                } else {
                    self.phase = AddPhase::Subtract {
                        index: index + 1,
                        borrow: next_borrow,
                    };
                }
                Ok(Progress::Continue)
            }
            AddPhase::Done => {
                if context.bigint(self.output)?.is_zero() {
                    self.negative = false;
                }
                self.finished = true;
                Ok(Progress::Done(self.output))
            }
        }
    }
}

impl Job for BigIntAddJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Self::Output>, Error> {
        self.step_with(meter)
    }
}

#[derive(Debug)]
struct PendingAdd {
    job: BigIntAddJob,
    dst: u32,
}

#[derive(Debug)]
struct PendingCompare {
    job: CompareJob,
    dst: u32,
}

#[derive(Debug)]
struct PendingConcat {
    job: StringConcatJob,
    dst: u32,
}

#[derive(Debug)]
struct PendingNative {
    job: NativeCallJob,
    dst: u32,
}

#[derive(Debug)]
enum PendingOperation {
    Add(PendingAdd),
    Concat(PendingConcat),
    Compare(PendingCompare),
    Native(PendingNative),
    Print(PrintJob),
}

#[derive(Debug)]
pub struct RegisterVm {
    registers: Vec<Option<Value>>,
    owned: Vec<Handle>,
    pc: usize,
    pending: Option<PendingOperation>,
    stdout: VirtualStdout,
    receipts: Vec<AllocationReceipt>,
    instructions_retired: u64,
    done: bool,
}

impl RegisterVm {
    pub fn new(program: &CompiledProgram, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let register_count = program.code.register_count as usize;
        let owned_capacity = program.code.instructions.len();
        let estimated =
            register_count as u64 * REGISTER_SLOT_BYTES + owned_capacity as u64 * OWNED_SLOT_BYTES;
        let base = meter.allocate_scratch(estimated)?;
        let mut registers = Vec::new();
        let mut owned = Vec::new();
        if registers.try_reserve_exact(register_count).is_err()
            || owned.try_reserve_exact(owned_capacity).is_err()
        {
            meter.release_scratch(base);
            return Err(Error::internal("VM register buffer allocation failed"));
        }
        let actual = registers.capacity() as u64 * REGISTER_SLOT_BYTES
            + owned.capacity() as u64 * OWNED_SLOT_BYTES;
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
        for _ in 0..register_count {
            if let Err(error) = meter.work(1) {
                for receipt in receipts {
                    meter.release_scratch(receipt);
                }
                return Err(error);
            }
            registers.push(None);
        }
        Ok(Self {
            registers,
            owned,
            pc: 0,
            pending: None,
            stdout: VirtualStdout::default(),
            receipts,
            instructions_retired: 0,
            done: false,
        })
    }

    pub fn instructions_retired(&self) -> u64 {
        self.instructions_retired
    }

    pub fn stdout(&self) -> &VirtualStdout {
        &self.stdout
    }

    pub(crate) fn take_stdout(&mut self) -> VirtualStdout {
        std::mem::take(&mut self.stdout)
    }

    pub(crate) fn restore_stdout(&mut self, stdout: VirtualStdout) {
        self.stdout = stdout;
    }

    pub fn register(&self, program: &CompiledProgram, name: &str) -> Option<Value> {
        let index = program.variable(name)? as usize;
        self.registers.get(index).copied().flatten()
    }

    fn operand(&self, index: u32) -> Result<Value, Error> {
        self.registers
            .get(index as usize)
            .ok_or_else(|| Error::internal("source register is out of bounds"))?
            .ok_or_else(|| Error::name("undefined name at runtime"))
    }

    fn native_arguments(program: &CompiledProgram, start: u32, len: u32) -> Result<&[u32], Error> {
        let end = start
            .checked_add(len)
            .ok_or_else(|| Error::internal("native argument range overflow"))?;
        program
            .code
            .native_arguments
            .get(start as usize..end as usize)
            .ok_or_else(|| Error::internal("native argument range is out of bounds"))
    }

    fn truthy(value: Value, meter: &Meter<'_>) -> Result<bool, Error> {
        match value {
            Value::None => Ok(false),
            Value::Bool(value) => Ok(value),
            Value::BigInt(handle) => Ok(!meter.bigint(handle)?.is_zero()),
            Value::String(handle) => Ok(!meter.string(handle)?.is_empty()),
            Value::Vm(_) => Ok(true),
        }
    }

    pub fn step(
        &mut self,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.done {
            return Ok(Progress::Done(()));
        }
        if let Some(pending) = &mut self.pending {
            match pending {
                PendingOperation::Add(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(handle) => {
                        let dst = pending.dst as usize;
                        self.registers[dst] = Some(Value::BigInt(handle));
                        self.owned.push(handle);
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Concat(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(handle) => {
                        self.registers[pending.dst as usize] = Some(Value::String(handle));
                        self.owned.push(handle);
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Compare(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(value) => {
                        self.registers[pending.dst as usize] = Some(Value::Bool(value));
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Native(pending) => match pending.job.step(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(value) => {
                        self.registers[pending.dst as usize] = Some(value);
                        if let Some(handle) = value.as_handle() {
                            self.owned.push(handle);
                        }
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
                PendingOperation::Print(job) => match job.step(&mut self.stdout, meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(()) => {
                        self.pending = None;
                        self.pc += 1;
                        self.instructions_retired += 1;
                        return Ok(Progress::Continue);
                    }
                },
            }
        }
        let instruction = *program
            .code
            .instructions
            .get(self.pc)
            .ok_or_else(|| Error::internal("VM pc is out of bounds"))?;
        meter.work(1)?;
        match instruction {
            Instruction::LoadConst { dst, constant } => {
                let value = *program
                    .code
                    .constants
                    .get(constant as usize)
                    .ok_or_else(|| Error::internal("constant index is out of bounds"))?;
                let slot = self
                    .registers
                    .get_mut(dst as usize)
                    .ok_or_else(|| Error::internal("destination register is out of bounds"))?;
                *slot = Some(value);
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::Move { dst, src } => {
                let value = self.operand(src)?;
                let slot = self
                    .registers
                    .get_mut(dst as usize)
                    .ok_or_else(|| Error::internal("destination register is out of bounds"))?;
                *slot = Some(value);
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::Add { dst, left, right } => {
                let left = self.operand(left)?;
                let right = self.operand(right)?;
                match (left, right) {
                    (Value::BigInt(left), Value::BigInt(right)) => {
                        let job = BigIntAddJob::new(left, right, meter)?;
                        self.pending = Some(PendingOperation::Add(PendingAdd { job, dst }));
                    }
                    (Value::String(left), Value::String(right)) => {
                        let job = StringConcatJob::new(left, right, meter)?;
                        self.pending = Some(PendingOperation::Concat(PendingConcat { job, dst }));
                    }
                    _ => {
                        return Err(Error::type_error(
                            "addition requires two integers or two strings",
                        ));
                    }
                }
            }
            Instruction::Not { dst, src } => {
                meter.work(1)?;
                let value = self.operand(src)?;
                let truthy = Self::truthy(value, meter)?;
                let slot = self
                    .registers
                    .get_mut(dst as usize)
                    .ok_or_else(|| Error::internal("destination register is out of bounds"))?;
                *slot = Some(Value::Bool(!truthy));
                self.pc += 1;
                self.instructions_retired += 1;
            }
            Instruction::Len { dst, src } => {
                meter.work(1)?;
                let handle = self
                    .operand(src)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("len currently requires a string"))?;
                let length = meter.string(handle)?.len();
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
                let slot = self
                    .registers
                    .get_mut(dst as usize)
                    .ok_or_else(|| Error::internal("destination register is out of bounds"))?;
                *slot = Some(Value::BigInt(output));
                self.owned.push(output);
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
                let job = CompareJob::new(left, right, op, meter)?;
                self.pending = Some(PendingOperation::Compare(PendingCompare { job, dst }));
            }
            Instruction::Jump { target } => {
                let target = target as usize;
                if target >= program.code.instructions.len() {
                    return Err(Error::internal("jump target is out of bounds"));
                }
                self.pc = target;
                self.instructions_retired += 1;
            }
            Instruction::JumpIfFalse { src, target } => {
                meter.work(1)?;
                let truthy = Self::truthy(self.operand(src)?, meter)?;
                let target = if truthy { self.pc + 1 } else { target as usize };
                if target >= program.code.instructions.len() {
                    return Err(Error::internal("jump target is out of bounds"));
                }
                self.pc = target;
                self.instructions_retired += 1;
            }
            Instruction::JumpIfTrue { src, target } => {
                meter.work(1)?;
                let truthy = Self::truthy(self.operand(src)?, meter)?;
                let target = if truthy { target as usize } else { self.pc + 1 };
                if target >= program.code.instructions.len() {
                    return Err(Error::internal("jump target is out of bounds"));
                }
                self.pc = target;
                self.instructions_retired += 1;
            }
            Instruction::NativeCall {
                dst,
                function,
                arguments_start,
                arguments_len,
            } => {
                let arguments = Self::native_arguments(program, arguments_start, arguments_len)?;
                let job = NativeCallJob::call(function, arguments, &self.registers, meter)?;
                self.pending = Some(PendingOperation::Native(PendingNative { job, dst }));
            }
            Instruction::NativeMethodCall {
                dst,
                target,
                method,
                arguments_start,
                arguments_len,
            } => {
                let target = self.operand(target)?;
                let arguments = Self::native_arguments(program, arguments_start, arguments_len)?;
                let job = NativeCallJob::method(method, target, arguments, &self.registers, meter)?;
                self.pending = Some(PendingOperation::Native(PendingNative { job, dst }));
            }
            Instruction::Print { src } => {
                let value = self.operand(src)?;
                let job = PrintJob::new(value, meter)?;
                self.pending = Some(PendingOperation::Print(job));
            }
            Instruction::Return => {
                self.done = true;
                self.instructions_retired += 1;
                return Ok(Progress::Done(()));
            }
        }
        Ok(Progress::Continue)
    }

    pub fn run(&mut self, program: &CompiledProgram, meter: &mut Meter<'_>) -> Result<(), Error> {
        while !self.done {
            match self.step(program, meter)? {
                Progress::Continue => {}
                Progress::Done(()) => break,
            }
        }
        Ok(())
    }

    pub fn dispose(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(pending) = self.pending.take() {
            match pending {
                PendingOperation::Add(pending) => pending.job.abort(meter)?,
                PendingOperation::Concat(pending) => pending.job.abort(meter)?,
                PendingOperation::Compare(_) => {}
                PendingOperation::Native(pending) => pending.job.abort(meter)?,
                PendingOperation::Print(job) => job.abort(meter)?,
            }
        }
        for handle in self.owned.drain(..) {
            meter.release(handle)?;
        }
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        Ok(())
    }
}
