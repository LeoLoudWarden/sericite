use crate::accounting::{AllocationReceipt, Meter};
use crate::compare::CompareJob;
use crate::dict::DictAccessJob;
use crate::error::Error;
use crate::heap::Handle;
use crate::isa::CompareOp;
use crate::job::{Job, Progress};
use crate::metered::CreatedObjects;
use crate::sequence::{integer_or_none, slice_range};
use crate::trace::Trace;
use crate::value::{Contract, Value};

const DEEP_STACK_BLOCK: usize = 64;

#[derive(Debug)]
enum DeepTask {
    Empty,
    Node(Value, Value),
    CycleCheck {
        left: Value,
        right: Value,
        scan: usize,
    },
    Scalar(CompareJob),
    BeginScalar(Value, Value),
    Sequence {
        left: Value,
        right: Value,
        index: usize,
    },
    Dict {
        left: Value,
        right: Value,
        index: usize,
    },
    DictLookup {
        left: Value,
        right: Value,
        index: usize,
        job: DictAccessJob,
    },
    DictValue {
        left: Value,
        right: Value,
        index: usize,
        right_value: Value,
    },
    Schema {
        left: Handle,
        right: Handle,
        index: usize,
        candidate: usize,
    },
    SchemaName {
        left: Handle,
        right: Handle,
        index: usize,
        candidate: usize,
        job: CompareJob,
    },
    ContractPair {
        left: Contract,
        right: Contract,
    },
    Record {
        left: Value,
        right: Value,
        index: usize,
        candidate: usize,
    },
    RecordName {
        left: Value,
        right: Value,
        index: usize,
        candidate: usize,
        job: CompareJob,
    },
}

impl DeepTask {
    fn active_pair(&self) -> Option<(Handle, Handle)> {
        match self {
            Self::Sequence { left, right, .. }
            | Self::Dict { left, right, .. }
            | Self::Record { left, right, .. } => Some((left.as_handle()?, right.as_handle()?)),
            Self::Schema { left, right, .. } => Some((*left, *right)),
            _ => None,
        }
    }
}

impl Trace for DeepTask {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match self {
            Self::Empty => {}
            Self::Node(left, right)
            | Self::BeginScalar(left, right)
            | Self::CycleCheck { left, right, .. } => {
                left.trace_handles(visitor);
                right.trace_handles(visitor);
            }
            Self::Scalar(job) => job.trace_handles(visitor),
            Self::Sequence { left, right, .. }
            | Self::Dict { left, right, .. }
            | Self::Record { left, right, .. }
            | Self::RecordName { left, right, .. } => {
                left.trace_handles(visitor);
                right.trace_handles(visitor);
                if let Self::RecordName { job, .. } = self {
                    job.trace_handles(visitor);
                }
            }
            Self::Schema { left, right, .. } | Self::SchemaName { left, right, .. } => {
                left.trace_handles(visitor);
                right.trace_handles(visitor);
                if let Self::SchemaName { job, .. } = self {
                    job.trace_handles(visitor);
                }
            }
            Self::ContractPair { left, right } => {
                left.trace_handles(visitor);
                right.trace_handles(visitor);
            }
            Self::DictLookup {
                left, right, job, ..
            } => {
                left.trace_handles(visitor);
                right.trace_handles(visitor);
                job.trace_handles(visitor);
            }
            Self::DictValue {
                left,
                right,
                right_value,
                ..
            } => {
                left.trace_handles(visitor);
                right.trace_handles(visitor);
                right_value.trace_handles(visitor);
            }
        }
    }
}

#[derive(Debug)]
pub struct DeepCompareJob {
    current: DeepTask,
    stack: Vec<DeepTask>,
    receipts: Vec<AllocationReceipt>,
    finished: bool,
}

impl DeepCompareJob {
    pub fn new(left: Value, right: Value) -> Self {
        Self {
            current: DeepTask::Node(left, right),
            stack: Vec::new(),
            receipts: Vec::new(),
            finished: false,
        }
    }

