use crate::accounting::{AllocationReceipt, Meter};
use crate::compare::CompareJob;
use crate::error::{Error, ResourceKind};
use crate::heap::{DICT_ENTRY_BYTES, DICT_SLOT_BYTES, DictEntry, Handle};
use crate::isa::CompareOp;
use crate::job::{Job, Progress};
use crate::metered::{CreatedObjects, MeteredVec};
use crate::trace::Trace;
use crate::value::{SequenceKind, Value};

const NUMERIC_MODULUS: u64 = (1_u64 << 61) - 1;
const TWO_TO_32: u64 = 1_u64 << 32;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn signed_numeric_hash(magnitude: u64, negative: bool) -> u64 {
    if magnitude == 0 {
        return 0;
    }
    if negative {
        NUMERIC_MODULUS - magnitude
    } else {
        magnitude
    }
}

fn float_hash(bits: u64) -> u64 {
    let negative = bits >> 63 != 0;
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & 0x000f_ffff_ffff_ffff;
    if exponent == 0x7ff {
        return if fraction != 0 {
            0x5eed_c0de
        } else if negative {
            271_828
        } else {
            314_159
        };
    }
    let (mantissa, binary_exponent) = if exponent == 0 {
        (fraction, -1074)
    } else {
        (fraction | 0x0010_0000_0000_0000, exponent - 1023 - 52)
    };
    if mantissa == 0 {
        return 0;
    }
    let rotation = binary_exponent.rem_euclid(61) as u32;
    let factor = 1_u64 << rotation;
    let magnitude = ((mantissa as u128 * factor as u128) % NUMERIC_MODULUS as u128) as u64;
    signed_numeric_hash(magnitude, negative)
}

#[derive(Debug)]
enum KeyHashKind {
    Scalar(u64),
    BigInt {
        handle: Handle,
        index: usize,
        accumulator: u64,
        factor: u64,
    },
    String {
        handle: Handle,
        position: usize,
        accumulator: u64,
    },
}

#[derive(Debug)]
pub struct KeyHashJob {
    key: Value,
    kind: KeyHashKind,
    started: bool,
    finished: bool,
}

