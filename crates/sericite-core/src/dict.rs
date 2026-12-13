use crate::accounting::Meter;
use crate::compare::CompareJob;
use crate::error::Error;
use crate::heap::{DictEntry, Handle};
use crate::isa::CompareOp;
use crate::job::{Job, Progress};
use crate::trace::Trace;
use crate::value::Value;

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
                return Err(Error::type_error("NaN dict keys are not implemented yet"));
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
    Contains,
    Set,
}

#[derive(Debug)]
enum AccessPhase {
    Hash(KeyHashJob),
    Probe { slot: usize },
    Found { entry: usize },
    BeginCompare { slot: usize },
    Compare { slot: usize, job: CompareJob },
    InitializeMigration,
    MigrateEntry,
    MigrateProbe { slot: usize },
    Insert { slot: usize },
    Done,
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
}

impl DictAccessJob {
    pub fn get(target: Handle, key: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(target, key, None, AccessKind::Get, meter)
    }

    pub fn get_optional(target: Handle, key: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(target, key, None, AccessKind::GetOptional, meter)
    }

    pub fn contains(target: Handle, key: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::new(target, key, None, AccessKind::Contains, meter)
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

    fn finish_found(
        &mut self,
        entry: usize,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        self.matched = Some(true);
        let result = match self.kind {
            AccessKind::Get | AccessKind::GetOptional => {
                meter.dict(self.target)?.entries[entry].value
            }
            AccessKind::Contains => Value::Bool(true),
            AccessKind::Set => {
                meter.dict_mut(self.target)?.entries[entry].value = self
                    .value
                    .ok_or_else(|| Error::internal("dict value is missing"))?;
                Value::None
            }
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
                        AccessKind::Contains => {
                            self.matched = Some(false);
                            self.phase = AccessPhase::Done;
                            return Ok(Progress::Done(Value::Bool(false)));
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
                return self.finish_found(entry, meter);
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
                self.phase = AccessPhase::Compare { slot, job: compare };
            }
            AccessPhase::Compare { slot, mut job } => match job.step(meter) {
                Ok(Progress::Continue) => self.phase = AccessPhase::Compare { slot, job },
                Ok(Progress::Done(true)) => {
                    let entry = meter.dict(self.target)?.table[slot]
                        .ok_or_else(|| Error::internal("dict comparison slot is empty"))?;
                    return self.finish_found(entry, meter);
                }
                Ok(Progress::Done(false)) => {
                    let length = meter.dict(self.target)?.table.len();
                    self.phase = AccessPhase::Probe {
                        slot: (slot + 1) & (length - 1),
                    };
                }
                Err(error) => {
                    self.phase = AccessPhase::Compare { slot, job };
                    return Err(error);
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
        if meter.dict(self.target)?.migration.is_some() {
            meter.abort_dict_resize(self.target)?;
        }
        Ok(())
    }
}

impl Job for DictAccessJob {
    type Output = Value;

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        DictAccessJob::step(self, meter)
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
