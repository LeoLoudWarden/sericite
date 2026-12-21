use crate::accounting::{AllocationReceipt, Meter, PrimitiveContext};
use crate::error::Error;
use crate::heap::Handle;
use crate::job::{Job, Progress};
use crate::metered::{CreatedObjects, MeteredVec};
use crate::value::{SequenceKind, Value};

pub(crate) fn append_sequence_element<C: PrimitiveContext>(
    context: &mut C,
    handle: Handle,
    value: Value,
) -> Result<(), Error> {
    let element_hashable = if context.sequence(handle)?.kind == SequenceKind::Tuple {
        crate::key::is_hashable(value, context)?
    } else {
        false
    };
    let sequence = context.sequence_mut(handle)?;
    sequence.elements.push(value);
    sequence.hashable &= element_hashable;
    Ok(())
}

#[derive(Debug)]
enum SequenceOperation {
    Construct {
        source: Option<Value>,
        input_start: u32,
        input_len: u32,
    },
    Concat {
        left: Handle,
        right: Handle,
        left_len: usize,
    },
    Repeat {
        source: Handle,
        source_len: usize,
    },
    RepeatString {
        source: Handle,
        source_len: usize,
    },
    SliceSequence {
        source: Handle,
        start: i128,
        step: i128,
    },
    SliceString {
        source: Handle,
        start: i128,
        step: i128,
    },
}

#[derive(Debug)]
pub struct SequenceJob {
    operation: SequenceOperation,
    output: Handle,
    kind: SequenceKind,
    length: usize,
    position: usize,
    source_position: i128,
    byte_position: usize,
    created: MeteredVec<Handle>,
    finished: bool,
}

impl SequenceJob {
    pub fn construct<C: PrimitiveContext>(
        kind: SequenceKind,
        input_start: u32,
        input_len: u32,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let length = input_len as usize;
        let output = context.allocate_sequence(kind, length)?;
        Ok(Self::new(
            SequenceOperation::Construct {
                source: None,
                input_start,
                input_len,
            },
            output,
            kind,
            length,
        ))
    }

    pub fn convert(
        kind: SequenceKind,
        source: Option<Value>,
        context: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let length = match source {
            None => 0,
            Some(Value::List(handle) | Value::Tuple(handle)) => {
                context.sequence(handle)?.elements.len()
            }
            Some(Value::String(handle)) => context.string(handle)?.len() as usize,
            Some(Value::Dict(handle)) => context.dict(handle)?.len(),
            Some(_) => return Err(Error::type_error("value is not sequence-convertible")),
        };
        let output = context.allocate_sequence(kind, length)?;
        let created = if matches!(source, Some(Value::String(_))) {
            match MeteredVec::with_capacity(length, context) {
                Ok(created) => created,
                Err(error) => {
                    context.release(output)?;
                    return Err(error);
                }
            }
        } else {
            MeteredVec::default()
        };
        Ok(Self {
            operation: SequenceOperation::Construct {
                source,
                input_start: 0,
                input_len: 0,
            },
            output,
            kind,
            length,
            position: 0,
            source_position: 0,
            byte_position: 0,
            created,
            finished: false,
        })
    }

    fn new(
        operation: SequenceOperation,
        output: Handle,
        kind: SequenceKind,
        length: usize,
    ) -> Self {
        Self {
            operation,
            output,
            kind,
            length,
            position: 0,
            source_position: 0,
            byte_position: 0,
            created: MeteredVec::default(),
            finished: false,
        }
    }

