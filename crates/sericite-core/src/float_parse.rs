use crate::accounting::{Meter, PrimitiveContext};
use crate::arithmetic::{
    BigIntAddJob, BigIntDivModJob, BigIntMultiplyJob, BigIntPowerJob, BigIntShiftJob,
};
use crate::compare::CompareJob;
use crate::error::Error;
use crate::float::{CANONICAL_NAN, make};
use crate::heap::{Handle, decode_codepoint};
use crate::isa::CompareOp;
use crate::job::{Job, Progress};
use crate::text::is_whitespace;
use crate::value::Value;

#[derive(Debug, Clone, Copy)]
enum FloatInput<'a> {
    Borrowed(&'a [u8]),
    String(Handle),
}

impl FloatInput<'_> {
    fn len<C: PrimitiveContext>(&self, context: &C) -> Result<usize, Error> {
        match self {
            Self::Borrowed(bytes) => Ok(bytes.len()),
            Self::String(handle) => Ok(context.string(*handle)?.bytes.len()),
        }
    }

    fn byte<C: PrimitiveContext>(&self, context: &C, position: usize) -> Result<Option<u8>, Error> {
        match self {
            Self::Borrowed(bytes) => Ok(bytes.get(position).copied()),
            Self::String(handle) => Ok(context.string(*handle)?.bytes.get(position).copied()),
        }
    }

    fn codepoint<C: PrimitiveContext>(
        &self,
        context: &C,
        position: usize,
    ) -> Result<Option<(u32, usize)>, Error> {
        match self {
            Self::Borrowed(bytes) => Ok(decode_codepoint(bytes, position)),
            Self::String(handle) => Ok(context.string(*handle)?.next_codepoint(position)),
        }
    }

    fn whitespace<C: PrimitiveContext>(
        &self,
        context: &C,
        position: usize,
    ) -> Result<Option<usize>, Error> {
        Ok(match self.codepoint(context, position)? {
            Some((codepoint, width)) if is_whitespace(codepoint) => Some(width),
            _ => None,
        })
    }
}

#[derive(Debug)]
enum ParsePhase {
    Leading,
    Start,
    Special { length: usize },
    Digits,
    ExponentStart,
    ExponentDigits,
    Trailing,
    MultiplyDigit { carry: u64, limb: usize },
    Finalize,
    Power(BigIntPowerJob),
    MultiplyPower(BigIntMultiplyJob),
    LogShift(BigIntShiftJob),
    LogCompare(CompareJob),
    PrepareScaleShift,
    ScaleShift(BigIntShiftJob),
    Divide(BigIntDivModJob),
    RoundShift(BigIntShiftJob),
    RoundGreater(CompareJob),
    PrepareRoundLess,
    RoundLess(CompareJob),
    PrepareRoundIncrement,
    RoundIncrement(BigIntAddJob),
    Finish,
}

#[derive(Debug)]
pub struct FloatParseJob<'a> {
    input: FloatInput<'a>,
    position: usize,
    negative: bool,
    number: Option<Handle>,
    denominator: Option<Handle>,
    auxiliary: Option<Handle>,
    shifted: Option<Handle>,
    quotient: Option<Handle>,
    remainder: Option<Handle>,
    power_base: Option<Handle>,
    power_exponent: Option<Handle>,
    scale: i64,
    explicit_exponent: i64,
    exponent_negative: bool,
    fractional_digits: i64,
    digits: i64,
    saw_digit: bool,
    saw_sign: bool,
    saw_exponent_digit: bool,
    after_decimal: bool,
    special: [u8; 8],
    special_value: Option<u64>,
    binary_exponent: i32,
    candidate_exponent: i32,
    normal: bool,
    shifted_number: bool,
    round_up: bool,
    phase: ParsePhase,
    finished: bool,
}

impl<'a> FloatParseJob<'a> {
    pub fn new<C: PrimitiveContext>(input: &'a str, context: &mut C) -> Result<Self, Error> {
        Self::with_input(FloatInput::Borrowed(input.as_bytes()), context)
    }

