use crate::accounting::{AllocationReceipt, Meter};
use crate::compare::CompareJob;
use crate::compiler::CompiledProgram;
use crate::diagnostic::{contract_violation, missing_attribute};
use crate::dict::DictAccessJob;
use crate::error::Error;
use crate::heap::{Handle, SchemaField};
use crate::isa::{CompareOp, ContractOperand, ContractOperandKind, FieldOperand};
use crate::job::{Job, Progress};
use crate::trace::Trace;
use crate::value::{Contract, ContractTag, Value};

const STACK_BLOCK: usize = 64;

pub(crate) fn resolve_contract(
    operand: ContractOperand,
    registers: &[Option<Value>],
) -> Result<Option<Contract>, Error> {
    let (register, nullable) = match operand.kind {
        ContractOperandKind::Omitted => return Ok(None),
        ContractOperandKind::Atom(tag) => return Ok(Some(Contract::Atom(tag))),
        ContractOperandKind::NullableAtom(tag) => {
            return Ok(Some(Contract::NullableAtom(tag)));
        }
        ContractOperandKind::Schema(register) => (register, false),
        ContractOperandKind::NullableSchema(register) => (register, true),
    };
    let value = registers
        .get(register as usize)
        .copied()
        .flatten()
        .ok_or_else(|| Error::name("undefined contract at runtime"))?;
    let schema = value
        .as_schema()
        .ok_or_else(|| Error::contract("annotation value is not a contract"))?;
    Ok(Some(if nullable {
        Contract::NullableSchema(schema)
    } else {
        Contract::Schema(schema)
    }))
}

#[derive(Debug)]
enum ContractTask {
    Empty,
    Check(Value, Contract),
    Schema {
        actual: Handle,
        expected: Handle,
        index: usize,
    },
    Find {
        actual: Handle,
        expected: Handle,
        index: usize,
        candidate: usize,
    },
    CompareName {
        actual: Handle,
        expected: Handle,
        index: usize,
        candidate: usize,
        job: CompareJob,
    },
}