    pub fn concatenate<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        kind: SequenceKind,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let left_len = context.sequence(left)?.elements.len();
        let right_len = context.sequence(right)?.elements.len();
        let length = left_len
            .checked_add(right_len)
            .ok_or_else(|| Error::internal("sequence length overflow"))?;
        context.check_sequence_length(length as u64)?;
        let output = context.allocate_sequence(kind, length)?;
        Ok(Self::new(
            SequenceOperation::Concat {
                left,
                right,
                left_len,
            },
            output,
            kind,
            length,
        ))
    }

    pub fn repeat<C: PrimitiveContext>(
        source: Handle,
        count: Value,
        kind: SequenceKind,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let count = count
            .as_bigint()
            .ok_or_else(|| Error::type_error("sequence repetition requires an integer"))?;
        let count_value = context.bigint(count)?;
        let source_len = context.sequence(source)?.elements.len();
        context.check_sequence_repeat(source_len as u64, count_value)?;
        let count = if count_value.negative || count_value.is_zero() || source_len == 0 {
            0
        } else {
            let value = u64::from(count_value.limbs.first().copied().unwrap_or(0))
                | (u64::from(count_value.limbs.get(1).copied().unwrap_or(0)) << 32);
            usize::try_from(value)
                .map_err(|_| Error::internal("sequence repetition exceeds host index domain"))?
        };
        let length = source_len
            .checked_mul(count)
            .ok_or_else(|| Error::internal("sequence repetition length overflow"))?;
        let output = context.allocate_sequence(kind, length)?;
        Ok(Self::new(
            SequenceOperation::Repeat { source, source_len },
            output,
            kind,
            length,
        ))
    }

    pub fn repeat_string<C: PrimitiveContext>(
        source: Handle,
        count: Value,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let count = count
            .as_bigint()
            .ok_or_else(|| Error::type_error("string repetition requires an integer"))?;
        let count_value = context.bigint(count)?;
        let source_len = context.string(source)?.len() as usize;
        context.check_sequence_repeat(source_len as u64, count_value)?;
        let count = if count_value.negative || count_value.is_zero() || source_len == 0 {
            0
        } else {
            let value = u64::from(count_value.limbs.first().copied().unwrap_or(0))
                | (u64::from(count_value.limbs.get(1).copied().unwrap_or(0)) << 32);
            usize::try_from(value)
                .map_err(|_| Error::internal("string repetition exceeds host index domain"))?
        };
        let length = source_len
            .checked_mul(count)
            .ok_or_else(|| Error::internal("string repetition length overflow"))?;
        context.check_text_codepoints(length as u64)?;
        let capacity = context
            .string(source)?
            .bytes
            .len()
            .checked_mul(count)
            .ok_or_else(|| Error::internal("string repetition byte length overflow"))?;
        let output = context.allocate_string(capacity)?;
        context.string_mut(output)?.codepoints = length as u64;
        Ok(Self::new(
            SequenceOperation::RepeatString { source, source_len },
            output,
            SequenceKind::List,
            length,
        ))
    }

    pub fn slice<C: PrimitiveContext>(
        source: Value,
        start: Option<Value>,
        stop: Option<Value>,
        step: Option<Value>,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let length = match source {
            Value::List(handle) | Value::Tuple(handle) => context.sequence(handle)?.elements.len(),
            Value::String(handle) => context.string(handle)?.len() as usize,
            _ => return Err(Error::type_error("slicing requires a sequence")),
        };
        let step = match step {
            None => 1,
            Some(value) => integer_or_none(value, context)?.unwrap_or(1),
        };
        if step == 0 {
            return Err(Error::type_error("slice step cannot be zero"));
        }
        let start = match start {
            None => None,
            Some(value) => integer_or_none(value, context)?,
        };
        let stop = match stop {
            None => None,
            Some(value) => integer_or_none(value, context)?,
        };
        let (start, output_len) = slice_range(length, start, stop, step);
        match source {
            Value::List(handle) => {
                let output = context.allocate_sequence(SequenceKind::List, output_len)?;
                Ok(Self::new(
                    SequenceOperation::SliceSequence {
                        source: handle,
                        start,
                        step,
                    },
                    output,
                    SequenceKind::List,
                    output_len,
                ))
            }
            Value::Tuple(handle) => {
                let output = context.allocate_sequence(SequenceKind::Tuple, output_len)?;
                Ok(Self::new(
                    SequenceOperation::SliceSequence {
                        source: handle,
                        start,
                        step,
                    },
                    output,
                    SequenceKind::Tuple,
                    output_len,
                ))
            }
            Value::String(handle) => {
                context.check_text_codepoints(output_len as u64)?;
                let capacity = context.string(handle)?.bytes.len();
                let output = context.allocate_string(capacity)?;
                context.string_mut(output)?.codepoints = output_len as u64;
                let mut job = Self::new(
                    SequenceOperation::SliceString {
                        source: handle,
                        start,
                        step,
                    },
                    output,
                    SequenceKind::List,
                    output_len,
                );
                job.byte_position = 0;
                Ok(job)
            }
            _ => unreachable!(),
        }
    }

    pub fn value(&self) -> Value {
        match &self.operation {
            SequenceOperation::SliceString { .. } | SequenceOperation::RepeatString { .. } => {
                Value::String(self.output)
            }
            _ if self.kind == SequenceKind::List => Value::List(self.output),
            _ => Value::Tuple(self.output),
        }
    }

    pub(crate) fn created_len(&self) -> usize {
        self.created.len()
    }

    pub fn take_created(&mut self) -> Option<CreatedObjects> {
        if self.created.is_empty() && !self.created.has_receipt() {
            return None;
        }
        let (handles, receipt) = std::mem::take(&mut self.created).into_parts();
        Some(CreatedObjects { handles, receipt })
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        let mut result = context.release(self.output);
        let (handles, receipt) = self.created.into_parts();
        for handle in handles {
            if let Err(error) = context.release(handle) {
                result = Err(error);
            }
        }
        if let Some(receipt) = receipt {
            context.release_scratch(receipt);
        }
        result
    }

    fn source_element<C: PrimitiveContext>(
        &self,
        registers: &[Option<Value>],
        operands: &[u32],
        context: &C,
    ) -> Result<Value, Error> {
        match self.operation {
            SequenceOperation::Construct {
                source: None,
                input_start,
                input_len,
            } => {
                if input_len == 0 {
                    return Err(Error::internal("sequence literal input is missing"));
                }
                let register = operands
                    .get((input_start as usize) + self.position)
                    .copied()
                    .ok_or_else(|| Error::internal("sequence operand is out of bounds"))?;
                registers
                    .get(register as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| Error::name("undefined sequence element at runtime"))
            }
            SequenceOperation::Construct {
                source: Some(Value::List(handle) | Value::Tuple(handle)),
                ..
            } => Ok(context.sequence(handle)?.elements[self.position]),
            SequenceOperation::Concat {
                left,
                right,
                left_len,
            } => {
                if self.position < left_len {
                    Ok(context.sequence(left)?.elements[self.position])
                } else {
                    Ok(context.sequence(right)?.elements[self.position - left_len])
                }
            }
            SequenceOperation::Repeat { source, source_len } => {
                Ok(context.sequence(source)?.elements[self.position % source_len])
            }
            SequenceOperation::SliceSequence {
                source,
                start,
                step,
            } => {
                let index = start + self.position as i128 * step;
                Ok(context.sequence(source)?.elements[index as usize])
            }
            _ => Err(Error::internal("sequence source is not element-based")),
        }
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        registers: &[Option<Value>],
        operands: &[u32],
        context: &mut C,
    ) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("sequence job has already finished"));
        }
        if self.position == self.length {
            self.finished = true;
            return Ok(Progress::Done(self.value()));
        }
        match self.operation {
            SequenceOperation::Construct {
                source: Some(Value::String(source)),
                ..
            } => {
                let Some((_, width)) = context.string(source)?.next_codepoint(self.byte_position)
                else {
                    return Err(Error::internal("string constructor position is invalid"));
                };
                let mut chunk = [0_u8; 4];
                chunk[..width].copy_from_slice(
                    &context.string(source)?.bytes[self.byte_position..self.byte_position + width],
                );
                context.work(1)?;
                let element = context.allocate_string(width)?;
                context
                    .string_mut(element)?
                    .bytes
                    .extend_from_slice(&chunk[..width]);
                context.string_mut(element)?.codepoints = 1;
                context.check_text_codepoints(1)?;
                self.created.push(element, context)?;
                append_sequence_element(context, self.output, Value::String(element))?;
                self.byte_position += width;
            }
            SequenceOperation::RepeatString { source, source_len } => {
                if self.position.is_multiple_of(source_len) {
                    self.byte_position = 0;
                }
                let source_value = context.string(source)?;
                let Some((_, width)) = source_value.next_codepoint(self.byte_position) else {
                    return Err(Error::internal("string repetition position is invalid"));
                };
                let mut chunk = [0_u8; 4];
                chunk[..width].copy_from_slice(
                    &source_value.bytes[self.byte_position..self.byte_position + width],
                );
                context.work(1)?;
                context
                    .string_mut(self.output)?
                    .bytes
                    .extend_from_slice(&chunk[..width]);
                self.byte_position += width;
            }
            SequenceOperation::SliceString {
                source,
                start,
                step,
            } => {
                let desired = start + self.position as i128 * step;
                if self.source_position != desired {
                    if desired < self.source_position {
                        self.source_position = 0;
                        self.byte_position = 0;
                        return Ok(Progress::Continue);
                    }
                    let (_, width) = context
                        .string(source)?
                        .next_codepoint(self.byte_position)
                        .ok_or_else(|| Error::internal("string slice seek is invalid"))?;
                    context.work(1)?;
                    self.source_position += 1;
                    self.byte_position += width;
                    return Ok(Progress::Continue);
                }
                let source_value = context.string(source)?;
                let Some((_, width)) = source_value.next_codepoint(self.byte_position) else {
                    return Err(Error::internal("string slice position is invalid"));
                };
                let chunk =
                    source_value.bytes[self.byte_position..self.byte_position + width].to_vec();
                context.work(1)?;
                context
                    .string_mut(self.output)?
                    .bytes
                    .extend_from_slice(&chunk);
                self.source_position += 1;
                self.byte_position += width;
            }
            _ => {
                let value = self.source_element(registers, operands, context)?;
                context.work(1)?;
                append_sequence_element(context, self.output, value)?;
            }
        }
        self.position += 1;
        Ok(Progress::Continue)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if let SequenceOperation::Construct {
            source: Some(Value::Dict(source)),
            ..
        } = self.operation
        {
            if self.finished {
                return Err(Error::internal("sequence job has already finished"));
            }
            if self.position == self.length {
                self.finished = true;
                return Ok(Progress::Done(self.value()));
            }
            let value = meter.dict(source)?.entries[self.position].key;
            meter.work(1)?;
            append_sequence_element(meter, self.output, value)?;
            self.position += 1;
            return Ok(Progress::Continue);
        }
        self.step_with(&[], &[], meter)
    }
}

