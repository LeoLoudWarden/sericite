use crate::accounting::{Meter, PrimitiveContext};
use crate::arithmetic::BigIntShiftJob;
use crate::error::Error;
use crate::heap::Handle;
use crate::job::{Job, Progress};
use crate::value::Value;

pub const CANONICAL_NAN: u64 = 0x7ff8_0000_0000_0000;
const SIGN: u64 = 0x8000_0000_0000_0000;
const EXPONENT: u64 = 0x7ff0_0000_0000_0000;
const FRACTION: u64 = 0x000f_ffff_ffff_ffff;
const IMPLICIT: u64 = 0x0010_0000_0000_0000;
const LN_2: f64 = std::f64::consts::LN_2;
const POWER_TERMS: u32 = 24;

pub fn canonicalize(value: f64) -> u64 {
    if value.is_nan() {
        CANONICAL_NAN
    } else {
        value.to_bits()
    }
}

pub fn from_bits(bits: u64) -> f64 {
    f64::from_bits(bits)
}

pub fn decompose(bits: u64) -> (u64, u64, u64) {
    (
        (bits & SIGN) >> 63,
        (bits & EXPONENT) >> 52,
        bits & FRACTION,
    )
}

pub fn is_zero(bits: u64) -> bool {
    bits & !SIGN == 0
}

pub fn is_nan(bits: u64) -> bool {
    bits & EXPONENT == EXPONENT && bits & FRACTION != 0
}

pub fn is_infinite(bits: u64) -> bool {
    bits & !SIGN == EXPONENT
}

pub fn is_negative(bits: u64) -> bool {
    bits & SIGN != 0
}

pub fn make(sign: bool, exponent: u64, fraction: u64) -> u64 {
    (if sign { SIGN } else { 0 }) | (exponent << 52) | (fraction & FRACTION)
}

fn bigint_bit(value: &crate::heap::BigInt, bit: u32) -> bool {
    value
        .limbs
        .get((bit / 32) as usize)
        .is_some_and(|limb| limb & (1 << (bit % 32)) != 0)
}

fn shifted_u64(value: &crate::heap::BigInt, shift: u32) -> u64 {
    let word = (shift / 32) as usize;
    let bits = shift % 32;
    let low = value.limbs.get(word).copied().unwrap_or(0) as u64;
    let high = value.limbs.get(word + 1).copied().unwrap_or(0) as u64;
    let combined = low | (high << 32);
    if bits == 0 {
        combined
    } else {
        let extra = value.limbs.get(word + 2).copied().unwrap_or(0) as u64;
        (combined >> bits) | (extra << (64 - bits))
    }
}

#[derive(Debug, Clone, Copy)]
enum FromIntegerPhase {
    Sticky { index: usize },
    Ready,
}

#[derive(Debug)]
pub struct FloatFromIntegerJob {
    input: Handle,
    negative: bool,
    bits: u32,
    shift: u32,
    significand: u64,
    guard: bool,
    sticky: bool,
    phase: FromIntegerPhase,
    finished: bool,
}

impl FloatFromIntegerJob {
    pub fn new<C: PrimitiveContext>(input: Handle, context: &mut C) -> Result<Self, Error> {
        context.work(1)?;
        let value = context.bigint(input)?;
        let bits = value.bit_length();
        let shift = bits.saturating_sub(53);
        Ok(Self {
            input,
            negative: value.negative,
            bits,
            shift,
            significand: if bits == 0 {
                0
            } else {
                shifted_u64(value, shift)
            },
            guard: bits > 53 && bigint_bit(value, shift - 1),
            sticky: false,
            phase: FromIntegerPhase::Sticky { index: 0 },
            finished: false,
        })
    }