impl KeyHashJob {
    pub fn new(key: Value) -> Result<Self, Error> {
        let kind = match key {
            Value::None => KeyHashKind::Scalar(0x4e6f_6e65),
            Value::Bool(false) => KeyHashKind::Scalar(0x0066_616c_7365),
            Value::Bool(true) => KeyHashKind::Scalar(0x7472_7565),
            Value::Float(bits) if f64::from_bits(bits).is_nan() => {
                return Err(Error::type_error("NaN dict keys are not allowed"));
            }
            Value::Float(bits) => KeyHashKind::Scalar(float_hash(bits)),
            Value::BigInt(handle) => KeyHashKind::BigInt {
                handle,
                index: 0,
                accumulator: 0,
                factor: 1,
            },
            Value::String(handle) => KeyHashKind::String {
                handle,
                position: 0,
                accumulator: FNV_OFFSET ^ 0x5354_5249_4e47,
            },
            Value::List(_)
            | Value::Tuple(_)
            | Value::Dict(_)
            | Value::Function(_)
            | Value::Schema(_)
            | Value::Record(_)
            | Value::Module(_)
            | Value::Vm(_)
            | Value::Vfs(_) => {
                return Err(Error::type_error("dict key is not hashable"));
            }
        };
        Ok(Self {
            key,
            kind,
            started: false,
            finished: false,
        })
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<u64>, Error> {
        if self.finished {
            return Err(Error::internal("key hash job has already finished"));
        }
        if !self.started {
            meter.work(1)?;
            self.started = true;
            if !matches!(self.kind, KeyHashKind::Scalar(_)) {
                return Ok(Progress::Continue);
            }
        }
        let result = match &mut self.kind {
            KeyHashKind::Scalar(hash) => *hash,
            KeyHashKind::BigInt {
                handle,
                index,
                accumulator,
                factor,
            } => {
                let (length, negative, limb) = {
                    let value = meter.bigint(*handle)?;
                    (
                        value.limbs.len(),
                        value.negative,
                        value.limbs.get(*index).copied(),
                    )
                };
                if *index == length {
                    self.finished = true;
                    return Ok(Progress::Done(signed_numeric_hash(*accumulator, negative)));
                }
                meter.work(1)?;
                *accumulator = ((*accumulator as u128 + limb.unwrap() as u128 * *factor as u128)
                    % NUMERIC_MODULUS as u128) as u64;
                *factor = ((*factor as u128 * TWO_TO_32 as u128) % NUMERIC_MODULUS as u128) as u64;
                *index += 1;
                if *index != length {
                    return Ok(Progress::Continue);
                }
                signed_numeric_hash(*accumulator, negative)
            }
            KeyHashKind::String {
                handle,
                position,
                accumulator,
            } => {
                let (length, byte) = {
                    let value = meter.string(*handle)?;
                    (value.bytes.len(), value.bytes.get(*position).copied())
                };
                if *position == length {
                    self.finished = true;
                    return Ok(Progress::Done(*accumulator));
                }
                meter.work(1)?;
                *accumulator ^= u64::from(byte.unwrap());
                *accumulator = accumulator.wrapping_mul(FNV_PRIME);
                *position += 1;
                if *position != length {
                    return Ok(Progress::Continue);
                }
                *accumulator
            }
        };
        self.finished = true;
        Ok(Progress::Done(result))
    }
}

impl Trace for KeyHashJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.key.trace_handles(visitor);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccessKind {
    Get,
    GetOptional,
    GetDefault,
    Contains,
    Set,
    Pop,
}

#[derive(Debug)]
enum AccessPhase {
    Hash(KeyHashJob),
    Probe { slot: usize },
    Found { entry: usize },
    BeginCompare { slot: usize },
    Compare { slot: usize, job: Box<CompareJob> },
    InitializeMigration,
    MigrateEntry,
    MigrateProbe { slot: usize },
    Insert { slot: usize },
    RemoveInitializeTable,
    RemoveCopyEntry,
    RemoveProbe { slot: usize },
    RemoveCommit,
    Done,
}

#[derive(Debug)]
struct DictRemoval {
    entries: Vec<DictEntry>,
    table: Vec<Option<usize>>,
    receipt: AllocationReceipt,
    removed_entry: usize,
    next_entry: usize,
}

impl DictRemoval {
    fn new(target: Handle, removed_entry: usize, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let (entry_capacity, table_capacity) = {
            let dict = meter.dict(target)?;
            (dict.entries.len() - 1, dict.table.capacity())
        };
        let requested =
            entry_capacity as u64 * DICT_ENTRY_BYTES + table_capacity as u64 * DICT_SLOT_BYTES;
        let mut receipt = meter.allocate_scratch(requested)?;
        let mut entries = Vec::new();
        let mut table = Vec::new();
        if entries.try_reserve_exact(entry_capacity).is_err()
            || table.try_reserve_exact(table_capacity).is_err()
        {
            meter.release_scratch(receipt);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "dict removal allocation failed",
            ));
        }
        let actual = entries.capacity() as u64 * DICT_ENTRY_BYTES
            + table.capacity() as u64 * DICT_SLOT_BYTES;
        if actual > requested
            && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
        {
            meter.release_scratch(receipt);
            return Err(error);
        }
        Ok(Self {
            entries,
            table,
            receipt,
            removed_entry,
            next_entry: 0,
        })
    }
}

#[derive(Debug)]
pub struct DictAccessJob {
    target: Handle,
    key: Value,
    value: Option<Value>,
    kind: AccessKind,
    matched: Option<bool>,
    hash: u64,
    phase: AccessPhase,
    removal: Option<Box<DictRemoval>>,
}

impl DictAccessJob {
    pub fn get(target: Handle, key: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(target, key, None, AccessKind::Get, meter)
    }

    pub fn get_optional(target: Handle, key: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(target, key, None, AccessKind::GetOptional, meter)
    }

    pub fn get_default(
        target: Handle,
        key: Value,
        default: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Self::new(target, key, default, AccessKind::GetDefault, meter)
    }