impl Job for SequenceJob {
    type Output = Value;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(SequenceJob::step(self, meter)?)
    }
}

#[derive(Debug)]
struct SequenceGrowth {
    elements: Vec<Value>,
    receipt: AllocationReceipt,
}

#[derive(Debug)]
pub struct ListAppendJob {
    target: Handle,
    value: Value,
    length: usize,
    position: usize,
    growth: Option<SequenceGrowth>,
    finished: bool,
}

impl ListAppendJob {
    pub fn new(target: Handle, value: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let sequence = meter.sequence(target)?;
        if sequence.kind != SequenceKind::List {
            return Err(Error::internal("list append target is not a list"));
        }
        let length = sequence.elements.len();
        let required = length
            .checked_add(1)
            .ok_or_else(|| Error::internal("list length overflow"))?;
        meter.check_sequence_length(required as u64)?;
        let growth = if length == sequence.elements.capacity() {
            let doubled = sequence
                .elements
                .capacity()
                .max(1)
                .checked_mul(2)
                .ok_or_else(|| Error::internal("list capacity overflow"))?;
            let capacity = if meter.check_sequence_length(doubled as u64).is_ok() {
                doubled
            } else {
                required
            };
            let (elements, receipt) = meter.reserve_sequence_growth(capacity)?;
            Some(SequenceGrowth { elements, receipt })
        } else {
            None
        };
        Ok(Self {
            target,
            value,
            length,
            position: 0,
            growth,
            finished: false,
        })
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("list append job has already finished"));
        }
        if let Some(growth) = &mut self.growth
            && self.position < self.length
        {
            let value = meter.sequence(self.target)?.elements[self.position];
            meter.work(1)?;
            growth.elements.push(value);
            self.position += 1;
            return Ok(Progress::Continue);
        }
        meter.work(1)?;
        let growth = self
            .growth
            .take()
            .map(|growth| (growth.elements, growth.receipt));
        meter.commit_sequence_append(self.target, self.value, growth)?;
        self.finished = true;
        Ok(Progress::Done(()))
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(growth) = self.growth {
            meter.release_scratch(growth.receipt);
        }
        Ok(())
    }
}