    fn push(&mut self, task: DeepTask, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.stack.len() == self.stack.capacity() {
            let old_capacity = self.stack.capacity();
            let requested_bytes = (DEEP_STACK_BLOCK * size_of::<DeepTask>()) as u64;
            let receipt = meter.allocate_scratch(requested_bytes)?;
            if self.stack.try_reserve_exact(DEEP_STACK_BLOCK).is_err() {
                meter.release_scratch(receipt);
                return Err(Error::internal("deep comparison stack allocation failed"));
            }
            let actual_bytes =
                ((self.stack.capacity() - old_capacity) * size_of::<DeepTask>()) as u64;
            if actual_bytes > requested_bytes {
                let extra = match meter.allocate_scratch(actual_bytes - requested_bytes) {
                    Ok(receipt) => receipt,
                    Err(error) => {
                        self.stack.shrink_to(old_capacity);
                        meter.release_scratch(receipt);
                        return Err(error);
                    }
                };
                self.receipts.push(extra);
            }
            self.receipts.push(receipt);
        }
        self.stack.push(task);
        Ok(())
    }

    fn release_scratch(&mut self, meter: &mut Meter<'_>) {
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
    }

    fn finish(&mut self, result: bool, meter: &mut Meter<'_>) -> Progress<bool> {
        self.release_scratch(meter);
        self.current = DeepTask::Empty;
        self.finished = true;
        Progress::Done(result)
    }

    fn complete_true(&mut self, meter: &mut Meter<'_>) -> Progress<bool> {
        if let Some(parent) = self.stack.pop() {
            self.current = parent;
            Progress::Continue
        } else {
            self.finish(true, meter)
        }
    }

