use crate::accounting::{AllocationReceipt, Meter, PrimitiveContext};
use crate::error::{Error, ResourceKind};
use crate::heap::Handle;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::{SequenceKind, Value};

const NUMERIC_MODULUS: u64 = (1_u64 << 61) - 1;
const TWO_TO_32: u64 = 1_u64 << 32;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const TUPLE_TAG: u64 = 0x5455_504c_455f_4b59;
const TUPLE_STACK_BLOCK: usize = 64;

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

fn combine_tuple_hash(accumulator: u64, child: u64) -> u64 {
    (accumulator ^ child).wrapping_mul(FNV_PRIME)
}

fn finish_tuple_hash(accumulator: u64, length: usize) -> u64 {
    combine_tuple_hash(accumulator ^ TUPLE_TAG, length as u64)
}

pub fn is_hashable<C: PrimitiveContext>(value: Value, context: &C) -> Result<bool, Error> {
    match value {
        Value::None | Value::Bool(_) | Value::BigInt(_) | Value::String(_) => Ok(true),
        Value::Tuple(handle) => {
            let sequence = context.sequence(handle)?;
            if sequence.kind != SequenceKind::Tuple {
                return Err(Error::internal(
                    "tuple handle refers to another sequence kind",
                ));
            }
            Ok(sequence.hashable)
        }
        Value::Float(_)
        | Value::List(_)
        | Value::Dict(_)
        | Value::Function(_)
        | Value::Schema(_)
        | Value::Record(_)
        | Value::Module(_)
        | Value::Vm(_)
        | Value::Vfs(_) => Ok(false),
    }
}

#[derive(Debug, Clone, Copy)]
struct TupleHashFrame {
    handle: Handle,
    index: usize,
    accumulator: u64,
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
    Tuple(TupleHashFrame),
}

impl KeyHashKind {
    fn new(key: Value) -> Result<Self, Error> {
        match key {
            Value::None => Ok(Self::Scalar(0x4e6f_6e65)),
            Value::Bool(false) => Ok(Self::Scalar(0x0066_616c_7365)),
            Value::Bool(true) => Ok(Self::Scalar(0x7472_7565)),
            Value::BigInt(handle) => Ok(Self::BigInt {
                handle,
                index: 0,
                accumulator: 0,
                factor: 1,
            }),
            Value::String(handle) => Ok(Self::String {
                handle,
                position: 0,
                accumulator: FNV_OFFSET ^ 0x5354_5249_4e47,
            }),
            Value::Tuple(handle) => Ok(Self::Tuple(TupleHashFrame {
                handle,
                index: 0,
                accumulator: FNV_OFFSET ^ TUPLE_TAG,
            })),
            Value::Float(_)
            | Value::List(_)
            | Value::Dict(_)
            | Value::Function(_)
            | Value::Schema(_)
            | Value::Record(_)
            | Value::Module(_)
            | Value::Vm(_)
            | Value::Vfs(_) => Err(Error::type_error("dict key is not hashable")),
        }
    }
}

enum HashStep {
    Continue,
    Complete(u64),
    Descend {
        parent: TupleHashFrame,
        child: KeyHashKind,
    },
}

#[derive(Debug)]
pub struct KeyHashJob {
    key: Value,
    kind: KeyHashKind,
    parents: Vec<TupleHashFrame>,
    receipts: Vec<AllocationReceipt>,
    started: bool,
    finished: bool,
}

impl KeyHashJob {
    pub fn new(key: Value, meter: &Meter<'_>) -> Result<Self, Error> {
        if !is_hashable(key, meter)? {
            return Err(Error::type_error("dict key is not hashable"));
        }
        Ok(Self {
            key,
            kind: KeyHashKind::new(key)?,
            parents: Vec::new(),
            receipts: Vec::new(),
            started: false,
            finished: false,
        })
    }