    fn finish(&mut self) -> u64 {
        if self.bits == 0 {
            return 0;
        }
        if self.bits <= 53 {
            return canonicalize(if self.negative {
                -(self.significand as f64)
            } else {
                self.significand as f64
            });
        }
        if self.guard && (self.sticky || self.significand & 1 != 0) {
            self.significand += 1;
        }
        let mut shift = self.shift;
        if self.significand == 1 << 53 {
            self.significand >>= 1;
            shift += 1;
        }
        let exponent = shift as i32 + 52;
        if exponent > 1023 {
            return make(self.negative, 0x7ff, 0);
        }
        make(
            self.negative,
            (exponent + 1023) as u64,
            self.significand & FRACTION,
        )
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<u64>, Error> {
        if self.finished {
            return Err(Error::internal(
                "float from integer job has already finished",
            ));
        }
        match self.phase {
            FromIntegerPhase::Sticky { index } => {
                if self.bits <= 53 {
                    self.phase = FromIntegerPhase::Ready;
                    return Ok(Progress::Continue);
                }
                let guard = self.shift - 1;
                let words = (guard as usize).div_ceil(32);
                if index == words {
                    self.phase = FromIntegerPhase::Ready;
                    return Ok(Progress::Continue);
                }
                context.work(1)?;
                let mut limb = context
                    .bigint(self.input)?
                    .limbs
                    .get(index)
                    .copied()
                    .unwrap_or(0);
                if index + 1 == words && !guard.is_multiple_of(32) {
                    limb &= (1 << (guard % 32)) - 1;
                }
                self.sticky |= limb != 0;
                self.phase = FromIntegerPhase::Sticky { index: index + 1 };
                Ok(Progress::Continue)
            }
            FromIntegerPhase::Ready => {
                self.finished = true;
                Ok(Progress::Done(self.finish()))
            }
        }
    }
}

impl Job for FloatFromIntegerJob {
    type Output = u64;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug)]
enum ToIntegerPhase {
    Start {
        mantissa: Handle,
        shift: u32,
        left: bool,
    },
    Shift {
        job: BigIntShiftJob,
        mantissa: Handle,
    },
}

#[derive(Debug)]
pub struct FloatToIntegerJob {
    phase: Option<ToIntegerPhase>,
    finished: bool,
}

impl FloatToIntegerJob {
    pub fn new<C: PrimitiveContext>(bits: u64, context: &mut C) -> Result<Self, Error> {
        context.work(1)?;
        if is_nan(bits) || is_infinite(bits) {
            return Err(Error::conversion("cannot convert nan or infinity to int"));
        }
        let exponent = ((bits & EXPONENT) >> 52) as i32;
        let mantissa_bits = if exponent == 0 {
            bits & FRACTION
        } else {
            (bits & FRACTION) | IMPLICIT
        };
        let mantissa = context.allocate_bigint(2)?;
        {
            let value = context.bigint_mut(mantissa)?;
            if mantissa_bits != 0 {
                value.limbs.push(mantissa_bits as u32);
                if mantissa_bits > u64::from(u32::MAX) {
                    value.limbs.push((mantissa_bits >> 32) as u32);
                }
            }
            value.negative = is_negative(bits) && !value.is_zero();
        }
        let shift = if exponent == 0 {
            -1074
        } else {
            exponent - 1023 - 52
        };
        let phase = if shift >= 0 {
            ToIntegerPhase::Start {
                mantissa,
                shift: shift as u32,
                left: true,
            }
        } else {
            ToIntegerPhase::Start {
                mantissa,
                shift: shift.unsigned_abs(),
                left: false,
            }
        };
        Ok(Self {
            phase: Some(phase),
            finished: false,
        })
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        match self.phase {
            Some(ToIntegerPhase::Start { mantissa, .. }) => context.release(mantissa),
            Some(ToIntegerPhase::Shift { job, mantissa }) => {
                let result = job.abort(context);
                context.release(mantissa)?;
                result
            }
            None => Ok(()),
        }
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("float to integer job has already finished"));
        }
        match self.phase.take() {
            Some(ToIntegerPhase::Start {
                mantissa,
                shift,
                left,
            }) => {
                let job = match BigIntShiftJob::new(mantissa, shift, left, context) {
                    Ok(job) => job,
                    Err(error) => {
                        context.release(mantissa)?;
                        return Err(error);
                    }
                };
                self.phase = Some(ToIntegerPhase::Shift { job, mantissa });
                Ok(Progress::Continue)
            }
            Some(ToIntegerPhase::Shift { mut job, mantissa }) => match job.step_with(context)? {
                Progress::Continue => {
                    self.phase = Some(ToIntegerPhase::Shift { job, mantissa });
                    Ok(Progress::Continue)
                }
                Progress::Done(handle) => {
                    context.release(mantissa)?;
                    self.finished = true;
                    Ok(Progress::Done(handle))
                }
            },
            None => Err(Error::internal("float to integer result is missing")),
        }
    }
}