    fn finish_false(&mut self, meter: &mut Meter<'_>) -> Progress<bool> {
        self.finish(false, meter)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<bool>, Error> {
        if self.finished {
            return Err(Error::internal("deep comparison has already finished"));
        }
        let task = std::mem::replace(&mut self.current, DeepTask::Empty);
        match task {
            DeepTask::Empty => return Err(Error::internal("deep comparison task is missing")),
            DeepTask::Node(left, right) => {
                if let Err(error) = meter.work(1) {
                    self.current = DeepTask::Node(left, right);
                    return Err(error);
                }
                if let (Some(left_handle), Some(right_handle)) =
                    (left.as_handle(), right.as_handle())
                    && std::mem::discriminant(&left) == std::mem::discriminant(&right)
                    && left_handle == right_handle
                {
                    return Ok(self.complete_true(meter));
                }
                let left_numeric = matches!(left, Value::BigInt(_) | Value::Float(_));
                let right_numeric = matches!(right, Value::BigInt(_) | Value::Float(_));
                let same_type = std::mem::discriminant(&left) == std::mem::discriminant(&right);
                if !same_type && !(left_numeric && right_numeric) {
                    return Ok(self.finish_false(meter));
                }
                if matches!(
                    left,
                    Value::List(_)
                        | Value::Tuple(_)
                        | Value::Dict(_)
                        | Value::Schema(_)
                        | Value::Record(_)
                ) {
                    self.current = DeepTask::CycleCheck {
                        left,
                        right,
                        scan: 0,
                    };
                } else {
                    self.current = DeepTask::BeginScalar(left, right);
                }
            }
            DeepTask::BeginScalar(left, right) => {
                match CompareJob::new(left, right, CompareOp::Equal, meter) {
                    Ok(job) => self.current = DeepTask::Scalar(job),
                    Err(error) => {
                        self.current = DeepTask::BeginScalar(left, right);
                        return Err(error);
                    }
                }
            }
            DeepTask::CycleCheck { left, right, scan } => {
                if let Some(pair) = self.stack.get(scan).and_then(DeepTask::active_pair) {
                    if let Err(error) = meter.work(1) {
                        self.current = DeepTask::CycleCheck { left, right, scan };
                        return Err(error);
                    }
                    let left_handle = left
                        .as_handle()
                        .ok_or_else(|| Error::internal("left deep cycle handle is missing"))?;
                    let right_handle = right
                        .as_handle()
                        .ok_or_else(|| Error::internal("right deep cycle handle is missing"))?;
                    if pair == (left_handle, right_handle) {
                        return Ok(self.complete_true(meter));
                    }
                    self.current = DeepTask::CycleCheck {
                        left,
                        right,
                        scan: scan + 1,
                    };
                } else if let Some((left_handle, left_kind)) = left.as_sequence() {
                    let (right_handle, right_kind) = right
                        .as_sequence()
                        .ok_or_else(|| Error::internal("right sequence is missing"))?;
                    let left_len = meter.sequence(left_handle)?.elements.len();
                    let right_len = meter.sequence(right_handle)?.elements.len();
                    if left_kind != right_kind || left_len != right_len {
                        return Ok(self.finish_false(meter));
                    }
                    if left_len == 0 {
                        return Ok(self.complete_true(meter));
                    }
                    self.current = DeepTask::Sequence {
                        left,
                        right,
                        index: 0,
                    };
                } else if let Some(left_handle) = left.as_dict() {
                    let right_handle = right
                        .as_dict()
                        .ok_or_else(|| Error::internal("right dict is missing"))?;
                    if meter.dict(left_handle)?.len() != meter.dict(right_handle)?.len() {
                        return Ok(self.finish_false(meter));
                    }
                    if meter.dict(left_handle)?.is_empty() {
                        return Ok(self.complete_true(meter));
                    }
                    self.current = DeepTask::Dict {
                        left,
                        right,
                        index: 0,
                    };
                } else if let Some(left_handle) = left.as_record() {
                    let right_handle = right
                        .as_record()
                        .ok_or_else(|| Error::internal("right record is missing"))?;
                    let left_schema = meter.record(left_handle)?.schema;
                    let right_schema = meter.record(right_handle)?.schema;
                    self.push(
                        DeepTask::Record {
                            left,
                            right,
                            index: 0,
                            candidate: 0,
                        },
                        meter,
                    )?;
                    self.current = DeepTask::Schema {
                        left: left_schema,
                        right: right_schema,
                        index: 0,
                        candidate: 0,
                    };
                } else if let Some(left_handle) = left.as_schema() {
                    let right_handle = right
                        .as_schema()
                        .ok_or_else(|| Error::internal("right schema is missing"))?;
                    self.current = DeepTask::Schema {
                        left: left_handle,
                        right: right_handle,
                        index: 0,
                        candidate: 0,
                    };
                } else {
                    return Err(Error::internal("deep cycle value is not a container"));
                }
            }
            DeepTask::Scalar(mut job) => match job.step(meter) {
                Ok(Progress::Continue) => self.current = DeepTask::Scalar(job),
                Ok(Progress::Done(true)) => return Ok(self.complete_true(meter)),
                Ok(Progress::Done(false)) => return Ok(self.finish_false(meter)),
                Err(error) => {
                    self.current = DeepTask::Scalar(job);
                    return Err(error.into());
                }
            },
            DeepTask::Sequence { left, right, index } => {
                let left_handle = left
                    .as_sequence()
                    .map(|(handle, _)| handle)
                    .ok_or_else(|| Error::internal("left deep sequence is missing"))?;
                let right_handle = right
                    .as_sequence()
                    .map(|(handle, _)| handle)
                    .ok_or_else(|| Error::internal("right deep sequence is missing"))?;
                if index == meter.sequence(left_handle)?.elements.len() {
                    return Ok(self.complete_true(meter));
                }
                let left_child = meter.sequence(left_handle)?.elements[index];
                let right_child = meter.sequence(right_handle)?.elements[index];
                if let Err(error) = self.push(
                    DeepTask::Sequence {
                        left,
                        right,
                        index: index + 1,
                    },
                    meter,
                ) {
                    self.current = DeepTask::Sequence { left, right, index };
                    return Err(error);
                }
                self.current = DeepTask::Node(left_child, right_child);
            }
            DeepTask::Dict { left, right, index } => {
                let left_handle = left
                    .as_dict()
                    .ok_or_else(|| Error::internal("left deep dict is missing"))?;
                let right_handle = right
                    .as_dict()
                    .ok_or_else(|| Error::internal("right deep dict is missing"))?;
                if index == meter.dict(left_handle)?.len() {
                    return Ok(self.complete_true(meter));
                }
                let key = meter.dict(left_handle)?.entries[index].key;
                match DictAccessJob::get_optional(right_handle, key, meter) {
                    Ok(job) => {
                        self.current = DeepTask::DictLookup {
                            left,
                            right,
                            index,
                            job,
                        };
                    }
                    Err(error) => {
                        self.current = DeepTask::Dict { left, right, index };
                        return Err(error);
                    }
                }
            }
            DeepTask::DictLookup {
                left,
                right,
                index,
                mut job,
            } => match job.step(meter) {
                Ok(Progress::Continue) => {
                    self.current = DeepTask::DictLookup {
                        left,
                        right,
                        index,
                        job,
                    };
                }
                Ok(Progress::Done(right_value)) => {
                    if job.matched() != Some(true) {
                        return Ok(self.finish_false(meter));
                    }
                    self.current = DeepTask::DictValue {
                        left,
                        right,
                        index,
                        right_value,
                    };
                }
                Err(error) => {
                    self.current = DeepTask::DictLookup {
                        left,
                        right,
                        index,
                        job,
                    };
                    return Err(error);
                }
            },
            DeepTask::DictValue {
                left,
                right,
                index,
                right_value,
            } => {
                let left_value = meter
                    .dict(
                        left.as_dict()
                            .ok_or_else(|| Error::internal("left deep dict is missing"))?,
                    )?
                    .entries[index]
                    .value;
                if let Err(error) = self.push(
                    DeepTask::Dict {
                        left,
                        right,
                        index: index + 1,
                    },
                    meter,
                ) {
                    self.current = DeepTask::DictValue {
                        left,
                        right,
                        index,
                        right_value,
                    };
                    return Err(error);
                }
                self.current = DeepTask::Node(left_value, right_value);
            }
            DeepTask::Schema {
                left,
                right,
                index,
                candidate,
            } => {
                if meter.schema(left)?.fields.len() != meter.schema(right)?.fields.len() {
                    return Ok(self.finish_false(meter));
                }
                if index == meter.schema(left)?.fields.len() {
                    return Ok(self.complete_true(meter));
                }
                if candidate == meter.schema(right)?.fields.len() {
                    return Ok(self.finish_false(meter));
                }
                let left_name = meter.schema(left)?.fields[index].name;
                let right_name = meter.schema(right)?.fields[candidate].name;
                self.current = DeepTask::SchemaName {
                    left,
                    right,
                    index,
                    candidate,
                    job: CompareJob::new(
                        Value::String(left_name),
                        Value::String(right_name),
                        CompareOp::Equal,
                        meter,
                    )?,
                };
            }
            DeepTask::SchemaName {
                left,
                right,
                index,
                candidate,
                mut job,
            } => match job.step(meter)? {
                Progress::Continue => {
                    self.current = DeepTask::SchemaName {
                        left,
                        right,
                        index,
                        candidate,
                        job,
                    };
                }
                Progress::Done(false) => {
                    self.current = DeepTask::Schema {
                        left,
                        right,
                        index,
                        candidate: candidate + 1,
                    };
                }
                Progress::Done(true) => {
                    let left_contract = meter.schema(left)?.fields[index].contract;
                    let right_contract = meter.schema(right)?.fields[candidate].contract;
                    self.push(
                        DeepTask::Schema {
                            left,
                            right,
                            index: index + 1,
                            candidate: 0,
                        },
                        meter,
                    )?;
                    self.current = DeepTask::ContractPair {
                        left: left_contract,
                        right: right_contract,
                    };
                }
            },
            DeepTask::ContractPair { left, right } => match (left, right) {
                (Contract::Atom(left), Contract::Atom(right))
                | (Contract::NullableAtom(left), Contract::NullableAtom(right)) => {
                    return Ok(if left == right {
                        self.complete_true(meter)
                    } else {
                        self.finish_false(meter)
                    });
                }
                (Contract::Schema(left), Contract::Schema(right))
                | (Contract::NullableSchema(left), Contract::NullableSchema(right)) => {
                    self.current = DeepTask::Schema {
                        left,
                        right,
                        index: 0,
                        candidate: 0,
                    };
                }
                _ => return Ok(self.finish_false(meter)),
            },
            DeepTask::Record {
                left,
                right,
                index,
                candidate,
            } => {
                let left_schema = meter
                    .record(
                        left.as_record()
                            .ok_or_else(|| Error::internal("left deep record is missing"))?,
                    )?
                    .schema;
                let right_schema = meter
                    .record(
                        right
                            .as_record()
                            .ok_or_else(|| Error::internal("right deep record is missing"))?,
                    )?
                    .schema;
                if index == meter.schema(left_schema)?.fields.len() {
                    return Ok(self.complete_true(meter));
                }
                if candidate == meter.schema(right_schema)?.fields.len() {
                    return Ok(self.finish_false(meter));
                }
                let left_name = meter.schema(left_schema)?.fields[index].name;
                let right_name = meter.schema(right_schema)?.fields[candidate].name;
                self.current = DeepTask::RecordName {
                    left,
                    right,
                    index,
                    candidate,
                    job: CompareJob::new(
                        Value::String(left_name),
                        Value::String(right_name),
                        CompareOp::Equal,
                        meter,
                    )?,
                };
            }
            DeepTask::RecordName {
                left,
                right,
                index,
                candidate,
                mut job,
            } => match job.step(meter)? {
                Progress::Continue => {
                    self.current = DeepTask::RecordName {
                        left,
                        right,
                        index,
                        candidate,
                        job,
                    };
                }
                Progress::Done(false) => {
                    self.current = DeepTask::Record {
                        left,
                        right,
                        index,
                        candidate: candidate + 1,
                    };
                }
                Progress::Done(true) => {
                    let left_value = meter
                        .record(
                            left.as_record()
                                .ok_or_else(|| Error::internal("left deep record is missing"))?,
                        )?
                        .fields[index];
                    let right_value = meter
                        .record(
                            right
                                .as_record()
                                .ok_or_else(|| Error::internal("right deep record is missing"))?,
                        )?
                        .fields[candidate];
                    self.push(
                        DeepTask::Record {
                            left,
                            right,
                            index: index + 1,
                            candidate: 0,
                        },
                        meter,
                    )?;
                    self.current = DeepTask::Node(left_value, right_value);
                }
            },
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn disposal_hint(&self) -> usize {
        16 * (self.stack.len() + 2)
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match std::mem::replace(&mut self.current, DeepTask::Empty) {
            DeepTask::Scalar(_) => {}
            DeepTask::DictLookup { job, .. } => job.abort(meter)?,
            _ => {}
        }
        self.release_scratch(meter);
        Ok(())
    }
}

impl Job for DeepCompareJob {
    type Output = bool;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<bool>> {
        Ok(DeepCompareJob::step(self, meter)?)
    }
}

impl Trace for DeepCompareJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.current.trace_handles(visitor);
        for task in &self.stack {
            task.trace_handles(visitor);
        }
    }
}

#[derive(Debug)]
enum ContainsPhase {
    Start,
    Sequence {
        target: Handle,
        index: usize,
    },
    SequenceCompare {
        target: Handle,
        next: usize,
        job: DeepCompareJob,
    },
    String {
        target: Handle,
        needle: Handle,
        outer: usize,
        inner: usize,
    },
    Dict(DictAccessJob),
    Ready(bool),
    Done,
}

#[derive(Debug)]
pub struct ContainsJob {
    item: Value,
    container: Value,
    phase: ContainsPhase,
}

impl ContainsJob {
    pub fn new(item: Value, container: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let phase = match container {
            Value::List(handle) | Value::Tuple(handle) => {
                if meter.sequence(handle)?.elements.is_empty() {
                    ContainsPhase::Ready(false)
                } else {
                    ContainsPhase::Start
                }
            }
            Value::String(handle) => {
                let Value::String(needle) = item else {
                    return Err(Error::type_error("string membership requires a string"));
                };
                if meter.string(needle)?.is_empty() {
                    ContainsPhase::Ready(true)
                } else if meter.string(handle)?.is_empty() {
                    ContainsPhase::Ready(false)
                } else {
                    ContainsPhase::Start
                }
            }
            Value::Dict(_) => ContainsPhase::Start,
            _ => return Err(Error::type_error("value does not support membership")),
        };
        Ok(Self {
            item,
            container,
            phase,
        })
    }