    pub fn contains(target: Handle, key: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(target, key, None, AccessKind::Contains, meter)
    }

    pub fn pop(
        target: Handle,
        key: Value,
        default: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Self::new(target, key, default, AccessKind::Pop, meter)
    }

    pub fn set(
        target: Handle,
        key: Value,
        value: Value,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Self::new(target, key, Some(value), AccessKind::Set, meter)
    }

    fn new(
        target: Handle,
        key: Value,
        value: Option<Value>,
        kind: AccessKind,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        meter.dict(target)?;
        Ok(Self {
            target,
            key,
            value,
            kind,
            matched: None,
            hash: 0,
            phase: AccessPhase::Hash(KeyHashJob::new(key)?),
            removal: None,
        })
    }

    pub fn key(&self) -> Value {
        self.key
    }

    pub fn matched(&self) -> Option<bool> {
        self.matched
    }

    fn table_start(&self, meter: &Meter<'_>) -> Result<usize, Error> {
        let table = &meter.dict(self.target)?.table;
        if table.is_empty() {
            return Err(Error::internal("dict table is not initialized"));
        }
        Ok(self.hash as usize & (table.len() - 1))
    }

    fn complete_found(
        &mut self,
        entry: usize,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.kind == AccessKind::Pop {
            self.matched = Some(true);
            self.value = Some(meter.dict(self.target)?.entries[entry].value);
            match DictRemoval::new(self.target, entry, meter) {
                Ok(removal) => {
                    self.removal = Some(Box::new(removal));
                    self.phase = AccessPhase::RemoveInitializeTable;
                    return Ok(Progress::Continue);
                }
                Err(error) => {
                    self.phase = AccessPhase::Found { entry };
                    return Err(error);
                }
            }
        }
        self.finish_found(entry, meter)
    }