    pub fn new_string<C: PrimitiveContext>(
        input: Handle,
        context: &mut C,
    ) -> Result<FloatParseJob<'static>, Error> {
        FloatParseJob::with_input(FloatInput::String(input), context)
    }

    fn with_input<C: PrimitiveContext>(
        input: FloatInput<'a>,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let capacity = input.len(context)?.div_ceil(9).max(1);
        let number = context.allocate_bigint(capacity)?;
        Ok(Self {
            input,
            position: 0,
            negative: false,
            number: Some(number),
            denominator: None,
            auxiliary: None,
            shifted: None,
            quotient: None,
            remainder: None,
            power_base: None,
            power_exponent: None,
            scale: 0,
            explicit_exponent: 0,
            exponent_negative: false,
            fractional_digits: 0,
            digits: 0,
            saw_digit: false,
            saw_sign: false,
            saw_exponent_digit: false,
            after_decimal: false,
            special: [0; 8],
            special_value: None,
            binary_exponent: 0,
            candidate_exponent: 0,
            normal: true,
            shifted_number: false,
            round_up: false,
            phase: ParsePhase::Leading,
            finished: false,
        })
    }

    fn invalid(&self) -> Error {
        Error::conversion("cannot convert text to float")
    }

    fn byte<C: PrimitiveContext>(&self, context: &C) -> Result<Option<u8>, Error> {
        self.input.byte(context, self.position)
    }

    fn whitespace<C: PrimitiveContext>(&self, context: &C) -> Result<Option<usize>, Error> {
        self.input.whitespace(context, self.position)
    }

    fn consume<C: PrimitiveContext>(&mut self, context: &mut C) -> Result<u8, Error> {
        context.work(1)?;
        let byte = self
            .byte(context)?
            .ok_or_else(|| Error::internal("float input position is out of bounds"))?;
        self.position += 1;
        Ok(byte)
    }

    fn consume_whitespace<C: PrimitiveContext>(
        &mut self,
        width: usize,
        context: &mut C,
    ) -> Result<(), Error> {
        context.work(1)?;
        self.position += width;
        Ok(())
    }

    fn consume_digit<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
        digit: u8,
    ) -> Result<(), Error> {
        context.work(1)?;
        self.position += 1;
        self.saw_digit = true;
        self.digits = self.digits.saturating_add(1);
        if self.after_decimal {
            self.fractional_digits = self.fractional_digits.saturating_add(1);
        }
        let number = self
            .number
            .ok_or_else(|| Error::internal("float parse number is missing"))?;
        if context.bigint(number)?.is_zero() {
            let bits = {
                let value = context.bigint_mut(number)?;
                value.limbs.push(u32::from(digit));
                value.normalize();
                value.bit_length()
            };
            context.check_integer_bits(bits)?;
            Ok(())
        } else {
            self.phase = ParsePhase::MultiplyDigit {
                carry: u64::from(digit),
                limb: 0,
            };
            Ok(())
        }
    }

    fn allocate_constant<C: PrimitiveContext>(
        value: u64,
        context: &mut C,
    ) -> Result<Handle, Error> {
        let handle = context.allocate_bigint(2)?;
        let bigint = context.bigint_mut(handle)?;
        if value != 0 {
            bigint.limbs.push(value as u32);
            if value > u64::from(u32::MAX) {
                bigint.limbs.push((value >> 32) as u32);
            }
        }
        Ok(handle)
    }

    fn start_power<C: PrimitiveContext>(&mut self, context: &mut C) -> Result<(), Error> {
        let base = Self::allocate_constant(10, context)?;
        let exponent = match Self::allocate_constant(self.scale.unsigned_abs(), context) {
            Ok(handle) => handle,
            Err(error) => {
                context.release(base)?;
                return Err(error);
            }
        };
        self.power_base = Some(base);
        self.power_exponent = Some(exponent);
        match BigIntPowerJob::new(base, exponent, context) {
            Ok(job) => {
                self.phase = ParsePhase::Power(job);
                Ok(())
            }
            Err(error) => {
                context.release(base)?;
                context.release(exponent)?;
                self.power_base = None;
                self.power_exponent = None;
                Err(error)
            }
        }
    }

    fn release_auxiliary<C: PrimitiveContext>(&mut self, context: &mut C) -> Result<(), Error> {
        if let Some(handle) = self.auxiliary.take() {
            context.release(handle)?;
        }
        Ok(())
    }

    fn release_shifted<C: PrimitiveContext>(&mut self, context: &mut C) -> Result<(), Error> {
        if let Some(handle) = self.shifted.take() {
            context.release(handle)?;
        }
        Ok(())
    }

    fn complete_fast<C: PrimitiveContext>(
        &mut self,
        result: u64,
        context: &mut C,
    ) -> Result<Progress<u64>, Error> {
        if let Some(number) = self.number.take() {
            context.release(number)?;
        }
        self.finished = true;
        Ok(Progress::Done(result))
    }

    fn finish<C: PrimitiveContext>(&mut self, context: &mut C) -> Result<u64, Error> {
        let quotient = self
            .quotient
            .ok_or_else(|| Error::internal("float parse quotient is missing"))?;
        let mut significand = {
            let value = context.bigint(quotient)?;
            u64::from(value.limbs.first().copied().unwrap_or(0))
                | (u64::from(value.limbs.get(1).copied().unwrap_or(0)) << 32)
        };
        let result = if self.normal {
            if significand == 1 << 53 {
                significand >>= 1;
                self.binary_exponent += 1;
            }
            if self.binary_exponent > 1023 {
                make(self.negative, 0x7ff, 0)
            } else if significand == 0 {
                make(self.negative, 0, 0)
            } else {
                make(
                    self.negative,
                    (self.binary_exponent + 1023) as u64,
                    significand & 0x000f_ffff_ffff_ffff,
                )
            }
        } else if significand >= 1 << 52 {
            make(self.negative, 1, 0)
        } else {
            make(self.negative, 0, significand)
        };
        for handle in [
            self.number.take(),
            self.denominator.take(),
            self.quotient.take(),
            self.remainder.take(),
        ]
        .into_iter()
        .flatten()
        {
            context.release(handle)?;
        }
        Ok(result)
    }

    pub fn abort<C: PrimitiveContext>(mut self, context: &mut C) -> Result<(), Error> {
        match self.phase {
            ParsePhase::Power(job) => job.abort(context)?,
            ParsePhase::MultiplyPower(job) => job.abort(context)?,
            ParsePhase::LogShift(job)
            | ParsePhase::ScaleShift(job)
            | ParsePhase::RoundShift(job) => job.abort(context)?,
            ParsePhase::Divide(job) => job.abort(context)?,
            ParsePhase::RoundIncrement(job) => job.abort(context)?,
            ParsePhase::LogCompare(_)
            | ParsePhase::PrepareScaleShift
            | ParsePhase::PrepareRoundLess
            | ParsePhase::PrepareRoundIncrement
            | ParsePhase::RoundGreater(_)
            | ParsePhase::RoundLess(_)
            | ParsePhase::Leading
            | ParsePhase::Start
            | ParsePhase::Special { .. }
            | ParsePhase::Digits
            | ParsePhase::ExponentStart
            | ParsePhase::ExponentDigits
            | ParsePhase::Trailing
            | ParsePhase::MultiplyDigit { .. }
            | ParsePhase::Finalize
            | ParsePhase::Finish => {}
        }
        for handle in [
            self.number.take(),
            self.denominator.take(),
            self.auxiliary.take(),
            self.shifted.take(),
            self.quotient.take(),
            self.remainder.take(),
            self.power_base.take(),
            self.power_exponent.take(),
        ]
        .into_iter()
        .flatten()
        {
            context.release(handle)?;
        }
        Ok(())
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<u64>, Error> {
        if self.finished {
            return Err(Error::internal("float parse job has already finished"));
        }
        match &mut self.phase {
            ParsePhase::Leading => {
                if let Some(width) = self.whitespace(context)? {
                    self.consume_whitespace(width, context)?;
                    Ok(Progress::Continue)
                } else {
                    self.phase = ParsePhase::Start;
                    Ok(Progress::Continue)
                }
            }
            ParsePhase::Start => match self.byte(context)? {
                Some(b'+' | b'-') if !self.saw_sign => {
                    self.saw_sign = true;
                    self.negative = self.consume(context)? == b'-';
                    Ok(Progress::Continue)
                }
                Some(b'0'..=b'9') => {
                    self.phase = ParsePhase::Digits;
                    Ok(Progress::Continue)
                }
                Some(b'.') => {
                    self.consume(context)?;
                    self.after_decimal = true;
                    self.phase = ParsePhase::Digits;
                    Ok(Progress::Continue)
                }
                Some(b'a'..=b'z' | b'A'..=b'Z') => {
                    self.phase = ParsePhase::Special { length: 0 };
                    Ok(Progress::Continue)
                }
                _ => Err(self.invalid()),
            },
            ParsePhase::Special { length } => {
                let length = *length;
                match self.byte(context)? {
                    Some(byte @ (b'a'..=b'z' | b'A'..=b'Z')) if length < self.special.len() => {
                        self.consume(context)?;
                        self.special[length] = byte.to_ascii_lowercase();
                        self.phase = ParsePhase::Special { length: length + 1 };
                        Ok(Progress::Continue)
                    }
                    Some(_) if self.whitespace(context)?.is_some() => {
                        let special = &self.special[..length];
                        self.special_value = Some(match special {
                            b"nan" => CANONICAL_NAN,
                            b"inf" | b"infinity" => make(self.negative, 0x7ff, 0),
                            _ => return Err(self.invalid()),
                        });
                        self.phase = ParsePhase::Trailing;
                        Ok(Progress::Continue)
                    }
                    None => {
                        let special = &self.special[..length];
                        let result = match special {
                            b"nan" => CANONICAL_NAN,
                            b"inf" | b"infinity" => make(self.negative, 0x7ff, 0),
                            _ => return Err(self.invalid()),
                        };
                        self.complete_fast(result, context)
                    }
                    _ => Err(self.invalid()),
                }
            }
            ParsePhase::Digits => match self.byte(context)? {
                Some(digit @ b'0'..=b'9') => {
                    self.consume_digit(context, digit - b'0')?;
                    Ok(Progress::Continue)
                }
                Some(b'.') if !self.after_decimal => {
                    self.consume(context)?;
                    self.after_decimal = true;
                    Ok(Progress::Continue)
                }
                Some(b'e' | b'E') if self.saw_digit => {
                    self.consume(context)?;
                    self.phase = ParsePhase::ExponentStart;
                    Ok(Progress::Continue)
                }
                Some(_) if self.saw_digit && self.whitespace(context)?.is_some() => {
                    self.phase = ParsePhase::Trailing;
                    Ok(Progress::Continue)
                }
                None if self.saw_digit => {
                    self.phase = ParsePhase::Finalize;
                    Ok(Progress::Continue)
                }
                _ => Err(self.invalid()),
            },
            ParsePhase::ExponentStart => match self.byte(context)? {
                Some(b'+' | b'-') => {
                    self.exponent_negative = self.consume(context)? == b'-';
                    self.phase = ParsePhase::ExponentDigits;
                    Ok(Progress::Continue)
                }
                Some(b'0'..=b'9') => {
                    self.phase = ParsePhase::ExponentDigits;
                    Ok(Progress::Continue)
                }
                _ => Err(self.invalid()),
            },
            ParsePhase::ExponentDigits => match self.byte(context)? {
                Some(digit @ b'0'..=b'9') => {
                    self.consume(context)?;
                    self.saw_exponent_digit = true;
                    self.explicit_exponent = self
                        .explicit_exponent
                        .saturating_mul(10)
                        .saturating_add(i64::from(digit - b'0'))
                        .min(1_000_000);
                    Ok(Progress::Continue)
                }
                Some(_) if self.saw_exponent_digit && self.whitespace(context)?.is_some() => {
                    if self.exponent_negative {
                        self.explicit_exponent = -self.explicit_exponent;
                        self.exponent_negative = false;
                    }
                    self.phase = ParsePhase::Trailing;
                    Ok(Progress::Continue)
                }
                None => {
                    if !self.saw_exponent_digit {
                        return Err(self.invalid());
                    }
                    if self.exponent_negative {
                        self.explicit_exponent = -self.explicit_exponent;
                    }
                    self.phase = ParsePhase::Finalize;
                    Ok(Progress::Continue)
                }
                _ => Err(self.invalid()),
            },
            ParsePhase::Trailing => {
                if let Some(width) = self.whitespace(context)? {
                    self.consume_whitespace(width, context)?;
                    Ok(Progress::Continue)
                } else {
                    match self.byte(context)? {
                        None => {
                            if let Some(result) = self.special_value {
                                self.complete_fast(result, context)
                            } else {
                                self.phase = ParsePhase::Finalize;
                                Ok(Progress::Continue)
                            }
                        }
                        _ => Err(self.invalid()),
                    }
                }
            }
            ParsePhase::MultiplyDigit { carry, limb } => {
                context.work(1)?;
                let number = self
                    .number
                    .ok_or_else(|| Error::internal("float parse number is missing"))?;
                let bigint = context.bigint_mut(number)?;
                let product = u64::from(bigint.limbs[*limb]) * 10 + *carry;
                bigint.limbs[*limb] = product as u32;
                *carry = product >> 32;
                if *limb + 1 < bigint.limbs.len() {
                    *limb += 1;
                    return Ok(Progress::Continue);
                }
                if *carry != 0 {
                    bigint.limbs.push(*carry as u32);
                }
                bigint.normalize();
                let bits = bigint.bit_length();
                context.check_integer_bits(bits)?;
                self.phase = ParsePhase::Digits;
                Ok(Progress::Continue)
            }
            ParsePhase::Finalize => {
                if !self.saw_digit {
                    return Err(self.invalid());
                }
                self.scale = self
                    .explicit_exponent
                    .saturating_sub(self.fractional_digits);
                let order = self.digits.saturating_add(self.scale);
                let zero = context
                    .bigint(
                        self.number
                            .ok_or_else(|| Error::internal("float parse number is missing"))?,
                    )?
                    .is_zero();
                if zero || order < -400 {
                    return self.complete_fast(make(self.negative, 0, 0), context);
                }
                if order > 400 {
                    return self.complete_fast(make(self.negative, 0x7ff, 0), context);
                }
                self.start_power(context)?;
                Ok(Progress::Continue)
            }
            ParsePhase::Power(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(power) => {
                    self.phase = ParsePhase::Finish;
                    if let Some(handle) = self.power_base.take() {
                        context.release(handle)?;
                    }
                    if let Some(handle) = self.power_exponent.take() {
                        context.release(handle)?;
                    }
                    if self.scale > 0 {
                        let number = self
                            .number
                            .ok_or_else(|| Error::internal("float parse number is missing"))?;
                        self.auxiliary = Some(power);
                        let job = BigIntMultiplyJob::new(number, power, context)?;
                        self.phase = ParsePhase::MultiplyPower(job);
                    } else {
                        self.denominator = Some(power);
                        let number = self
                            .number
                            .ok_or_else(|| Error::internal("float parse number is missing"))?;
                        let denominator = self
                            .denominator
                            .ok_or_else(|| Error::internal("float parse denominator is missing"))?;
                        let candidate = context.bigint(number)?.bit_length() as i32
                            - context.bigint(denominator)?.bit_length() as i32;
                        self.candidate_exponent = candidate;
                        let (input, shift) = if candidate >= 0 {
                            (denominator, candidate as u32)
                        } else {
                            (number, candidate.unsigned_abs())
                        };
                        let job = BigIntShiftJob::new(input, shift, true, context)?;
                        self.phase = ParsePhase::LogShift(job);
                    }
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::MultiplyPower(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(product) => {
                    self.phase = ParsePhase::Finish;
                    context.release(
                        self.number
                            .take()
                            .ok_or_else(|| Error::internal("float parse number is missing"))?,
                    )?;
                    self.number = Some(product);
                    self.release_auxiliary(context)?;
                    self.denominator = Some(Self::allocate_constant(1, context)?);
                    let number = self
                        .number
                        .ok_or_else(|| Error::internal("float parse number is missing"))?;
                    let denominator = self
                        .denominator
                        .ok_or_else(|| Error::internal("float parse denominator is missing"))?;
                    let candidate = context.bigint(number)?.bit_length() as i32
                        - context.bigint(denominator)?.bit_length() as i32;
                    self.candidate_exponent = candidate;
                    let (input, shift) = if candidate >= 0 {
                        (denominator, candidate as u32)
                    } else {
                        (number, candidate.unsigned_abs())
                    };
                    let job = BigIntShiftJob::new(input, shift, true, context)?;
                    self.phase = ParsePhase::LogShift(job);
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::LogShift(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(shifted) => {
                    self.phase = ParsePhase::Finish;
                    self.shifted = Some(shifted);
                    let (left, right) = if self.candidate_exponent >= 0 {
                        (
                            self.number
                                .ok_or_else(|| Error::internal("float parse number is missing"))?,
                            shifted,
                        )
                    } else {
                        (
                            shifted,
                            self.denominator.ok_or_else(|| {
                                Error::internal("float parse denominator is missing")
                            })?,
                        )
                    };
                    let job = CompareJob::new(
                        Value::BigInt(left),
                        Value::BigInt(right),
                        CompareOp::GreaterEqual,
                        context,
                    )?;
                    self.phase = ParsePhase::LogCompare(job);
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::LogCompare(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(at_least) => {
                    self.phase = ParsePhase::Finish;
                    self.binary_exponent = if at_least {
                        self.candidate_exponent
                    } else {
                        self.candidate_exponent - 1
                    };
                    self.release_shifted(context)?;
                    self.phase = ParsePhase::PrepareScaleShift;
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::PrepareScaleShift => {
                self.normal = self.binary_exponent >= -1022;
                let shift = if self.normal {
                    52 - self.binary_exponent
                } else {
                    1074
                };
                self.shifted_number = shift >= 0;
                let (input, amount) = if self.shifted_number {
                    (
                        self.number
                            .ok_or_else(|| Error::internal("float parse number is missing"))?,
                        shift as u32,
                    )
                } else {
                    (
                        self.denominator
                            .ok_or_else(|| Error::internal("float parse denominator is missing"))?,
                        shift.unsigned_abs(),
                    )
                };
                let job = BigIntShiftJob::new(input, amount, true, context)?;
                self.phase = ParsePhase::ScaleShift(job);
                Ok(Progress::Continue)
            }
            ParsePhase::ScaleShift(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(shifted) => {
                    self.phase = ParsePhase::Finish;
                    if self.shifted_number {
                        context.release(
                            self.number
                                .take()
                                .ok_or_else(|| Error::internal("float parse number is missing"))?,
                        )?;
                        self.number = Some(shifted);
                    } else {
                        context.release(self.denominator.take().ok_or_else(|| {
                            Error::internal("float parse denominator is missing")
                        })?)?;
                        self.denominator = Some(shifted);
                    }
                    let job = BigIntDivModJob::with_remainder(
                        self.number
                            .ok_or_else(|| Error::internal("float parse number is missing"))?,
                        self.denominator
                            .ok_or_else(|| Error::internal("float parse denominator is missing"))?,
                        context,
                    )?;
                    self.phase = ParsePhase::Divide(job);
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::Divide(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(quotient) => {
                    self.quotient = Some(quotient);
                    let remainder = job
                        .take_remainder()
                        .ok_or_else(|| Error::internal("float division remainder is missing"))?;
                    self.phase = ParsePhase::Finish;
                    self.remainder = Some(remainder);
                    let job = BigIntShiftJob::new(remainder, 1, true, context)?;
                    self.phase = ParsePhase::RoundShift(job);
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::RoundShift(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(shifted) => {
                    self.phase = ParsePhase::Finish;
                    self.shifted = Some(shifted);
                    let job = CompareJob::new(
                        Value::BigInt(shifted),
                        Value::BigInt(self.denominator.ok_or_else(|| {
                            Error::internal("float parse denominator is missing")
                        })?),
                        CompareOp::Greater,
                        context,
                    )?;
                    self.phase = ParsePhase::RoundGreater(job);
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::RoundGreater(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(greater) => {
                    self.phase = ParsePhase::Finish;
                    if greater {
                        self.round_up = true;
                        self.release_shifted(context)?;
                        self.phase = ParsePhase::PrepareRoundIncrement;
                    } else {
                        self.phase = ParsePhase::PrepareRoundLess;
                    }
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::PrepareRoundLess => {
                let job =
                    CompareJob::new(
                        Value::BigInt(self.shifted.ok_or_else(|| {
                            Error::internal("float parse shifted value is missing")
                        })?),
                        Value::BigInt(self.denominator.ok_or_else(|| {
                            Error::internal("float parse denominator is missing")
                        })?),
                        CompareOp::Less,
                        context,
                    )?;
                self.phase = ParsePhase::RoundLess(job);
                Ok(Progress::Continue)
            }
            ParsePhase::RoundLess(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(less) => {
                    self.phase = ParsePhase::Finish;
                    self.round_up = !less
                        && context
                            .bigint(self.quotient.ok_or_else(|| {
                                Error::internal("float parse quotient is missing")
                            })?)?
                            .limbs
                            .first()
                            .is_some_and(|limb| limb & 1 != 0);
                    self.release_shifted(context)?;
                    if self.round_up {
                        self.phase = ParsePhase::PrepareRoundIncrement;
                    } else {
                        self.phase = ParsePhase::Finish;
                    }
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::PrepareRoundIncrement => {
                let one = Self::allocate_constant(1, context)?;
                self.auxiliary = Some(one);
                let job = BigIntAddJob::new(
                    self.quotient
                        .ok_or_else(|| Error::internal("float parse quotient is missing"))?,
                    one,
                    context,
                )?;
                self.phase = ParsePhase::RoundIncrement(job);
                Ok(Progress::Continue)
            }
            ParsePhase::RoundIncrement(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(quotient) => {
                    self.phase = ParsePhase::Finish;
                    context.release(
                        self.quotient
                            .take()
                            .ok_or_else(|| Error::internal("float parse quotient is missing"))?,
                    )?;
                    self.quotient = Some(quotient);
                    self.release_auxiliary(context)?;
                    self.phase = ParsePhase::Finish;
                    Ok(Progress::Continue)
                }
            },
            ParsePhase::Finish => {
                let result = self.finish(context)?;
                self.finished = true;
                Ok(Progress::Done(result))
            }
        }
    }
}

impl Job for FloatParseJob<'_> {
    type Output = u64;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

impl crate::trace::Trace for FloatParseJob<'_> {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let FloatInput::String(input) = self.input {
            input.trace_handles(visitor);
        }
        for handle in [
            self.number,
            self.denominator,
            self.auxiliary,
            self.shifted,
            self.quotient,
            self.remainder,
            self.power_base,
            self.power_exponent,
        ]
        .into_iter()
        .flatten()
        {
            handle.trace_handles(visitor);
        }
        match &self.phase {
            ParsePhase::Power(job) => job.trace_handles(visitor),
            ParsePhase::MultiplyPower(job) => job.trace_handles(visitor),
            ParsePhase::LogShift(job)
            | ParsePhase::ScaleShift(job)
            | ParsePhase::RoundShift(job) => job.trace_handles(visitor),
            ParsePhase::Divide(job) => job.trace_handles(visitor),
            ParsePhase::RoundIncrement(job) => job.trace_handles(visitor),
            ParsePhase::LogCompare(job)
            | ParsePhase::RoundGreater(job)
            | ParsePhase::RoundLess(job) => job.trace_handles(visitor),
            ParsePhase::Leading
            | ParsePhase::Start
            | ParsePhase::Special { .. }
            | ParsePhase::Digits
            | ParsePhase::ExponentStart
            | ParsePhase::ExponentDigits
            | ParsePhase::Trailing
            | ParsePhase::MultiplyDigit { .. }
            | ParsePhase::Finalize
            | ParsePhase::PrepareScaleShift
            | ParsePhase::PrepareRoundLess
            | ParsePhase::PrepareRoundIncrement
            | ParsePhase::Finish => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FloatParseJob, ParsePhase};
    use crate::Kernel;
    use crate::error::ErrorKind;

    #[test]
    fn finish_without_a_quotient_is_an_internal_error_and_aborts_cleanly() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut job = FloatParseJob::new("1", &mut meter).unwrap();
        job.phase = ParsePhase::Finish;

        let error = job.step_with(&mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InternalError);
        assert_eq!(error.message, "float parse quotient is missing");
        job.abort(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