impl Trace for ContractTask {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match self {
            Self::Empty => {}
            Self::Check(value, contract) => {
                value.trace_handles(visitor);
                contract.trace_handles(visitor);
            }
            Self::Schema {
                actual, expected, ..
            }
            | Self::Find {
                actual, expected, ..
            }
            | Self::CompareName {
                actual, expected, ..
            } => {
                actual.trace_handles(visitor);
                expected.trace_handles(visitor);
                if let Self::CompareName { job, .. } = self {
                    job.trace_handles(visitor);
                }
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct ContractCheckJob {
    current: ContractTask,
    stack: Vec<ContractTask>,
    receipts: Vec<AllocationReceipt>,
    finished: bool,
}

impl ContractCheckJob {
    pub(crate) fn new(value: Value, contract: Contract) -> Self {
        Self {
            current: ContractTask::Check(value, contract),
            stack: Vec::new(),
            receipts: Vec::new(),
            finished: false,
        }
    }

    fn push(&mut self, task: ContractTask, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.stack.len() == self.stack.capacity() {
            let old_capacity = self.stack.capacity();
            let requested = (STACK_BLOCK * size_of::<ContractTask>()) as u64;
            let receipt = meter.allocate_scratch(requested)?;
            if self.stack.try_reserve_exact(STACK_BLOCK).is_err() {
                meter.release_scratch(receipt);
                return Err(Error::internal("contract stack allocation failed"));
            }
            let actual =
                ((self.stack.capacity() - old_capacity) * size_of::<ContractTask>()) as u64;
            if actual > requested {
                let extra = match meter.allocate_scratch(actual - requested) {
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
        self.current = ContractTask::Empty;
        self.finished = true;
        Progress::Done(result)
    }

    fn complete(&mut self, result: bool, meter: &mut Meter<'_>) -> Result<Progress<bool>, Error> {
        if !result {
            return Ok(self.finish(false, meter));
        }
        if let Some(parent) = self.stack.pop() {
            self.current = parent;
            Ok(Progress::Continue)
        } else {
            Ok(self.finish(true, meter))
        }
    }

    fn tag_matches(value: Value, tag: ContractTag) -> bool {
        match tag {
            ContractTag::Any => true,
            ContractTag::None => matches!(value, Value::None),
            ContractTag::Int => matches!(value, Value::BigInt(_)),
            ContractTag::Float => matches!(value, Value::Float(_)),
            ContractTag::Str => matches!(value, Value::String(_)),
            ContractTag::Bool => matches!(value, Value::Bool(_)),
            ContractTag::List => matches!(value, Value::List(_)),
            ContractTag::Dict => matches!(value, Value::Dict(_)),
            ContractTag::Tuple => matches!(value, Value::Tuple(_)),
            ContractTag::Function => matches!(value, Value::Function(_)),
            ContractTag::Record => matches!(value, Value::Record(_)),
        }
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<bool>, Error> {
        if self.finished {
            return Err(Error::internal("contract check has already finished"));
        }
        let task = std::mem::replace(&mut self.current, ContractTask::Empty);
        match task {
            ContractTask::Empty => return Err(Error::internal("contract task is missing")),
            ContractTask::Check(value, contract) => {
                meter.work(1)?;
                match contract {
                    Contract::Atom(tag) => {
                        let result = Self::tag_matches(value, tag);
                        return self.complete(result, meter);
                    }
                    Contract::NullableAtom(tag) => {
                        let result = matches!(value, Value::None) || Self::tag_matches(value, tag);
                        return self.complete(result, meter);
                    }
                    Contract::Schema(expected) | Contract::NullableSchema(expected) => {
                        if matches!(contract, Contract::NullableSchema(_))
                            && matches!(value, Value::None)
                        {
                            return self.complete(true, meter);
                        }
                        let Some(actual) = value.as_record() else {
                            return self.complete(false, meter);
                        };
                        self.current = ContractTask::Schema {
                            actual,
                            expected,
                            index: 0,
                        };
                    }
                }
            }
            ContractTask::Schema {
                actual,
                expected,
                index,
            } => {
                if index == meter.schema(expected)?.fields.len() {
                    return self.complete(true, meter);
                }
                self.current = ContractTask::Find {
                    actual,
                    expected,
                    index,
                    candidate: 0,
                };
            }
            ContractTask::Find {
                actual,
                expected,
                index,
                candidate,
            } => {
                let actual_schema = meter.record(actual)?.schema;
                if candidate == meter.schema(actual_schema)?.fields.len() {
                    return self.complete(false, meter);
                }
                let left = meter.schema(actual_schema)?.fields[candidate].name;
                let right = meter.schema(expected)?.fields[index].name;
                self.current = ContractTask::CompareName {
                    actual,
                    expected,
                    index,
                    candidate,
                    job: CompareJob::new(
                        Value::String(left),
                        Value::String(right),
                        CompareOp::Equal,
                        meter,
                    )?,
                };
            }
            ContractTask::CompareName {
                actual,
                expected,
                index,
                candidate,
                mut job,
            } => match job.step(meter)? {
                Progress::Continue => {
                    self.current = ContractTask::CompareName {
                        actual,
                        expected,
                        index,
                        candidate,
                        job,
                    };
                }
                Progress::Done(false) => {
                    self.current = ContractTask::Find {
                        actual,
                        expected,
                        index,
                        candidate: candidate + 1,
                    };
                }
                Progress::Done(true) => {
                    let value = meter.record(actual)?.fields[candidate];
                    let contract = meter.schema(expected)?.fields[index].contract;
                    self.push(
                        ContractTask::Schema {
                            actual,
                            expected,
                            index: index + 1,
                        },
                        meter,
                    )?;
                    self.current = ContractTask::Check(value, contract);
                }
            },
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) {
        self.release_scratch(meter);
    }
}

impl Trace for ContractCheckJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.current.trace_handles(visitor);
        for task in &self.stack {
            task.trace_handles(visitor);
        }
    }
}

#[derive(Debug)]
enum AttributePhase {
    Find,
    Compare {
        candidate: usize,
        position: usize,
    },
    Check {
        candidate: usize,
        job: ContractCheckJob,
    },
    Done,
}

#[derive(Debug)]
pub(crate) struct AttributeJob {
    target: Handle,
    name: String,
    label: Option<u32>,
    value: Option<Value>,
    candidate: usize,
    phase: AttributePhase,
}

impl AttributeJob {
    pub(crate) fn new(
        target: Value,
        name: &str,
        value: Option<Value>,
        label: Option<u32>,
    ) -> Result<Self, Error> {
        let target = target
            .as_record()
            .ok_or_else(|| Error::attribute("value has no record fields"))?;
        Ok(Self {
            target,
            name: name.to_owned(),
            label,
            value,
            candidate: 0,
            phase: AttributePhase::Find,
        })
    }

    pub(crate) fn step_with(
        &mut self,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        let phase = std::mem::replace(&mut self.phase, AttributePhase::Done);
        match phase {
            AttributePhase::Find => {
                let schema = meter.record(self.target)?.schema;
                if self.candidate == meter.schema(schema)?.fields.len() {
                    return Err(missing_attribute(
                        self.target,
                        program.diagnostic_name(self.label),
                        &self.name,
                        meter,
                    )?);
                }
                self.phase = AttributePhase::Compare {
                    candidate: self.candidate,
                    position: 0,
                };
            }
            AttributePhase::Compare {
                candidate,
                position,
            } => {
                let schema = meter.record(self.target)?.schema;
                let handle = meter.schema(schema)?.fields[candidate].name;
                let expected = self.name.as_bytes();
                let actual = meter.string(handle)?.as_bytes();
                if actual.len() != expected.len() {
                    meter.work(1)?;
                    self.candidate = candidate + 1;
                    self.phase = AttributePhase::Find;
                    return Ok(Progress::Continue);
                }
                if position < expected.len() {
                    let matches = actual[position] == expected[position];
                    meter.work(1)?;
                    if matches {
                        self.phase = AttributePhase::Compare {
                            candidate,
                            position: position + 1,
                        };
                    } else {
                        self.candidate = candidate + 1;
                        self.phase = AttributePhase::Find;
                    }
                    return Ok(Progress::Continue);
                }
                if let Some(value) = self.value {
                    let contract = meter.schema(schema)?.fields[candidate].contract;
                    self.phase = AttributePhase::Check {
                        candidate,
                        job: ContractCheckJob::new(value, contract),
                    };
                } else {
                    self.phase = AttributePhase::Done;
                    return Ok(Progress::Done(meter.record(self.target)?.fields[candidate]));
                }
            }
            AttributePhase::Check { candidate, mut job } => match job.step(meter)? {
                Progress::Continue => self.phase = AttributePhase::Check { candidate, job },
                Progress::Done(false) => {
                    let schema = meter.record(self.target)?.schema;
                    let field = meter.schema(schema)?.fields[candidate];
                    return Err(contract_violation(
                        &format!("field {}", self.name),
                        field.contract,
                        program.diagnostic_name(
                            program.diagnostic_field_label(self.label, &self.name),
                        ),
                        self.value.ok_or_else(|| {
                            Error::internal("attribute assignment value is missing")
                        })?,
                        meter,
                    )?);
                }
                Progress::Done(true) => {
                    meter.record_mut(self.target)?.fields[candidate] = self
                        .value
                        .ok_or_else(|| Error::internal("attribute assignment value is missing"))?;
                    self.phase = AttributePhase::Done;
                    return Ok(Progress::Done(Value::None));
                }
            },
            AttributePhase::Done => return Err(Error::internal("attribute job has finished")),
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let AttributePhase::Check { job, .. } = self.phase {
            job.abort(meter);
        }
        Ok(())
    }
}

impl Trace for AttributeJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.value.trace_handles(visitor);
        if let AttributePhase::Check { job, .. } = &self.phase {
            job.trace_handles(visitor);
        }
    }
}

#[derive(Debug)]
pub(crate) struct SchemaBuildJob {
    output: Handle,
    fields_start: u32,
    fields_len: usize,
    position: usize,
}

impl SchemaBuildJob {
    pub(crate) fn new(
        fields_start: u32,
        fields_len: usize,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        Ok(Self {
            output: meter.allocate_schema(fields_len)?,
            fields_start,
            fields_len,
            position: 0,
        })
    }

    pub(crate) fn step_with(
        &mut self,
        fields: &[FieldOperand],
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.position == self.fields_len {
            return Ok(Progress::Done(Value::Schema(self.output)));
        }
        let field = fields
            .get(self.fields_start as usize + self.position)
            .copied()
            .ok_or_else(|| Error::internal("schema field operand is missing"))?;
        let name = registers
            .get(field.name as usize)
            .copied()
            .flatten()
            .and_then(Value::as_string)
            .ok_or_else(|| Error::internal("schema field name is not a string"))?;
        let contract = resolve_contract(field.contract, registers)?
            .unwrap_or(Contract::Atom(ContractTag::Any));
        meter.work(1)?;
        meter
            .schema_mut(self.output)?
            .fields
            .push(SchemaField { name, contract });
        self.position += 1;
        Ok(Progress::Continue)
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        meter.release(self.output)
    }
}

impl Trace for SchemaBuildJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
    }
}

#[derive(Debug)]
enum RecordFromDictPhase {
    Find {
        index: usize,
        job: DictAccessJob,
    },
    Check {
        index: usize,
        value: Value,
        job: ContractCheckJob,
    },
    Done,
}

#[derive(Debug)]
pub(crate) struct RecordFromDictJob {
    schema: Handle,
    diagnostic_label: Option<u32>,
    data: Handle,
    output: Handle,
    created: Option<Handle>,
    index: usize,
    phase: RecordFromDictPhase,
}

impl RecordFromDictJob {
    pub(crate) fn new(
        schema: Value,
        data: Value,
        diagnostic_label: Option<u32>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let schema = schema
            .as_schema()
            .ok_or_else(|| Error::type_error("record conversion requires a schema"))?;
        let data = data
            .as_dict()
            .ok_or_else(|| Error::type_error("record conversion requires a dict"))?;
        let count = meter.schema(schema)?.fields.len();
        if meter.dict(data)?.len() != count {
            return Err(Error::contract(
                "record conversion requires an exact field set",
            ));
        }
        Ok(Self {
            schema,
            diagnostic_label,
            data,
            output: meter.allocate_record(schema, count)?,
            created: None,
            index: 0,
            phase: RecordFromDictPhase::Done,
        })
    }

    pub(crate) fn step_with(
        &mut self,
        program: &CompiledProgram,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        let phase = std::mem::replace(&mut self.phase, RecordFromDictPhase::Done);
        match phase {
            RecordFromDictPhase::Find { index, mut job } => match job.step(meter)? {
                Progress::Continue => self.phase = RecordFromDictPhase::Find { index, job },
                Progress::Done(value) => {
                    if job.matched() != Some(true) {
                        return Err(Error::contract("record conversion field is missing"));
                    }
                    let contract = meter.schema(self.schema)?.fields[index].contract;
                    self.phase = RecordFromDictPhase::Check {
                        index,
                        value,
                        job: ContractCheckJob::new(value, contract),
                    };
                }
            },
            RecordFromDictPhase::Check {
                index,
                value,
                mut job,
            } => match job.step(meter)? {
                Progress::Continue => self.phase = RecordFromDictPhase::Check { index, value, job },
                Progress::Done(false) => {
                    let field = meter.schema(self.schema)?.fields[index];
                    let name = crate::diagnostic::string_text(field.name, meter)?;
                    return Err(contract_violation(
                        &format!("field {name}"),
                        field.contract,
                        program.diagnostic_name(
                            program.diagnostic_field_label(self.diagnostic_label, &name),
                        ),
                        value,
                        meter,
                    )?);
                }
                Progress::Done(true) => {
                    meter.record_mut(self.output)?.fields.push(value);
                    self.index = index + 1;
                    self.phase = RecordFromDictPhase::Done;
                }
            },
            RecordFromDictPhase::Done => {
                if self.index == meter.schema(self.schema)?.fields.len() {
                    self.created = Some(self.output);
                    return Ok(Progress::Done(Value::Record(self.output)));
                }
                let name = meter.schema(self.schema)?.fields[self.index].name;
                self.phase = RecordFromDictPhase::Find {
                    index: self.index,
                    job: DictAccessJob::get_optional(self.data, Value::String(name), meter)?,
                };
            }
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn take_created(&mut self) -> Option<Handle> {
        self.created.take()
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let RecordFromDictPhase::Check { job, .. } = self.phase {
            job.abort(meter);
        }
        meter.release(self.output)
    }
}

impl Trace for RecordFromDictJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.schema.trace_handles(visitor);
        self.data.trace_handles(visitor);
        self.output.trace_handles(visitor);
        match &self.phase {
            RecordFromDictPhase::Find { job, .. } => job.trace_handles(visitor),
            RecordFromDictPhase::Check { value, job, .. } => {
                value.trace_handles(visitor);
                job.trace_handles(visitor);
            }
            RecordFromDictPhase::Done => {}
        }
    }
}

pub(crate) fn record_schema(value: Value, meter: &mut Meter<'_>) -> Result<Value, Error> {
    let record = value
        .as_record()
        .ok_or_else(|| Error::type_error("schema.from_record requires a record"))?;
    Ok(Value::Schema(meter.record(record)?.schema))
}

#[derive(Debug)]
enum DictFromRecordPhase {
    Initialize,
    Write { index: usize, job: DictAccessJob },
    Done,
}

#[derive(Debug)]
pub(crate) struct DictFromRecordJob {
    record: Handle,
    output: Handle,
    created: Option<Handle>,
    index: usize,
    phase: DictFromRecordPhase,
}

impl DictFromRecordJob {
    pub(crate) fn new(record: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let record = record
            .as_record()
            .ok_or_else(|| Error::type_error("dict.from_record requires a record"))?;
        let count = meter.record(record)?.fields.len();
        let table = count
            .checked_mul(2)
            .and_then(|value| value.checked_next_power_of_two())
            .unwrap_or(1);
        Ok(Self {
            record,
            output: meter.allocate_dict(count, table)?,
            created: None,
            index: 0,
            phase: DictFromRecordPhase::Initialize,
        })
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let phase = std::mem::replace(&mut self.phase, DictFromRecordPhase::Done);
        match phase {
            DictFromRecordPhase::Initialize => {
                if meter.dict(self.output)?.table.len() == meter.dict(self.output)?.table.capacity()
                {
                    self.phase = DictFromRecordPhase::Done;
                } else {
                    meter.work(1)?;
                    meter.dict_mut(self.output)?.table.push(None);
                    self.phase = DictFromRecordPhase::Initialize;
                }
            }
            DictFromRecordPhase::Write { index, mut job } => {
                if job.step(meter)? == Progress::Done(Value::None) {
                    self.index = index + 1;
                    self.phase = DictFromRecordPhase::Done;
                } else {
                    self.phase = DictFromRecordPhase::Write { index, job };
                }
            }
            DictFromRecordPhase::Done => {
                let schema = meter.record(self.record)?.schema;
                if self.index == meter.schema(schema)?.fields.len() {
                    self.created = Some(self.output);
                    return Ok(Progress::Done(Value::Dict(self.output)));
                }
                let name = meter.schema(schema)?.fields[self.index].name;
                let value = meter.record(self.record)?.fields[self.index];
                self.phase = DictFromRecordPhase::Write {
                    index: self.index,
                    job: DictAccessJob::set(self.output, Value::String(name), value, meter)?,
                };
            }
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn take_created(&mut self) -> Option<Handle> {
        self.created.take()
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        meter.release(self.output)
    }
}

impl Trace for DictFromRecordJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.record.trace_handles(visitor);
        self.output.trace_handles(visitor);
        if let DictFromRecordPhase::Write { job, .. } = &self.phase {
            job.trace_handles(visitor);
        }
    }
}