impl crate::trace::Trace for ListAppendJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.value.trace_handles(visitor);
        if let Some(growth) = &self.growth {
            for value in &growth.elements {
                value.trace_handles(visitor);
            }
        }
    }
}

#[derive(Debug)]
pub struct ListPopJob {
    target: Handle,
    removed: Value,
    index: usize,
    length: usize,
    position: usize,
    replacement: Option<SequenceGrowth>,
    finished: bool,
}

impl ListPopJob {
    pub fn new(target: Handle, index: Option<Value>, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let sequence = meter.sequence(target)?;
        if sequence.kind != SequenceKind::List {
            return Err(Error::internal("list pop target is not a list"));
        }
        let length = sequence.elements.len();
        let index = match index {
            Some(index) => normalize_index(index, length, meter)?,
            None if length == 0 => return Err(Error::index("pop from empty list")),
            None => length - 1,
        };
        let removed = sequence.elements[index];
        let replacement = if index + 1 == length {
            None
        } else {
            let (elements, receipt) = meter.reserve_sequence_growth(length - 1)?;
            Some(SequenceGrowth { elements, receipt })
        };
        Ok(Self {
            target,
            removed,
            index,
            length,
            position: 0,
            replacement,
            finished: false,
        })
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("list pop job has already finished"));
        }
        if let Some(replacement) = &mut self.replacement
            && self.position + 1 < self.length
        {
            let source = if self.position < self.index {
                self.position
            } else {
                self.position + 1
            };
            let value = meter.sequence(self.target)?.elements[source];
            meter.work(1)?;
            replacement.elements.push(value);
            self.position += 1;
            return Ok(Progress::Continue);
        }
        meter.work(1)?;
        if let Some(replacement) = self.replacement.take() {
            meter.commit_sequence_replacement(
                self.target,
                replacement.elements,
                replacement.receipt,
            )?;
        } else {
            self.heap_pop_last(meter)?;
        }
        self.finished = true;
        Ok(Progress::Done(self.removed))
    }

    fn heap_pop_last(&self, meter: &mut Meter<'_>) -> Result<(), Error> {
        meter.sequence_mut(self.target)?.elements.pop();
        Ok(())
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(replacement) = self.replacement {
            meter.release_scratch(replacement.receipt);
        }
        Ok(())
    }
}