    fn finish_found(
        &mut self,
        entry: usize,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        self.matched = Some(true);
        let result = match self.kind {
            AccessKind::Get | AccessKind::GetOptional | AccessKind::GetDefault => {
                meter.dict(self.target)?.entries[entry].value
            }
            AccessKind::Contains => Value::Bool(true),
            AccessKind::Set => {
                meter.dict_mut(self.target)?.entries[entry].value = self
                    .value
                    .ok_or_else(|| Error::internal("dict value is missing"))?;
                Value::None
            }
            AccessKind::Pop => return Err(Error::internal("dict pop did not prepare removal")),
        };
        self.phase = AccessPhase::Done;
        Ok(Progress::Done(result))
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        match &mut self.phase {
            AccessPhase::Hash(job) => {
                if let Progress::Done(hash) = job.step(meter)? {
                    self.hash = hash;
                    let slot = self.table_start(meter)?;
                    self.phase = AccessPhase::Probe { slot };
                }
                return Ok(Progress::Continue);
            }
            AccessPhase::Done => return Err(Error::internal("dict access has already finished")),
            _ => {}
        }
        let phase = std::mem::replace(&mut self.phase, AccessPhase::Done);
        match phase {
            AccessPhase::Probe { slot } => {
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::Probe { slot };
                    return Err(error);
                }
                let dict = meter.dict(self.target)?;
                let Some(entry_index) = dict.table[slot] else {
                    match self.kind {
                        AccessKind::Get => return Err(Error::key("missing dict key")),
                        AccessKind::GetOptional => {
                            self.matched = Some(false);
                            self.phase = AccessPhase::Done;
                            return Ok(Progress::Done(Value::None));
                        }
                        AccessKind::GetDefault => {
                            self.matched = Some(false);
                            self.phase = AccessPhase::Done;
                            return Ok(Progress::Done(self.value.unwrap_or(Value::None)));
                        }
                        AccessKind::Contains => {
                            self.matched = Some(false);
                            self.phase = AccessPhase::Done;
                            return Ok(Progress::Done(Value::Bool(false)));
                        }
                        AccessKind::Pop => {
                            let Some(default) = self.value else {
                                return Err(Error::key("missing dict key"));
                            };
                            self.matched = Some(false);
                            self.phase = AccessPhase::Done;
                            return Ok(Progress::Done(default));
                        }
                        AccessKind::Set => {}
                    }
                    let length = dict.entries.len();
                    if let Err(error) = meter.check_mapping_entries(length as u64 + 1) {
                        self.phase = AccessPhase::Probe { slot };
                        return Err(error);
                    }
                    if (length + 1) * 4 > dict.table.len() * 3 {
                        let capacity = dict
                            .table
                            .capacity()
                            .checked_mul(2)
                            .ok_or_else(|| Error::internal("dict table capacity overflow"))?;
                        if let Err(error) = meter.begin_dict_resize(self.target, capacity) {
                            self.phase = AccessPhase::Probe { slot };
                            return Err(error);
                        }
                        self.phase = AccessPhase::InitializeMigration;
                    } else {
                        self.phase = AccessPhase::Insert { slot };
                    }
                    return Ok(Progress::Continue);
                };
                let entry = &dict.entries[entry_index];
                if entry.hash != self.hash {
                    self.phase = AccessPhase::Probe {
                        slot: (slot + 1) & (dict.table.len() - 1),
                    };
                    return Ok(Progress::Continue);
                }
                let stored_key = entry.key;
                if stored_key == self.key {
                    self.phase = AccessPhase::Found { entry: entry_index };
                    return Ok(Progress::Continue);
                }
                self.phase = AccessPhase::BeginCompare { slot };
            }
            AccessPhase::Found { entry } => {
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::Found { entry };
                    return Err(error);
                }
                return self.complete_found(entry, meter);
            }
            AccessPhase::BeginCompare { slot } => {
                let entry = meter.dict(self.target)?.table[slot]
                    .ok_or_else(|| Error::internal("dict comparison slot is empty"))?;
                let stored_key = meter.dict(self.target)?.entries[entry].key;
                let compare = match CompareJob::new(stored_key, self.key, CompareOp::Equal, meter) {
                    Ok(job) => job,
                    Err(error) => {
                        self.phase = AccessPhase::BeginCompare { slot };
                        return Err(error);
                    }
                };
                self.phase = AccessPhase::Compare {
                    slot,
                    job: Box::new(compare),
                };
            }
            AccessPhase::Compare { slot, mut job } => match job.step(meter) {
                Ok(Progress::Continue) => self.phase = AccessPhase::Compare { slot, job },
                Ok(Progress::Done(true)) => {
                    let entry = meter.dict(self.target)?.table[slot]
                        .ok_or_else(|| Error::internal("dict comparison slot is empty"))?;
                    return self.complete_found(entry, meter);
                }
                Ok(Progress::Done(false)) => {
                    let length = meter.dict(self.target)?.table.len();
                    self.phase = AccessPhase::Probe {
                        slot: (slot + 1) & (length - 1),
                    };
                }
                Err(error) => {
                    self.phase = AccessPhase::Compare { slot, job };
                    return Err(error.into());
                }
            },
            AccessPhase::InitializeMigration => {
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::InitializeMigration;
                    return Err(error);
                }
                let dict = meter.dict_mut(self.target)?;
                let migration = dict
                    .migration
                    .as_mut()
                    .ok_or_else(|| Error::internal("dict migration is missing"))?;
                migration.table.push(None);
                self.phase = if migration.table.len() == migration.table.capacity() {
                    AccessPhase::MigrateEntry
                } else {
                    AccessPhase::InitializeMigration
                };
            }
            AccessPhase::MigrateEntry => {
                let (next, length) = {
                    let dict = meter.dict(self.target)?;
                    let next = dict
                        .migration
                        .as_ref()
                        .ok_or_else(|| Error::internal("dict migration is missing"))?
                        .next_entry;
                    (next, dict.entries.len())
                };
                if next == length {
                    meter.finish_dict_resize(self.target)?;
                    let slot = self.table_start(meter)?;
                    self.phase = AccessPhase::Probe { slot };
                    return Ok(Progress::Continue);
                }
                let (hash, capacity) = {
                    let dict = meter.dict(self.target)?;
                    (
                        dict.entries[next].hash,
                        dict.migration.as_ref().unwrap().table.len(),
                    )
                };
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::MigrateEntry;
                    return Err(error);
                }
                self.phase = AccessPhase::MigrateProbe {
                    slot: hash as usize & (capacity - 1),
                };
            }
            AccessPhase::MigrateProbe { slot } => {
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::MigrateProbe { slot };
                    return Err(error);
                }
                let dict = meter.dict_mut(self.target)?;
                let migration = dict.migration.as_mut().unwrap();
                if migration.table[slot].is_some() {
                    self.phase = AccessPhase::MigrateProbe {
                        slot: (slot + 1) & (migration.table.len() - 1),
                    };
                } else {
                    migration.table[slot] = Some(migration.next_entry);
                    migration.next_entry += 1;
                    self.phase = AccessPhase::MigrateEntry;
                }
            }
            AccessPhase::RemoveInitializeTable => {
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::RemoveInitializeTable;
                    return Err(error);
                }
                let removal = self
                    .removal
                    .as_mut()
                    .ok_or_else(|| Error::internal("dict removal is missing"))?;
                if removal.table.len() == removal.table.capacity() {
                    self.phase = AccessPhase::RemoveCopyEntry;
                } else {
                    removal.table.push(None);
                    self.phase = AccessPhase::RemoveInitializeTable;
                }
            }
            AccessPhase::RemoveCopyEntry => {
                let removal = self
                    .removal
                    .as_mut()
                    .ok_or_else(|| Error::internal("dict removal is missing"))?;
                let length = meter.dict(self.target)?.entries.len();
                if removal.next_entry == length {
                    self.phase = AccessPhase::RemoveCommit;
                    return Ok(Progress::Continue);
                }
                if removal.next_entry == removal.removed_entry {
                    removal.next_entry += 1;
                    self.phase = AccessPhase::RemoveCopyEntry;
                    return Ok(Progress::Continue);
                }
                let entry = meter.dict(self.target)?.entries[removal.next_entry];
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::RemoveCopyEntry;
                    return Err(error);
                }
                let slot = entry.hash as usize & (removal.table.capacity() - 1);
                removal.entries.push(entry);
                self.phase = AccessPhase::RemoveProbe { slot };
            }
            AccessPhase::RemoveProbe { slot } => {
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::RemoveProbe { slot };
                    return Err(error);
                }
                let removal = self
                    .removal
                    .as_mut()
                    .ok_or_else(|| Error::internal("dict removal is missing"))?;
                if removal.table[slot].is_some() {
                    self.phase = AccessPhase::RemoveProbe {
                        slot: (slot + 1) & (removal.table.len() - 1),
                    };
                } else {
                    removal.table[slot] = Some(removal.entries.len() - 1);
                    removal.next_entry += 1;
                    self.phase = AccessPhase::RemoveCopyEntry;
                }
            }
            AccessPhase::RemoveCommit => {
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::RemoveCommit;
                    return Err(error);
                }
                let removal = self
                    .removal
                    .take()
                    .ok_or_else(|| Error::internal("dict removal is missing"))?;
                meter.commit_dict_replacement(
                    self.target,
                    removal.entries,
                    removal.table,
                    removal.receipt,
                )?;
                self.phase = AccessPhase::Done;
                return Ok(Progress::Done(self.value.take().ok_or_else(|| {
                    Error::internal("removed dict value is missing")
                })?));
            }
            AccessPhase::Insert { slot } => {
                let length = meter.dict(self.target)?.entries.len();
                if let Err(error) = meter.reserve_dict_entries(self.target, length + 1) {
                    self.phase = AccessPhase::Insert { slot };
                    return Err(error);
                }
                if let Err(error) = meter.work(1) {
                    self.phase = AccessPhase::Insert { slot };
                    return Err(error);
                }
                let dict = meter.dict_mut(self.target)?;
                dict.entries.push(DictEntry {
                    hash: self.hash,
                    key: self.key,
                    value: self
                        .value
                        .ok_or_else(|| Error::internal("dict value is missing"))?,
                });
                dict.table[slot] = Some(length);
                self.phase = AccessPhase::Done;
                return Ok(Progress::Done(Value::None));
            }
            AccessPhase::Hash(_) | AccessPhase::Done => unreachable!(),
        }
        Ok(Progress::Continue)
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(removal) = self.removal {
            meter.release_scratch(removal.receipt);
        }
        if meter.dict(self.target)?.migration.is_some() {
            meter.abort_dict_resize(self.target)?;
        }
        Ok(())
    }
}

