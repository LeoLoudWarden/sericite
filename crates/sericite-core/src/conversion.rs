use crate::accounting::Meter;
use crate::arithmetic::BigIntShiftJob;
use crate::error::Error;
use crate::float::{FloatFromIntegerJob, FloatToIntegerJob, is_zero};
use crate::float_parse::FloatParseJob;
use crate::heap::Handle;
use crate::job::{Job, Progress};
use crate::metered::CreatedObjects;
use crate::sequence::SequenceJob;
use crate::text::is_whitespace;
use crate::value::{SequenceKind, Value};

#[derive(Debug, Clone, Copy)]
enum IntegerTextPhase {
    Leading,
    Digits,
    Trailing,
    Multiply { limb: usize, carry: u64 },
    Done,
}

#[derive(Debug)]
pub struct IntegerFromStringJob {
    source: Handle,
    position: usize,
    output: Handle,
    negative: bool,
    saw_sign: bool,
    saw_digit: bool,
    phase: IntegerTextPhase,
    finished: bool,
}

impl IntegerFromStringJob {
    pub fn new(source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let capacity = meter.string(source)?.bytes.len().div_ceil(9).max(1);
        let output = meter.allocate_bigint(capacity)?;
        Ok(Self {
            source,
            position: 0,
            output,
            negative: false,
            saw_sign: false,
            saw_digit: false,
            phase: IntegerTextPhase::Leading,
            finished: false,
        })
    }

    fn byte(&self, meter: &Meter<'_>) -> Result<Option<u8>, Error> {
        Ok(meter.string(self.source)?.bytes.get(self.position).copied())
    }

    fn whitespace(&self, meter: &Meter<'_>) -> Result<Option<usize>, Error> {
        Ok(
            match meter.string(self.source)?.next_codepoint(self.position) {
                Some((codepoint, width)) if is_whitespace(codepoint) => Some(width),
                _ => None,
            },
        )
    }