    fn finish(&mut self, result: bool) -> Progress<bool> {
        self.phase = ContainsPhase::Done;
        Progress::Done(result)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<bool>, Error> {
        let phase = std::mem::replace(&mut self.phase, ContainsPhase::Done);
        match phase {
            ContainsPhase::Start => match self.container {
                Value::List(handle) | Value::Tuple(handle) => {
                    let item = meter.sequence(handle)?.elements[0];
                    self.phase = ContainsPhase::SequenceCompare {
                        target: handle,
                        next: 1,
                        job: DeepCompareJob::new(item, self.item),
                    };
                }
                Value::String(target) => {
                    let Value::String(needle) = self.item else {
                        return Err(Error::internal("string membership needle is missing"));
                    };
                    self.phase = ContainsPhase::String {
                        target,
                        needle,
                        outer: 0,
                        inner: 0,
                    };
                }
                Value::Dict(target) => match DictAccessJob::contains(target, self.item, meter) {
                    Ok(job) => self.phase = ContainsPhase::Dict(job),
                    Err(error) => {
                        self.phase = ContainsPhase::Start;
                        return Err(error);
                    }
                },
                _ => return Err(Error::internal("membership target is invalid")),
            },
            ContainsPhase::Sequence { target, index } => {
                let sequence = meter.sequence(target)?;
                if index == sequence.elements.len() {
                    return Ok(self.finish(false));
                }
                let candidate = sequence.elements[index];
                self.phase = ContainsPhase::SequenceCompare {
                    target,
                    next: index + 1,
                    job: DeepCompareJob::new(candidate, self.item),
                };
            }
            ContainsPhase::SequenceCompare {
                target,
                next,
                mut job,
            } => match job.step(meter) {
                Ok(Progress::Continue) => {
                    self.phase = ContainsPhase::SequenceCompare { target, next, job };
                }
                Ok(Progress::Done(true)) => return Ok(self.finish(true)),
                Ok(Progress::Done(false)) => {
                    self.phase = ContainsPhase::Sequence {
                        target,
                        index: next,
                    };
                }
                Err(error) => {
                    self.phase = ContainsPhase::SequenceCompare { target, next, job };
                    return Err(error);
                }
            },
            ContainsPhase::String {
                target,
                needle,
                outer,
                inner,
            } => {
                let (needle_length, target_codepoint, target_width, outer_width) = {
                    let target_value = meter.string(target)?;
                    let needle_value = meter.string(needle)?;
                    if outer == target_value.bytes.len() {
                        return Ok(self.finish(false));
                    }
                    let Some((target_codepoint, target_width)) =
                        target_value.next_codepoint(outer + inner)
                    else {
                        return Ok(self.finish(false));
                    };
                    let (needle_codepoint, _) = needle_value
                        .next_codepoint(inner)
                        .ok_or_else(|| Error::internal("membership needle position is invalid"))?;
                    let (_, outer_width) = target_value
                        .next_codepoint(outer)
                        .ok_or_else(|| Error::internal("membership target position is invalid"))?;
                    (
                        needle_value.bytes.len(),
                        target_codepoint,
                        (target_width, needle_codepoint),
                        outer_width,
                    )
                };
                let (target_width, needle_codepoint) = target_width;
                if let Err(error) = meter.work(1) {
                    self.phase = ContainsPhase::String {
                        target,
                        needle,
                        outer,
                        inner,
                    };
                    return Err(error);
                }
                if target_codepoint == needle_codepoint {
                    let inner = inner + target_width;
                    if inner == needle_length {
                        return Ok(self.finish(true));
                    }
                    self.phase = ContainsPhase::String {
                        target,
                        needle,
                        outer,
                        inner,
                    };
                } else {
                    self.phase = ContainsPhase::String {
                        target,
                        needle,
                        outer: outer + outer_width,
                        inner: 0,
                    };
                }
            }
            ContainsPhase::Dict(mut job) => match job.step(meter) {
                Ok(Progress::Continue) => self.phase = ContainsPhase::Dict(job),
                Ok(Progress::Done(Value::Bool(result))) => return Ok(self.finish(result)),
                Ok(Progress::Done(_)) => {
                    return Err(Error::internal("dict membership returned a non-bool"));
                }
                Err(error) => {
                    self.phase = ContainsPhase::Dict(job);
                    return Err(error);
                }
            },
            ContainsPhase::Ready(result) => return Ok(self.finish(result)),
            ContainsPhase::Done => {
                return Err(Error::internal("membership job has already finished"));
            }
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn disposal_hint(&self) -> usize {
        match &self.phase {
            ContainsPhase::SequenceCompare { job, .. } => job.disposal_hint() + 4,
            ContainsPhase::Dict(_) => 16,
            _ => 4,
        }
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            ContainsPhase::SequenceCompare { job, .. } => job.abort(meter),
            ContainsPhase::Dict(job) => job.abort(meter),
            _ => Ok(()),
        }
    }
}

impl Trace for ContainsJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.item.trace_handles(visitor);
        self.container.trace_handles(visitor);
        match &self.phase {
            ContainsPhase::SequenceCompare { job, .. } => job.trace_handles(visitor),
            ContainsPhase::Dict(job) => job.trace_handles(visitor),
            _ => {}
        }
    }
}

impl Job for ContainsJob {
    type Output = bool;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<bool>> {
        Ok(ContainsJob::step(self, meter)?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SequenceSearchMode {
    Count,
    Index,
}

#[derive(Debug)]
pub struct SequenceSearchJob {
    target: Handle,
    needle: Value,
    mode: SequenceSearchMode,
    next: usize,
    stop: usize,
    count: usize,
    comparison: Option<DeepCompareJob>,
    output: Option<Handle>,
    finished: bool,
}

impl SequenceSearchJob {
    fn new(
        target: Value,
        needle: Value,
        start: Option<Value>,
        stop: Option<Value>,
        mode: SequenceSearchMode,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let target = target
            .as_sequence()
            .map(|(handle, _)| handle)
            .ok_or_else(|| Error::type_error("sequence search requires a list or tuple"))?;
        let length = meter.sequence(target)?.elements.len();
        let (start, search_len) = match mode {
            SequenceSearchMode::Count => (0, length),
            SequenceSearchMode::Index => {
                let start = match start {
                    Some(value) => integer_or_none(value, meter)?,
                    None => None,
                };
                let stop = match stop {
                    Some(value) => integer_or_none(value, meter)?,
                    None => None,
                };
                slice_range(length, start, stop, 1)
            }
        };
        Ok(Self {
            target,
            needle,
            mode,
            next: start as usize,
            stop: start as usize + search_len,
            count: 0,
            comparison: None,
            output: None,
            finished: false,
        })
    }

    pub fn count(target: Value, needle: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(target, needle, None, None, SequenceSearchMode::Count, meter)
    }

    pub fn index(
        target: Value,
        needle: Value,
        start: Option<Value>,
        stop: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Self::new(
            target,
            needle,
            start,
            stop,
            SequenceSearchMode::Index,
            meter,
        )
    }

    fn finish(&mut self, result: usize, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let output = meter.allocate_bigint(2)?;
        let initialized = (|| {
            let result = u64::try_from(result)
                .map_err(|_| Error::internal("sequence search result exceeds u64"))?;
            let bigint = meter.bigint_mut(output)?;
            if result != 0 {
                bigint.limbs.push(result as u32);
                if result > u64::from(u32::MAX) {
                    bigint.limbs.push((result >> 32) as u32);
                }
            }
            let bits = bigint.bit_length();
            meter.check_integer_bits(bits)
        })();
        if let Err(error) = initialized {
            meter.release(output)?;
            return Err(error);
        }
        self.output = Some(output);
        self.finished = true;
        Ok(Progress::Done(Value::BigInt(output)))
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("sequence search job has already finished"));
        }
        if let Some(job) = &mut self.comparison {
            let matched = match job.step(meter)? {
                Progress::Continue => return Ok(Progress::Continue),
                Progress::Done(matched) => matched,
            };
            self.comparison = None;
            if matched && self.mode == SequenceSearchMode::Index {
                return self.finish(self.next - 1, meter);
            }
            if matched {
                self.count += 1;
            }
        }
        if self.next == self.stop {
            return match self.mode {
                SequenceSearchMode::Count => self.finish(self.count, meter),
                SequenceSearchMode::Index => {
                    self.finished = true;
                    Err(Error::value("sequence index did not find the value"))
                }
            };
        }
        let candidate = meter.sequence(self.target)?.elements[self.next];
        self.next += 1;
        self.comparison = Some(DeepCompareJob::new(candidate, self.needle));
        Ok(Progress::Continue)
    }

    pub fn created_len(&self) -> usize {
        usize::from(self.output.is_some())
    }

    pub fn take_created(&mut self) -> Option<CreatedObjects> {
        self.output.take().map(CreatedObjects::single)
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.comparison.take() {
            job.abort(meter)?;
        }
        if let Some(output) = self.output {
            meter.release(output)?;
        }
        Ok(())
    }
}

impl Trace for SequenceSearchJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.needle.trace_handles(visitor);
        if let Some(job) = &self.comparison {
            job.trace_handles(visitor);
        }
        self.output.trace_handles(visitor);
    }
}