impl Job for DictAccessJob {
    type Output = Value;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Value>> {
        Ok(DictAccessJob::step(self, meter)?)
    }
}

impl Trace for DictAccessJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.key.trace_handles(visitor);
        self.value.trace_handles(visitor);
        if let AccessPhase::Hash(job) = &self.phase {
            job.trace_handles(visitor);
        }
        if let AccessPhase::Compare { job, .. } = &self.phase {
            job.trace_handles(visitor);
        }
        if let Some(removal) = &self.removal {
            for entry in &removal.entries {
                entry.key.trace_handles(visitor);
                entry.value.trace_handles(visitor);
            }
        }
    }
}

#[derive(Debug)]
pub struct DictBuildJob {
    output: Handle,
    operands_start: u32,
    pairs: usize,
    position: usize,
    active: Option<DictAccessJob>,
    finished: bool,
}

impl DictBuildJob {
    pub fn new(operands_start: u32, pairs: usize, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let table_capacity = pairs
            .saturating_mul(2)
            .max(4)
            .checked_next_power_of_two()
            .ok_or_else(|| Error::internal("dict literal capacity overflow"))?;
        let output = meter.allocate_dict(pairs, table_capacity)?;
        Ok(Self {
            output,
            operands_start,
            pairs,
            position: 0,
            active: None,
            finished: false,
        })
    }