impl crate::trace::Trace for ListPopJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.removed.trace_handles(visitor);
        if let Some(replacement) = &self.replacement {
            for value in &replacement.elements {
                value.trace_handles(visitor);
            }
        }
    }
}

pub(crate) fn integer_or_none<C: PrimitiveContext>(
    value: Value,
    context: &C,
) -> Result<Option<i128>, Error> {
    match value {
        Value::None => Ok(None),
        Value::BigInt(handle) => Ok(Some(saturating_integer(context.bigint(handle)?))),
        _ => Err(Error::type_error("slice bounds must be integers or None")),
    }
}

fn saturating_integer(value: &crate::heap::BigInt) -> i128 {
    let negative = value.negative;
    if value.bit_length() > 127 {
        return if negative { i128::MIN } else { i128::MAX };
    }
    let mut magnitude = 0_u128;
    for (index, limb) in value.limbs.iter().take(4).enumerate() {
        magnitude |= u128::from(*limb) << (index * 32);
    }
    if negative {
        if magnitude > i128::MAX as u128 {
            i128::MIN
        } else {
            -(magnitude as i128)
        }
    } else if magnitude > i128::MAX as u128 {
        i128::MAX
    } else {
        magnitude as i128
    }
}

fn normalize_index<C: PrimitiveContext>(
    value: Value,
    length: usize,
    context: &C,
) -> Result<usize, Error> {
    let handle = value
        .as_bigint()
        .ok_or_else(|| Error::type_error("sequence index must be an integer"))?;
    let index = saturating_integer(context.bigint(handle)?);
    let adjusted = if index < 0 {
        index.saturating_add(length as i128)
    } else {
        index
    };
    if adjusted < 0 || adjusted >= length as i128 {
        return Err(Error::index("sequence index out of range"));
    }
    Ok(adjusted as usize)
}

#[derive(Debug)]
pub struct IndexJob {
    target: Value,
    target_index: usize,
    position: usize,
    byte_position: usize,
    finished: bool,
}