    fn push_parent(&mut self, parent: TupleHashFrame, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.parents.len() == self.parents.capacity() {
            let old_capacity = self.parents.capacity();
            let requested_bytes = (TUPLE_STACK_BLOCK * size_of::<TupleHashFrame>()) as u64;
            let receipt = meter.allocate_scratch(requested_bytes)?;
            if self.parents.try_reserve_exact(TUPLE_STACK_BLOCK).is_err() {
                meter.release_scratch(receipt);
                return Err(Error::resource(
                    ResourceKind::LiveHeapBytes,
                    meter.current_account(),
                    "tuple hash stack allocation failed",
                ));
            }
            let actual_bytes =
                ((self.parents.capacity() - old_capacity) * size_of::<TupleHashFrame>()) as u64;
            if actual_bytes > requested_bytes {
                let extra = match meter.allocate_scratch(actual_bytes - requested_bytes) {
                    Ok(receipt) => receipt,
                    Err(error) => {
                        self.parents.shrink_to(old_capacity);
                        meter.release_scratch(receipt);
                        return Err(error);
                    }
                };
                self.receipts.push(extra);
            }
            self.receipts.push(receipt);
        }
        self.parents.push(parent);
        Ok(())
    }

    fn release_scratch(&mut self, meter: &mut Meter<'_>) {
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
    }

    fn complete_hash(&mut self, hash: u64, meter: &mut Meter<'_>) -> Result<Progress<u64>, Error> {
        if let Some(parent) = self.parents.pop() {
            self.kind = KeyHashKind::Tuple(TupleHashFrame {
                accumulator: combine_tuple_hash(parent.accumulator, hash),
                ..parent
            });
            return Ok(Progress::Continue);
        }
        self.finished = true;
        self.release_scratch(meter);
        Ok(Progress::Done(hash))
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
        let next = match &mut self.kind {
            KeyHashKind::Scalar(hash) => HashStep::Complete(*hash),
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
                    HashStep::Complete(signed_numeric_hash(*accumulator, negative))
                } else {
                    meter.work(1)?;
                    let limb =
                        limb.ok_or_else(|| Error::internal("bigint hash limb is out of bounds"))?;
                    *accumulator = ((*accumulator as u128 + limb as u128 * *factor as u128)
                        % NUMERIC_MODULUS as u128) as u64;
                    *factor =
                        ((*factor as u128 * TWO_TO_32 as u128) % NUMERIC_MODULUS as u128) as u64;
                    *index += 1;
                    if *index == length {
                        HashStep::Complete(signed_numeric_hash(*accumulator, negative))
                    } else {
                        HashStep::Continue
                    }
                }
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
                    HashStep::Complete(*accumulator)
                } else {
                    meter.work(1)?;
                    let byte =
                        byte.ok_or_else(|| Error::internal("string hash byte is out of bounds"))?;
                    *accumulator ^= u64::from(byte);
                    *accumulator = accumulator.wrapping_mul(FNV_PRIME);
                    *position += 1;
                    if *position == length {
                        HashStep::Complete(*accumulator)
                    } else {
                        HashStep::Continue
                    }
                }
            }
            KeyHashKind::Tuple(frame) => {
                let frame = *frame;
                let (length, child) = {
                    let sequence = meter.sequence(frame.handle)?;
                    (
                        sequence.elements.len(),
                        sequence.elements.get(frame.index).copied(),
                    )
                };
                if frame.index == length {
                    meter.work(1)?;
                    HashStep::Complete(finish_tuple_hash(frame.accumulator, length))
                } else {
                    let child = child
                        .ok_or_else(|| Error::internal("tuple hash element is out of bounds"))?;
                    if !is_hashable(child, meter)? {
                        return Err(Error::internal(
                            "hashable tuple contains an unhashable element",
                        ));
                    }
                    let child = KeyHashKind::new(child)?;
                    meter.work(1)?;
                    HashStep::Descend {
                        parent: TupleHashFrame {
                            index: frame.index + 1,
                            ..frame
                        },
                        child,
                    }
                }
            }
        };
        match next {
            HashStep::Continue => Ok(Progress::Continue),
            HashStep::Complete(hash) => self.complete_hash(hash, meter),
            HashStep::Descend { parent, child } => {
                self.push_parent(parent, meter)?;
                self.kind = child;
                Ok(Progress::Continue)
            }
        }
    }

    pub fn abort(&mut self, meter: &mut Meter<'_>) {
        self.release_scratch(meter);
    }
}

impl Trace for KeyHashJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.key.trace_handles(visitor);
        match &self.kind {
            KeyHashKind::Scalar(_) => {}
            KeyHashKind::BigInt { handle, .. } | KeyHashKind::String { handle, .. } => {
                visitor(*handle);
            }
            KeyHashKind::Tuple(frame) => visitor(frame.handle),
        }
        for parent in &self.parents {
            visitor(parent.handle);
        }
    }
}