    pub fn step_with(
        &mut self,
        registers: &[Option<Value>],
        operands: &[u32],
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("dict build job has already finished"));
        }
        let table_length = meter.dict(self.output)?.table.len();
        let table_capacity = meter.dict(self.output)?.table.capacity();
        if table_length < table_capacity {
            meter.work(1)?;
            meter.dict_mut(self.output)?.table.push(None);
            return Ok(Progress::Continue);
        }
        if self.position == self.pairs {
            self.finished = true;
            return Ok(Progress::Done(Value::Dict(self.output)));
        }
        if self.active.is_none() {
            let base = self.operands_start as usize + self.position * 2;
            let value = |offset: usize| -> Result<Value, Error> {
                let register = operands
                    .get(base + offset)
                    .copied()
                    .ok_or_else(|| Error::internal("dict operand is out of bounds"))?;
                registers
                    .get(register as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| Error::name("undefined dict element at runtime"))
            };
            self.active = Some(DictAccessJob::set(
                self.output,
                value(0)?,
                value(1)?,
                meter,
            )?);
            return Ok(Progress::Continue);
        }
        if let Progress::Done(_) = self.active.as_mut().unwrap().step(meter)? {
            self.active = None;
            self.position += 1;
        }
        Ok(Progress::Continue)
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.active.take();
        meter.release(self.output)
    }
}

impl Trace for DictBuildJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
        self.active.trace_handles(visitor);
    }
}

const DICT_CONSTRUCTOR_TABLE_CAPACITY: usize = 4;

#[derive(Debug)]
pub struct DictConstructorJob {
    output: Handle,
    source: Option<Value>,
    source_len: usize,
    source_position: usize,
    keywords: MeteredVec<(Value, Value)>,
    keyword_position: usize,
    active: Option<DictAccessJob>,
    finished: bool,
}

impl DictConstructorJob {
    pub fn new(
        source: Option<Value>,
        mut keywords: MeteredVec<(Value, Value)>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let source_len = match source {
            None => 0,
            Some(Value::Dict(handle)) => meter.dict(handle)?.len(),
            Some(Value::List(handle) | Value::Tuple(handle)) => {
                meter.sequence(handle)?.elements.len()
            }
            Some(_) => {
                keywords.release(meter);
                return Err(Error::type_error("cannot convert value to dict"));
            }
        };
        if let Err(error) = meter.work(1) {
            keywords.release(meter);
            return Err(error);
        }
        let output = match meter.allocate_dict(0, DICT_CONSTRUCTOR_TABLE_CAPACITY) {
            Ok(output) => output,
            Err(error) => {
                keywords.release(meter);
                return Err(error);
            }
        };
        Ok(Self {
            output,
            source,
            source_len,
            source_position: 0,
            keywords,
            keyword_position: 0,
            active: None,
            finished: false,
        })
    }