impl IndexJob {
    pub fn new(target: Value, index: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let length = match target {
            Value::List(handle) | Value::Tuple(handle) => meter.sequence(handle)?.elements.len(),
            Value::String(handle) => meter.string(handle)?.len() as usize,
            _ => return Err(Error::type_error("value does not support indexing")),
        };
        let target_index = normalize_index(index, length, meter)?;
        Ok(Self {
            target,
            target_index,
            position: 0,
            byte_position: 0,
            finished: false,
        })
    }

    pub fn creates_new_handle(&self) -> bool {
        matches!(self.target, Value::String(_))
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("index job has already finished"));
        }
        match self.target {
            Value::List(handle) | Value::Tuple(handle) => {
                meter.work(1)?;
                self.finished = true;
                Ok(Progress::Done(
                    meter.sequence(handle)?.elements[self.target_index],
                ))
            }
            Value::String(handle) if self.position < self.target_index => {
                let (_, width) = meter
                    .string(handle)?
                    .next_codepoint(self.byte_position)
                    .ok_or_else(|| Error::internal("string index position is invalid"))?;
                meter.work(1)?;
                self.position += 1;
                self.byte_position += width;
                Ok(Progress::Continue)
            }
            Value::String(handle) => {
                let (_, width) = meter
                    .string(handle)?
                    .next_codepoint(self.byte_position)
                    .ok_or_else(|| Error::internal("string index position is invalid"))?;
                let mut chunk = [0_u8; 4];
                chunk[..width].copy_from_slice(
                    &meter.string(handle)?.bytes[self.byte_position..self.byte_position + width],
                );
                meter.work(1)?;
                let output = meter.allocate_string(width)?;
                meter
                    .string_mut(output)?
                    .bytes
                    .extend_from_slice(&chunk[..width]);
                meter.string_mut(output)?.codepoints = 1;
                self.finished = true;
                Ok(Progress::Done(Value::String(output)))
            }
            _ => Err(Error::internal("index target is invalid")),
        }
    }
}

pub fn set_index(
    target: Value,
    index: Value,
    value: Value,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    meter.work(1)?;
    let handle = target
        .as_sequence()
        .map(|(handle, _)| handle)
        .ok_or_else(|| Error::type_error("value does not support indexed assignment"))?;
    if target.as_sequence().unwrap().1 != SequenceKind::List {
        return Err(Error::type_error(
            "tuple does not support indexed assignment",
        ));
    }
    let index = normalize_index(index, meter.sequence(handle)?.elements.len(), meter)?;
    meter.sequence_mut(handle)?.elements[index] = value;
    Ok(())
}

pub fn slice_range(
    length: usize,
    start: Option<i128>,
    stop: Option<i128>,
    step: i128,
) -> (i128, usize) {
    let length = length as i128;
    let (start, stop) = if step > 0 {
        let mut start = start.unwrap_or(0);
        let mut stop = stop.unwrap_or(length);
        if start < 0 {
            start += length;
        }
        if stop < 0 {
            stop += length;
        }
        (start.clamp(0, length), stop.clamp(0, length))
    } else {
        let mut start = start.unwrap_or(length - 1);
        let stop_is_explicit = stop.is_some();
        let mut stop = stop.unwrap_or(-1);
        if start < 0 {
            start += length;
        }
        if stop < 0 && stop_is_explicit {
            stop += length;
        }
        (start.clamp(-1, length - 1), stop.clamp(-1, length - 1))
    };
    let length = if step > 0 && stop > start {
        1 + (stop - start - 1) / step
    } else if step < 0 && stop < start {
        1 + (stop - start + 1) / step
    } else {
        0
    };
    (start, length as usize)
}

impl crate::trace::Trace for SequenceJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match self.operation {
            SequenceOperation::Construct { source, .. } => source.trace_handles(visitor),
            SequenceOperation::Concat { left, right, .. } => {
                left.trace_handles(visitor);
                right.trace_handles(visitor);
            }
            SequenceOperation::Repeat { source, .. }
            | SequenceOperation::RepeatString { source, .. }
            | SequenceOperation::SliceSequence { source, .. }
            | SequenceOperation::SliceString { source, .. } => source.trace_handles(visitor),
        }
        self.output.trace_handles(visitor);
        for handle in self.created.iter() {
            handle.trace_handles(visitor);
        }
    }
}

impl crate::trace::Trace for IndexJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
    }
}