impl Job for FloatToIntegerJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericOperation {
    Add,
    Subtract,
    Multiply,
    Divide,
    FloorDivide,
    Modulo,
    Power,
}

#[derive(Debug)]
enum NumericPhase {
    ConvertLeft(FloatFromIntegerJob),
    ConvertRight(FloatFromIntegerJob),
    Ready,
    Modulo {
        remainder: f64,
        divisor: f64,
    },
    IntegerPower {
        base: f64,
        result: f64,
        exponent: f64,
        negative_exponent: bool,
    },
    PowerLog {
        exponent: f64,
        binary_exponent: i32,
        z_squared: f64,
        power: f64,
        sum: f64,
        term: u32,
    },
    PowerExp {
        binary_exponent: i32,
        fractional_exponent: f64,
        power: f64,
        factorial: f64,
        sum: f64,
        term: u32,
    },
}

#[derive(Debug)]
pub struct NumericJob {
    right: Value,
    operation: NumericOperation,
    left_float: f64,
    right_float: f64,
    phase: NumericPhase,
    finished: bool,
}

impl NumericJob {
    pub fn new<C: PrimitiveContext>(
        left: Value,
        right: Value,
        operation: NumericOperation,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        if !matches!(left, Value::BigInt(_) | Value::Float(_))
            || !matches!(right, Value::BigInt(_) | Value::Float(_))
        {
            return Err(Error::type_error("numeric operation requires two numbers"));
        }
        let left_float = left.as_float().map(from_bits).unwrap_or(0.0);
        let right_float = right.as_float().map(from_bits).unwrap_or(0.0);
        if operation == NumericOperation::Power
            && let (Value::BigInt(base_handle), Value::BigInt(exponent_handle)) = (left, right)
        {
            let base = context.bigint(base_handle)?;
            let exponent = context.bigint(exponent_handle)?;
            if exponent.negative {
                if base.is_zero() {
                    return Err(Error::zero_division(
                        "zero cannot be raised to a negative power",
                    ));
                }
                let unit = base.limbs.len() == 1 && base.limbs[0] == 1;
                if unit
                    || exponent.bit_length() > 11
                    || exponent.limbs.first().copied().unwrap_or(0) > 1074
                {
                    let negative =
                        base.negative && exponent.limbs.first().is_some_and(|limb| limb & 1 != 0);
                    let result = if unit {
                        if negative { -1.0 } else { 1.0 }
                    } else if negative {
                        -0.0
                    } else {
                        0.0
                    };
                    return Ok(Self {
                        right,
                        operation,
                        left_float: 1.0,
                        right_float: -1.0,
                        phase: NumericPhase::IntegerPower {
                            base: 1.0,
                            result,
                            exponent: 0.0,
                            negative_exponent: false,
                        },
                        finished: false,
                    });
                }
            }
        }
        let phase = match left {
            Value::BigInt(handle) => {
                NumericPhase::ConvertLeft(FloatFromIntegerJob::new(handle, context)?)
            }
            Value::Float(_) => {
                if let Value::BigInt(handle) = right {
                    NumericPhase::ConvertRight(FloatFromIntegerJob::new(handle, context)?)
                } else {
                    NumericPhase::Ready
                }
            }
            _ => return Err(Error::internal("numeric operand is invalid")),
        };
        Ok(Self {
            right,
            operation,
            left_float,
            right_float,
            phase,
            finished: false,
        })
    }