    fn source_entry(&self, position: usize, meter: &Meter<'_>) -> Result<(Value, Value), Error> {
        match self.source {
            Some(Value::Dict(handle)) => {
                let entry = meter
                    .dict(handle)?
                    .entries
                    .get(position)
                    .copied()
                    .ok_or_else(|| Error::internal("dict source entry is out of bounds"))?;
                Ok((entry.key, entry.value))
            }
            Some(Value::List(handle) | Value::Tuple(handle)) => {
                let pair = meter
                    .sequence(handle)?
                    .elements
                    .get(position)
                    .copied()
                    .ok_or_else(|| Error::internal("dict source entry is out of bounds"))?;
                let pair_handle = match pair {
                    Value::List(handle) | Value::Tuple(handle) => handle,
                    _ => {
                        return Err(Error::type_error(
                            "dict entries must be list or tuple pairs",
                        ));
                    }
                };
                let elements = &meter.sequence(pair_handle)?.elements;
                if elements.len() != 2 {
                    return Err(Error::value("dict entry must contain exactly two items"));
                }
                Ok((elements[0], elements[1]))
            }
            _ => Err(Error::internal("dict source is missing")),
        }
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("dict constructor job has already finished"));
        }
        let active_done = match self.active.as_mut() {
            Some(job) => match job.step(meter)? {
                Progress::Continue => return Ok(Progress::Continue),
                Progress::Done(_) => true,
            },
            None => false,
        };
        if active_done {
            self.active = None;
            return Ok(Progress::Continue);
        }
        let table_length = meter.dict(self.output)?.table.len();
        let table_capacity = meter.dict(self.output)?.table.capacity();
        if table_length < table_capacity {
            meter.work(1)?;
            meter.dict_mut(self.output)?.table.push(None);
            return Ok(Progress::Continue);
        }
        if self.source_position < self.source_len {
            meter.work(1)?;
            let (key, value) = self.source_entry(self.source_position, meter)?;
            let job = DictAccessJob::set(self.output, key, value, meter)?;
            self.active = Some(job);
            self.source_position += 1;
            return Ok(Progress::Continue);
        }
        if self.keyword_position < self.keywords.len() {
            let (key, value) = self.keywords[self.keyword_position];
            meter.work(1)?;
            let job = DictAccessJob::set(self.output, key, value, meter)?;
            self.active = Some(job);
            self.keyword_position += 1;
            return Ok(Progress::Continue);
        }
        self.keywords.release(meter);
        self.finished = true;
        Ok(Progress::Done(Value::Dict(self.output)))
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let active = if let Some(job) = self.active.take() {
            job.abort(meter)
        } else {
            Ok(())
        };
        self.keywords.release(meter);
        let released = meter.release(self.output);
        active.and(released)
    }
}

impl Trace for DictConstructorJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
        self.source.trace_handles(visitor);
        for (key, value) in self.keywords.iter() {
            key.trace_handles(visitor);
            value.trace_handles(visitor);
        }
        self.active.trace_handles(visitor);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DictViewKind {
    Keys,
    Values,
    Items,
}

#[derive(Debug)]
pub struct DictViewJob {
    source: Handle,
    output: Option<Handle>,
    kind: DictViewKind,
    length: usize,
    position: usize,
    created: MeteredVec<Handle>,
    finished: bool,
}

impl DictViewJob {
    fn new(source: Handle, kind: DictViewKind, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let length = meter.dict(source)?.len();
        let output = meter.allocate_sequence(SequenceKind::List, length)?;
        let created_capacity = if kind == DictViewKind::Items {
            length
                .checked_add(1)
                .ok_or_else(|| Error::internal("dict view ownership capacity overflow"))?
        } else {
            1
        };
        let created = match MeteredVec::with_capacity(created_capacity, meter) {
            Ok(created) => created,
            Err(error) => {
                meter.release(output)?;
                return Err(error);
            }
        };
        Ok(Self {
            source,
            output: Some(output),
            kind,
            length,
            position: 0,
            created,
            finished: false,
        })
    }