#[cfg(test)]
mod tests {
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::deep::{ContainsJob, DeepCompareJob};
    use crate::error::ResourceKind;
    use crate::job::Progress;
    use crate::vm::RegisterVm;

    #[test]
    fn denied_work_and_scratch_resume_deep_jobs_without_losing_frames() {
        let unlimited = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let mut kernel = Kernel::new(unlimited);
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "a = {'x': [1, 2], 'y': (3, 4)}\nb = {'y': (3, 4), 'x': [1, 2]}\nitem = [1]\nitems = [[0], [1]]\n",
                CompileLimits::default(),
            )
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let a = vm.register(&program, "a").unwrap();
        let b = vm.register(&program, "b").unwrap();
        let mut job = DeepCompareJob::new(a, b);
        let mut work_denials = 0;
        let mut heap_denials = 0;
        let mut turn = 1;
        loop {
            let work = meter.account_work(root).unwrap();
            let live = meter.live_heap_bytes(root).unwrap();
            meter.ledger.set_limits_for_test(
                root,
                ResourceLimits {
                    max_work: if heap_denials == 0 {
                        None
                    } else {
                        (turn % 2 == 0).then_some(work)
                    },
                    max_live_heap_bytes: if heap_denials == 0 || turn % 2 != 0 {
                        live
                    } else {
                        u64::MAX
                    },
                    ..unlimited
                },
            );
            turn += 1;
            match job.step(&mut meter) {
                Ok(Progress::Done(result)) => {
                    assert!(result);
                    meter.ledger.set_limits_for_test(root, unlimited);
                    break;
                }
                Ok(Progress::Continue) => {}
                Err(error) => {
                    if error.resource == Some(ResourceKind::Work) {
                        work_denials += 1;
                    } else {
                        assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
                        heap_denials += 1;
                    }
                }
            }
            meter.ledger.set_limits_for_test(root, unlimited);
        }
        assert!(work_denials > 10);
        assert!(heap_denials > 0);

        let item = vm.register(&program, "item").unwrap();
        let items = vm.register(&program, "items").unwrap();
        let mut contains = ContainsJob::new(item, items, &mut meter).unwrap();
        let mut contains_denials = 0;
        let mut resume = false;
        loop {
            let work = meter.account_work(root).unwrap();
            let live = meter.live_heap_bytes(root).unwrap();
            meter.ledger.set_limits_for_test(
                root,
                ResourceLimits {
                    max_work: if resume { None } else { Some(work) },
                    max_live_heap_bytes: if resume { u64::MAX } else { live },
                    ..unlimited
                },
            );
            match contains.step(&mut meter) {
                Ok(Progress::Done(result)) => {
                    assert!(result);
                    meter.ledger.set_limits_for_test(root, unlimited);
                    break;
                }
                Ok(Progress::Continue) => {
                    resume = false;
                }
                Err(error) => {
                    assert!(matches!(
                        error.resource,
                        Some(ResourceKind::Work | ResourceKind::LiveHeapBytes)
                    ));
                    contains_denials += 1;
                    resume = true;
                }
            }
            meter.ledger.set_limits_for_test(root, unlimited);
        }
        assert!(contains_denials > 5);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