    fn start_power(&mut self) -> Result<(), Error> {
        let base = self.left_float;
        let exponent = self.right_float;
        if exponent == 0.0 || base == 1.0 || (base == -1.0 && exponent.is_infinite()) {
            self.phase = NumericPhase::IntegerPower {
                base: 1.0,
                result: 1.0,
                exponent: 0.0,
                negative_exponent: false,
            };
            return Ok(());
        }
        if base.is_nan() || exponent.is_nan() {
            self.phase = NumericPhase::IntegerPower {
                base: 1.0,
                result: f64::NAN,
                exponent: 0.0,
                negative_exponent: false,
            };
            return Ok(());
        }
        if base == 0.0 && exponent.is_sign_negative() {
            return Err(Error::zero_division(
                "zero cannot be raised to a negative power",
            ));
        }
        if exponent.is_finite() && exponent.trunc() == exponent {
            self.phase = NumericPhase::IntegerPower {
                base,
                result: 1.0,
                exponent: exponent.abs(),
                negative_exponent: exponent.is_sign_negative(),
            };
            return Ok(());
        }
        if exponent.is_infinite() {
            let absolute = base.abs();
            let result = if (absolute > 1.0) == (exponent > 0.0) {
                f64::INFINITY
            } else {
                0.0
            };
            self.phase = NumericPhase::IntegerPower {
                base: 1.0,
                result,
                exponent: 0.0,
                negative_exponent: false,
            };
            return Ok(());
        }
        if base < 0.0 {
            return Err(Error::type_error(
                "power operation would produce a complex value",
            ));
        }
        if exponent == 0.5 || exponent == -0.5 {
            let root = base.sqrt();
            self.phase = NumericPhase::IntegerPower {
                base: 1.0,
                result: if exponent == 0.5 { root } else { 1.0 / root },
                exponent: 0.0,
                negative_exponent: false,
            };
            return Ok(());
        }
        if base.is_infinite() {
            self.phase = NumericPhase::IntegerPower {
                base: 1.0,
                result: if exponent > 0.0 { f64::INFINITY } else { 0.0 },
                exponent: 0.0,
                negative_exponent: false,
            };
            return Ok(());
        }
        if base == 0.0 {
            self.phase = NumericPhase::IntegerPower {
                base: 1.0,
                result: 0.0,
                exponent: 0.0,
                negative_exponent: false,
            };
            return Ok(());
        }
        let (mantissa, binary_exponent) = decompose_log(base);
        let z = (mantissa - 1.0) / (mantissa + 1.0);
        self.phase = NumericPhase::PowerLog {
            exponent,
            binary_exponent,
            z_squared: z * z,
            power: z,
            sum: 0.0,
            term: 1,
        };
        Ok(())
    }

    fn start_modulo(&mut self) -> Result<(), Error> {
        let left = self.left_float;
        let right = self.right_float;
        if right == 0.0 {
            return Err(Error::zero_division("modulo by zero"));
        }
        if left.is_nan() || right.is_nan() || left.is_infinite() {
            self.phase = NumericPhase::Modulo {
                remainder: f64::NAN,
                divisor: 1.0,
            };
        } else if right.is_infinite() {
            let result = if left == 0.0 || left.is_sign_negative() == right.is_sign_negative() {
                left
            } else {
                right
            };
            self.phase = NumericPhase::Modulo {
                remainder: result,
                divisor: f64::INFINITY,
            };
        } else {
            self.phase = NumericPhase::Modulo {
                remainder: left.abs(),
                divisor: right.abs(),
            };
        }
        Ok(())
    }