    pub fn keys(source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(source, DictViewKind::Keys, meter)
    }

    pub fn values(source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(source, DictViewKind::Values, meter)
    }

    pub fn items(source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(source, DictViewKind::Items, meter)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("dict view job has already finished"));
        }
        if self.position == self.length {
            self.finished = true;
            return Ok(Progress::Done(Value::List(
                self.output
                    .ok_or_else(|| Error::internal("dict view output is missing"))?,
            )));
        }
        let entry = meter.dict(self.source)?.entries[self.position];
        meter.work(1)?;
        match self.kind {
            DictViewKind::Keys => {
                meter
                    .sequence_mut(self.output.unwrap())?
                    .elements
                    .push(entry.key);
            }
            DictViewKind::Values => {
                meter
                    .sequence_mut(self.output.unwrap())?
                    .elements
                    .push(entry.value);
            }
            DictViewKind::Items => {
                let tuple = meter.allocate_sequence(SequenceKind::Tuple, 2)?;
                if let Err(error) = self.created.push(tuple, meter) {
                    meter.release(tuple)?;
                    return Err(error);
                }
                let elements = &mut meter.sequence_mut(tuple)?.elements;
                elements.push(entry.key);
                elements.push(entry.value);
                meter
                    .sequence_mut(self.output.unwrap())?
                    .elements
                    .push(Value::Tuple(tuple));
            }
        }
        self.position += 1;
        Ok(Progress::Continue)
    }

    pub fn created_len(&self) -> usize {
        usize::from(self.output.is_some()) + self.created.len()
    }

    pub fn take_created(&mut self) -> Option<CreatedObjects> {
        let output = self.output.take()?;
        let (mut handles, receipt) = std::mem::take(&mut self.created).into_parts();
        handles.push(output);
        Some(CreatedObjects { handles, receipt })
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let mut result = if let Some(output) = self.output {
            meter.release(output)
        } else {
            Ok(())
        };
        let (handles, receipt) = self.created.into_parts();
        for handle in handles {
            if let Err(error) = meter.release(handle) {
                result = Err(error);
            }
        }
        if let Some(receipt) = receipt {
            meter.release_scratch(receipt);
        }
        result
    }
}

impl Trace for DictViewJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.output.trace_handles(visitor);
        for handle in self.created.iter() {
            handle.trace_handles(visitor);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::ResourceKind;
    use crate::job::Progress;
    use crate::vm::RegisterVm;

    #[test]
    fn denied_migration_slices_resume_without_losing_the_cursor() {
        let unlimited = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let mut kernel = Kernel::new(unlimited);
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "values = dict()\ni = 0\nwhile i < 10:\n    values[i] = i\n    i = i + 1\n",
                CompileLimits::default(),
            )
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        let mut denials = 0;
        loop {
            let migrating = vm
                .register(&program, "values")
                .and_then(|value| value.as_dict())
                .is_some_and(|handle| meter.dict(handle).unwrap().migration.is_some());
            if migrating {
                let used = meter.account_work(root).unwrap();
                meter.ledger.set_limits_for_test(
                    root,
                    ResourceLimits {
                        max_work: Some(used),
                        ..unlimited
                    },
                );
                let retired = vm.instructions_retired();
                if let Err(error) = vm.step(&program, &mut meter) {
                    assert_eq!(error.resource, Some(ResourceKind::Work));
                    assert_eq!(vm.instructions_retired(), retired);
                    denials += 1;
                }
                meter.ledger.set_limits_for_test(root, unlimited);
            }
            if vm.step(&program, &mut meter).unwrap() == Progress::Done(()) {
                break;
            }
        }
        assert!(denials > 10);
        let values = vm.register(&program, "values").unwrap().as_dict().unwrap();
        assert_eq!(meter.dict(values).unwrap().len(), 10);
        assert!(meter.dict(values).unwrap().migration.is_none());
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