    fn invalid(&self) -> Error {
        Error::conversion("cannot convert decimal text to int")
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        meter.release(self.output)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal(
                "integer text conversion has already finished",
            ));
        }
        match self.phase {
            IntegerTextPhase::Leading => {
                if let Some(width) = self.whitespace(meter)? {
                    meter.work(1)?;
                    self.position += width;
                    Ok(Progress::Continue)
                } else {
                    match self.byte(meter)? {
                        Some(sign @ (b'+' | b'-')) if !self.saw_sign => {
                            meter.work(1)?;
                            self.saw_sign = true;
                            self.negative = sign == b'-';
                            self.position += 1;
                            self.phase = IntegerTextPhase::Digits;
                            Ok(Progress::Continue)
                        }
                        Some(b'0'..=b'9') => {
                            self.phase = IntegerTextPhase::Digits;
                            Ok(Progress::Continue)
                        }
                        _ => Err(self.invalid()),
                    }
                }
            }
            IntegerTextPhase::Digits => match self.byte(meter)? {
                Some(digit @ b'0'..=b'9') => {
                    meter.work(1)?;
                    self.position += 1;
                    self.saw_digit = true;
                    if meter.bigint(self.output)?.is_zero() {
                        let bits = {
                            let output = meter.bigint_mut(self.output)?;
                            output.limbs.push(u32::from(digit - b'0'));
                            output.negative = self.negative;
                            output.normalize();
                            output.bit_length()
                        };
                        meter.check_integer_bits(bits)?;
                    } else {
                        self.phase = IntegerTextPhase::Multiply {
                            limb: 0,
                            carry: u64::from(digit - b'0'),
                        };
                    }
                    Ok(Progress::Continue)
                }
                Some(_) if self.saw_digit && self.whitespace(meter)?.is_some() => {
                    self.phase = IntegerTextPhase::Trailing;
                    Ok(Progress::Continue)
                }
                None if self.saw_digit => {
                    self.phase = IntegerTextPhase::Done;
                    Ok(Progress::Continue)
                }
                _ => Err(self.invalid()),
            },
            IntegerTextPhase::Trailing => {
                if let Some(width) = self.whitespace(meter)? {
                    meter.work(1)?;
                    self.position += width;
                    Ok(Progress::Continue)
                } else {
                    match self.byte(meter)? {
                        None => {
                            self.phase = IntegerTextPhase::Done;
                            Ok(Progress::Continue)
                        }
                        _ => Err(self.invalid()),
                    }
                }
            }
            IntegerTextPhase::Multiply { limb, carry } => {
                meter.work(1)?;
                let bits = {
                    let output = meter.bigint_mut(self.output)?;
                    let product = u64::from(output.limbs[limb]) * 10 + carry;
                    output.limbs[limb] = product as u32;
                    let carry = product >> 32;
                    if limb + 1 == output.limbs.len() {
                        if carry != 0 {
                            output.limbs.push(carry as u32);
                        }
                        output.normalize();
                        self.phase = IntegerTextPhase::Digits;
                    } else {
                        self.phase = IntegerTextPhase::Multiply {
                            limb: limb + 1,
                            carry,
                        };
                    }
                    output.bit_length()
                };
                meter.check_integer_bits(bits)?;
                Ok(Progress::Continue)
            }
            IntegerTextPhase::Done => {
                self.finished = true;
                Ok(Progress::Done(self.output))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionKind {
    Int,
    Float,
    Bool,
    List,
    Tuple,
}

#[derive(Debug)]
enum ConversionPhase {
    IntegerText(IntegerFromStringJob),
    FloatText(Box<FloatParseJob<'static>>),
    FloatFromInteger(FloatFromIntegerJob),
    FloatToInteger(FloatToIntegerJob),
    CopyInteger(BigIntShiftJob),
    Sequence(Box<SequenceJob>),
    Ready(Value),
}

#[derive(Debug)]
pub struct ConversionJob {
    phase: ConversionPhase,
    finished: bool,
}

impl ConversionJob {
    pub fn new(
        kind: ConversionKind,
        value: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let phase = match kind {
            ConversionKind::List | ConversionKind::Tuple => {
                ConversionPhase::Sequence(Box::new(SequenceJob::convert(
                    if kind == ConversionKind::List {
                        SequenceKind::List
                    } else {
                        SequenceKind::Tuple
                    },
                    value,
                    meter,
                )?))
            }
            ConversionKind::Bool => ConversionPhase::Ready(Value::Bool(match value {
                None => false,
                Some(Value::None) => false,
                Some(Value::Bool(value)) => value,
                Some(Value::BigInt(handle)) => !meter.bigint(handle)?.is_zero(),
                Some(Value::Float(bits)) => !is_zero(bits),
                Some(Value::String(handle)) => !meter.string(handle)?.is_empty(),
                Some(Value::List(handle) | Value::Tuple(handle)) => {
                    !meter.sequence(handle)?.elements.is_empty()
                }
                Some(Value::Dict(handle)) => !meter.dict(handle)?.is_empty(),
                Some(
                    Value::Function(_)
                    | Value::Schema(_)
                    | Value::Record(_)
                    | Value::Module(_)
                    | Value::Vm(_)
                    | Value::Vfs(_),
                ) => true,
            })),
            ConversionKind::Int => match value {
                None => ConversionPhase::Ready(Value::BigInt(meter.allocate_bigint(0)?)),
                Some(Value::Bool(value)) => {
                    let output = meter.allocate_bigint(1)?;
                    if value {
                        meter.bigint_mut(output)?.limbs.push(1);
                    }
                    ConversionPhase::Ready(Value::BigInt(output))
                }
                Some(Value::BigInt(handle)) => {
                    ConversionPhase::CopyInteger(BigIntShiftJob::new(handle, 0, true, meter)?)
                }
                Some(Value::Float(bits)) => {
                    ConversionPhase::FloatToInteger(FloatToIntegerJob::new(bits, meter)?)
                }
                Some(Value::String(handle)) => {
                    ConversionPhase::IntegerText(IntegerFromStringJob::new(handle, meter)?)
                }
                Some(_) => return Err(Error::type_error("cannot convert value to int")),
            },
            ConversionKind::Float => match value {
                None => ConversionPhase::Ready(Value::Float(0.0_f64.to_bits())),
                Some(Value::Bool(value)) => ConversionPhase::Ready(Value::Float(
                    (if value { 1.0_f64 } else { 0.0 }).to_bits(),
                )),
                Some(Value::BigInt(handle)) => {
                    ConversionPhase::FloatFromInteger(FloatFromIntegerJob::new(handle, meter)?)
                }
                Some(Value::Float(bits)) => ConversionPhase::Ready(Value::Float(bits)),
                Some(Value::String(handle)) => {
                    ConversionPhase::FloatText(Box::new(FloatParseJob::new_string(handle, meter)?))
                }
                Some(_) => return Err(Error::type_error("cannot convert value to float")),
            },
        };
        Ok(Self {
            phase,
            finished: false,
        })
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            ConversionPhase::IntegerText(job) => job.abort(meter),
            ConversionPhase::FloatText(job) => job.abort(meter),
            ConversionPhase::FloatFromInteger(_) => Ok(()),
            ConversionPhase::FloatToInteger(job) => job.abort(meter),
            ConversionPhase::CopyInteger(job) => job.abort(meter),
            ConversionPhase::Sequence(job) => job.abort(meter),
            ConversionPhase::Ready(value) => meter.release_value(value),
        }
    }

    pub(crate) fn created_len(&self) -> usize {
        match &self.phase {
            ConversionPhase::Sequence(job) => job.created_len(),
            _ => 0,
        }
    }

    pub fn take_created(&mut self) -> Option<CreatedObjects> {
        match &mut self.phase {
            ConversionPhase::Sequence(job) => job.take_created(),
            _ => None,
        }
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("conversion job has already finished"));
        }
        match &mut self.phase {
            ConversionPhase::IntegerText(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(handle) => {
                    self.finished = true;
                    Ok(Progress::Done(Value::BigInt(handle)))
                }
            },
            ConversionPhase::FloatText(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(bits) => {
                    self.finished = true;
                    Ok(Progress::Done(Value::Float(bits)))
                }
            },
            ConversionPhase::FloatFromInteger(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(bits) => {
                    if crate::float::is_infinite(bits) {
                        return Err(Error::conversion(
                            "integer is too large to convert to float",
                        ));
                    }
                    self.finished = true;
                    Ok(Progress::Done(Value::Float(bits)))
                }
            },
            ConversionPhase::FloatToInteger(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(handle) => {
                    self.finished = true;
                    Ok(Progress::Done(Value::BigInt(handle)))
                }
            },
            ConversionPhase::CopyInteger(job) => match job.step_with(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(handle) => {
                    self.finished = true;
                    Ok(Progress::Done(Value::BigInt(handle)))
                }
            },
            ConversionPhase::Sequence(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(value))
                }
            },
            ConversionPhase::Ready(value) => {
                self.finished = true;
                Ok(Progress::Done(*value))
            }
        }
    }
}

impl crate::trace::Trace for IntegerFromStringJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

impl crate::trace::Trace for ConversionJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match &self.phase {
            ConversionPhase::IntegerText(job) => job.trace_handles(visitor),
            ConversionPhase::FloatText(job) => job.trace_handles(visitor),
            ConversionPhase::FloatFromInteger(job) => job.trace_handles(visitor),
            ConversionPhase::FloatToInteger(job) => job.trace_handles(visitor),
            ConversionPhase::CopyInteger(job) => job.trace_handles(visitor),
            ConversionPhase::Sequence(job) => job.trace_handles(visitor),
            ConversionPhase::Ready(value) => value.trace_handles(visitor),
        }
    }
}