    fn compute(&mut self) -> Result<u64, Error> {
        let left = self.left_float;
        let right = self.right_float;
        if matches!(
            self.operation,
            NumericOperation::Divide | NumericOperation::FloorDivide | NumericOperation::Modulo
        ) && right == 0.0
        {
            return Err(Error::zero_division(
                if self.operation == NumericOperation::Modulo {
                    "modulo by zero"
                } else {
                    "division by zero"
                },
            ));
        }
        let result = match self.operation {
            NumericOperation::Add => left + right,
            NumericOperation::Subtract => left - right,
            NumericOperation::Multiply => left * right,
            NumericOperation::Divide => left / right,
            NumericOperation::FloorDivide => (left / right).floor(),
            NumericOperation::Modulo => {
                return Err(Error::internal("modulo computation phase is inconsistent"));
            }
            NumericOperation::Power => {
                self.start_power()?;
                return Ok(0);
            }
        };
        Ok(canonicalize(result))
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<u64>, Error> {
        if self.finished {
            return Err(Error::internal("numeric job has already finished"));
        }
        match &mut self.phase {
            NumericPhase::ConvertLeft(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(bits) => {
                    if is_infinite(bits) {
                        return Err(Error::conversion(
                            "integer is too large to convert to float",
                        ));
                    }
                    self.left_float = from_bits(bits);
                    self.phase = if let Value::BigInt(handle) = self.right {
                        NumericPhase::ConvertRight(FloatFromIntegerJob::new(handle, context)?)
                    } else {
                        NumericPhase::Ready
                    };
                    Ok(Progress::Continue)
                }
            },
            NumericPhase::ConvertRight(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(bits) => {
                    if is_infinite(bits) {
                        return Err(Error::conversion(
                            "integer is too large to convert to float",
                        ));
                    }
                    self.right_float = from_bits(bits);
                    self.phase = NumericPhase::Ready;
                    Ok(Progress::Continue)
                }
            },
            NumericPhase::Ready => {
                if self.operation == NumericOperation::Power {
                    self.start_power()?;
                    return Ok(Progress::Continue);
                }
                if self.operation == NumericOperation::Modulo {
                    self.start_modulo()?;
                    return Ok(Progress::Continue);
                }
                let result = self.compute()?;
                self.finished = true;
                Ok(Progress::Done(result))
            }
            NumericPhase::Modulo { remainder, divisor } => {
                if remainder.is_nan() || divisor.is_infinite() {
                    self.finished = true;
                    return Ok(Progress::Done(canonicalize(*remainder)));
                }
                if *remainder < *divisor {
                    let mut result = if self.left_float.is_sign_negative() {
                        -*remainder
                    } else {
                        *remainder
                    };
                    if result != 0.0
                        && result.is_sign_negative() != self.right_float.is_sign_negative()
                    {
                        result += self.right_float;
                    } else if result == 0.0 {
                        result = if self.right_float.is_sign_negative() {
                            -0.0
                        } else {
                            0.0
                        };
                    }
                    self.finished = true;
                    return Ok(Progress::Done(canonicalize(result)));
                }
                context.work(1)?;
                let shift = decompose_log(*remainder).1 - decompose_log(*divisor).1;
                let mut scaled = scale_binary(*divisor, shift);
                if !scaled.is_finite() || scaled > *remainder {
                    scaled = scale_binary(*divisor, shift - 1);
                }
                *remainder -= scaled;
                Ok(Progress::Continue)
            }
            NumericPhase::IntegerPower {
                base,
                result,
                exponent,
                negative_exponent,
            } => {
                if *exponent == 0.0 {
                    let value = if *negative_exponent {
                        1.0 / *result
                    } else {
                        *result
                    };
                    if value.is_infinite()
                        && self.left_float.is_finite()
                        && self.right_float.is_finite()
                    {
                        return Err(Error::conversion("float power overflow"));
                    }
                    self.finished = true;
                    return Ok(Progress::Done(canonicalize(value)));
                }
                context.work(1)?;
                let half = (*exponent * 0.5).floor();
                if *exponent - half * 2.0 != 0.0 {
                    *result *= *base;
                }
                *exponent = half;
                if *exponent != 0.0 {
                    *base *= *base;
                }
                Ok(Progress::Continue)
            }
            NumericPhase::PowerLog {
                exponent,
                binary_exponent,
                z_squared,
                power,
                sum,
                term,
            } => {
                if *term > POWER_TERMS * 2 {
                    let logarithm = *binary_exponent as f64 + 2.0 * *sum / LN_2;
                    let scaled = logarithm * *exponent;
                    if scaled > 1024.0 {
                        return Err(Error::conversion("float power overflow"));
                    }
                    if scaled < -1075.0 {
                        self.finished = true;
                        return Ok(Progress::Done(canonicalize(0.0)));
                    }
                    let integer = scaled.floor();
                    let fraction = (scaled - integer) * LN_2;
                    self.phase = NumericPhase::PowerExp {
                        binary_exponent: integer as i32,
                        fractional_exponent: fraction,
                        power: fraction,
                        factorial: 1.0,
                        sum: 1.0,
                        term: 1,
                    };
                    return Ok(Progress::Continue);
                }
                context.work(1)?;
                *sum += *power / *term as f64;
                *power *= *z_squared;
                *term += 2;
                Ok(Progress::Continue)
            }
            NumericPhase::PowerExp {
                binary_exponent,
                fractional_exponent,
                power,
                factorial,
                sum,
                term,
            } => {
                if *term > POWER_TERMS {
                    let result = *sum * power_of_two(*binary_exponent);
                    if result.is_infinite()
                        && self.left_float.is_finite()
                        && self.right_float.is_finite()
                    {
                        return Err(Error::conversion("float power overflow"));
                    }
                    self.finished = true;
                    return Ok(Progress::Done(canonicalize(result)));
                }
                context.work(1)?;
                *factorial *= *term as f64;
                *sum += *power / *factorial;
                *power *= *fractional_exponent;
                *term += 1;
                Ok(Progress::Continue)
            }
        }
    }
}

fn decompose_log(value: f64) -> (f64, i32) {
    let bits = value.to_bits();
    let exponent = ((bits & EXPONENT) >> 52) as i32;
    if exponent != 0 {
        return (
            f64::from_bits((1023_u64 << 52) | (bits & FRACTION)),
            exponent - 1023,
        );
    }
    let fraction = bits & FRACTION;
    let bits = 64 - fraction.leading_zeros() as i32;
    let mantissa = fraction as f64 / power_of_two(bits - 1);
    (mantissa, bits - 1075)
}

fn scale_binary(value: f64, shift: i32) -> f64 {
    if shift <= 1023 {
        value * power_of_two(shift)
    } else {
        value * power_of_two(1023) * power_of_two(shift - 1023)
    }
}

fn power_of_two(exponent: i32) -> f64 {
    if exponent >= -1022 {
        f64::from_bits(((exponent + 1023) as u64) << 52)
    } else {
        f64::from_bits(1_u64 << 52) * f64::from_bits(((exponent + 2045) as u64) << 52)
    }
}

impl Job for NumericJob {
    type Output = u64;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

impl crate::trace::Trace for FloatFromIntegerJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.input.trace_handles(visitor);
    }
}

impl crate::trace::Trace for FloatToIntegerJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match &self.phase {
            Some(ToIntegerPhase::Start { mantissa, .. }) => mantissa.trace_handles(visitor),
            Some(ToIntegerPhase::Shift { job, mantissa }) => {
                job.trace_handles(visitor);
                mantissa.trace_handles(visitor);
            }
            None => {}
        }
    }
}

impl crate::trace::Trace for NumericJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.right.trace_handles(visitor);
        match &self.phase {
            NumericPhase::ConvertLeft(job) | NumericPhase::ConvertRight(job) => {
                job.trace_handles(visitor);
            }
            NumericPhase::Ready
            | NumericPhase::Modulo { .. }
            | NumericPhase::IntegerPower { .. }
            | NumericPhase::PowerLog { .. }
            | NumericPhase::PowerExp { .. } => {}
        }
    }
}
