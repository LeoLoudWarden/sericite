use crate::accounting::{AllocationReceipt, Meter, PrimitiveContext};
use crate::arithmetic::{BigIntAddJob, BigIntDivModJob, BigIntMultiplyJob, BigIntShiftJob};
use crate::compare::CompareJob;
use crate::error::Error;
use crate::float::{is_nan, is_negative, is_zero};
use crate::heap::Handle;
use crate::isa::CompareOp;
use crate::job::{Job, Progress};
use crate::value::Value;

const TEXT_BYTES: u64 = 32;

fn required_handle(handle: Option<Handle>) -> Result<Handle, Error> {
    handle.ok_or_else(|| Error::internal("float render operand is missing"))
}

#[derive(Debug)]
pub struct FloatText {
    bytes: Vec<u8>,
    receipts: Vec<AllocationReceipt>,
}

impl FloatText {
    fn new<C: PrimitiveContext>(context: &mut C) -> Result<Self, Error> {
        let base = context.allocate_scratch(TEXT_BYTES + 32)?;
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(32).is_err() {
            context.release_scratch(base);
            return Err(Error::internal("float text allocation failed"));
        }
        let actual = TEXT_BYTES + bytes.capacity() as u64;
        let mut receipts = vec![base];
        if actual > TEXT_BYTES + 32 {
            match context.allocate_scratch(actual - TEXT_BYTES - 32) {
                Ok(extra) => receipts.push(extra),
                Err(error) => {
                    for receipt in receipts {
                        context.release_scratch(receipt);
                    }
                    return Err(error);
                }
            }
        }
        Ok(Self { bytes, receipts })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn dispose(mut self, meter: &mut Meter<'_>) {
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
    }
}

#[derive(Debug)]
enum RenderPhase {
    Start,
    SetupR(BigIntShiftJob),
    PrepareSetupS,
    SetupS(BigIntShiftJob),
    PrepareSetupMinus,
    SetupMinus(BigIntShiftJob),
    PrepareSetupPlus,
    SetupPlus(BigIntShiftJob),
    NormalizeLess(CompareJob),
    NormalizeDecision { less: bool },
    NormalizeRestart,
    NormalizeR(BigIntMultiplyJob),
    PrepareNormalizeMinus,
    NormalizeMinus(BigIntMultiplyJob),
    PrepareNormalizePlus,
    NormalizePlus(BigIntMultiplyJob),
    NormalizeHighMultiply(BigIntMultiplyJob),
    PrepareNormalizeHighCompare,
    NormalizeHighCompare(CompareJob),
    PrepareDigit,
    DigitMultiply(BigIntMultiplyJob),
    PrepareDigitDivide,
    DigitDivide(BigIntDivModJob),
    PrepareDigitLow,
    DigitLow(CompareJob),
    PrepareHighAdd,
    DigitHighAdd(BigIntAddJob),
    PrepareDigitHighCompare,
    DigitHighCompare(CompareJob),
    PrepareMidShift,
    DigitMidShift(BigIntShiftJob),
    PrepareDigitMidGreater,
    DigitMidGreater(CompareJob),
    PrepareMidLess,
    DigitMidLess(CompareJob),
    DigitScaleMinus(BigIntMultiplyJob),
    PrepareDigitScalePlus,
    DigitScalePlus(BigIntMultiplyJob),
    Carry,
    CarryExisting,
    AppendAndContinue,
    StartDigit,
    Format { position: usize },
    Special { position: usize },
    Done,
}

#[derive(Debug)]
pub struct FloatRenderJob {
    input: u64,
    negative: bool,
    even: bool,
    r: Option<Handle>,
    s: Option<Handle>,
    minus: Option<Handle>,
    plus: Option<Handle>,
    source_r: Option<Handle>,
    source_s: Option<Handle>,
    source_minus: Option<Handle>,
    source_plus: Option<Handle>,
    auxiliary: Option<Handle>,
    quotient: Option<Handle>,
    ten: Option<Handle>,
    digits: Option<FloatText>,
    output: Option<FloatText>,
    shift_r: u32,
    shift_s: u32,
    shift_minus: u32,
    shift_plus: u32,
    decimal_adjustment: i32,
    decimal_exponent: i32,
    digit: u8,
    low: bool,
    high: bool,
    round_up: bool,
    carry_out: bool,
    carry_index: usize,
    phase: RenderPhase,
    finished: bool,
}

impl FloatRenderJob {
    pub fn new<C: PrimitiveContext>(input: u64, context: &mut C) -> Result<Self, Error> {
        context.work(1)?;
        let digits = FloatText::new(context)?;
        let output = match FloatText::new(context) {
            Ok(text) => text,
            Err(error) => {
                for receipt in digits.receipts {
                    context.release_scratch(receipt);
                }
                return Err(error);
            }
        };
        Ok(Self {
            input,
            negative: is_negative(input),
            even: input & 1 == 0,
            r: None,
            s: None,
            minus: None,
            plus: None,
            source_r: None,
            source_s: None,
            source_minus: None,
            source_plus: None,
            auxiliary: None,
            quotient: None,
            ten: None,
            digits: Some(digits),
            output: Some(output),
            shift_r: 0,
            shift_s: 0,
            shift_minus: 0,
            shift_plus: 0,
            decimal_adjustment: 0,
            decimal_exponent: 0,
            digit: 0,
            low: false,
            high: false,
            round_up: false,
            carry_out: false,
            carry_index: 0,
            phase: RenderPhase::Start,
            finished: false,
        })
    }

    fn constant<C: PrimitiveContext>(value: u64, context: &mut C) -> Result<Handle, Error> {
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

    fn compare<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        op: CompareOp,
        context: &mut C,
    ) -> Result<CompareJob, Error> {
        CompareJob::new(Value::BigInt(left), Value::BigInt(right), op, context)
    }

    fn digits(&self) -> Result<&FloatText, Error> {
        self.digits
            .as_ref()
            .ok_or_else(|| Error::internal("float render digits are missing"))
    }

    fn digits_mut(&mut self) -> Result<&mut FloatText, Error> {
        self.digits
            .as_mut()
            .ok_or_else(|| Error::internal("float render digits are missing"))
    }

    fn output_mut(&mut self) -> Result<&mut FloatText, Error> {
        self.output
            .as_mut()
            .ok_or_else(|| Error::internal("float render output is missing"))
    }

    fn replace<C: PrimitiveContext>(
        slot: &mut Option<Handle>,
        value: Handle,
        context: &mut C,
    ) -> Result<(), Error> {
        if let Some(old) = slot.replace(value) {
            context.release(old)?;
        }
        Ok(())
    }

    fn release<C: PrimitiveContext>(
        slot: &mut Option<Handle>,
        context: &mut C,
    ) -> Result<(), Error> {
        if let Some(handle) = slot.take() {
            context.release(handle)?;
        }
        Ok(())
    }

    fn start_digit<C: PrimitiveContext>(&mut self, context: &mut C) -> Result<(), Error> {
        if self.digits()?.bytes.is_empty() {
            let job = BigIntDivModJob::with_remainder(
                required_handle(self.r)?,
                required_handle(self.s)?,
                context,
            )?;
            self.phase = RenderPhase::DigitDivide(job);
        } else {
            let job = BigIntMultiplyJob::new(
                required_handle(self.r)?,
                required_handle(self.ten)?,
                context,
            )?;
            self.phase = RenderPhase::DigitMultiply(job);
        }
        Ok(())
    }

    fn append_digit<C: PrimitiveContext>(&mut self, context: &mut C) -> Result<(), Error> {
        context.work(1)?;
        let digit = self.digit;
        self.digits_mut()?.bytes.push(digit);
        Ok(())
    }

    fn begin_format(&mut self) -> Result<(), Error> {
        self.decimal_exponent = -self.decimal_adjustment + i32::from(self.carry_out);
        if self.carry_out {
            let digits = &mut self.digits_mut()?.bytes;
            digits.truncate(1);
            digits[0] = 1;
        }
        self.phase = RenderPhase::Format { position: 0 };
        Ok(())
    }

    fn special_bytes(&self) -> &'static [u8] {
        if is_nan(self.input) {
            b"nan"
        } else if is_zero(self.input) {
            if self.negative { b"-0.0" } else { b"0.0" }
        } else if self.negative {
            b"-inf"
        } else {
            b"inf"
        }
    }

    fn format_len(&self) -> Result<usize, Error> {
        let sign = usize::from(self.negative);
        let digits = self.digits()?.bytes.len();
        let exponent = self.decimal_exponent;
        let length = if (-4..16).contains(&exponent) {
            if exponent >= 0 {
                let integer = exponent as usize + 1;
                sign + integer + 1 + (digits.saturating_sub(integer)).max(1)
            } else {
                sign + 2 + (-exponent as usize - 1) + digits
            }
        } else {
            let absolute = exponent.unsigned_abs();
            sign + 1 + if digits > 1 { digits } else { 0 } + 2 + if absolute >= 100 { 3 } else { 2 }
        };
        Ok(length)
    }

    fn format_byte(&self, position: usize) -> Result<u8, Error> {
        let sign = usize::from(self.negative);
        if self.negative && position == 0 {
            return Ok(b'-');
        }
        let position = position - sign;
        let digits = &self.digits()?.bytes;
        let digit = |index: usize| digits.get(index).copied().unwrap_or(0) + b'0';
        let exponent = self.decimal_exponent;
        let byte = if (-4..16).contains(&exponent) {
            if exponent >= 0 {
                let integer = exponent as usize + 1;
                if position < integer {
                    digit(position)
                } else if position == integer {
                    b'.'
                } else {
                    digit(position - 1)
                }
            } else if position == 0 {
                b'0'
            } else if position == 1 {
                b'.'
            } else if position < 2 + (-exponent as usize - 1) {
                b'0'
            } else {
                digit(position - 2 - (-exponent as usize - 1))
            }
        } else if position == 0 {
            digit(0)
        } else if digits.len() > 1 && position == 1 {
            b'.'
        } else if digits.len() > 1 && position < 1 + digits.len() {
            digit(position - 1)
        } else {
            let exponent_marker = 1 + if digits.len() > 1 { digits.len() } else { 0 };
            if position == exponent_marker {
                b'e'
            } else if position == exponent_marker + 1 {
                if exponent < 0 { b'-' } else { b'+' }
            } else {
                let index = position - exponent_marker - 2;
                let absolute = exponent.unsigned_abs();
                let divisor = if absolute >= 100 {
                    [100, 10, 1][index]
                } else {
                    [10, 1][index]
                };
                b'0' + ((absolute / divisor) % 10) as u8
            }
        };
        Ok(byte)
    }

    pub fn abort<C: PrimitiveContext>(mut self, context: &mut C) -> Result<(), Error> {
        match self.phase {
            RenderPhase::SetupR(job)
            | RenderPhase::SetupS(job)
            | RenderPhase::SetupMinus(job)
            | RenderPhase::SetupPlus(job)
            | RenderPhase::DigitMidShift(job) => job.abort(context)?,
            RenderPhase::NormalizeR(job)
            | RenderPhase::NormalizeMinus(job)
            | RenderPhase::NormalizePlus(job)
            | RenderPhase::NormalizeHighMultiply(job)
            | RenderPhase::DigitScaleMinus(job)
            | RenderPhase::DigitScalePlus(job)
            | RenderPhase::DigitMultiply(job) => job.abort(context)?,
            RenderPhase::DigitDivide(job) => job.abort(context)?,
            RenderPhase::DigitHighAdd(job) => job.abort(context)?,
            RenderPhase::NormalizeLess(_)
            | RenderPhase::NormalizeDecision { .. }
            | RenderPhase::NormalizeRestart
            | RenderPhase::PrepareSetupS
            | RenderPhase::PrepareSetupMinus
            | RenderPhase::PrepareSetupPlus
            | RenderPhase::PrepareNormalizeMinus
            | RenderPhase::PrepareNormalizePlus
            | RenderPhase::PrepareNormalizeHighCompare
            | RenderPhase::PrepareDigit
            | RenderPhase::PrepareDigitDivide
            | RenderPhase::PrepareDigitLow
            | RenderPhase::PrepareHighAdd
            | RenderPhase::PrepareDigitHighCompare
            | RenderPhase::PrepareMidShift
            | RenderPhase::PrepareDigitMidGreater
            | RenderPhase::PrepareMidLess
            | RenderPhase::PrepareDigitScalePlus
            | RenderPhase::NormalizeHighCompare(_)
            | RenderPhase::DigitLow(_)
            | RenderPhase::DigitHighCompare(_)
            | RenderPhase::DigitMidGreater(_)
            | RenderPhase::DigitMidLess(_)
            | RenderPhase::Start
            | RenderPhase::Carry
            | RenderPhase::CarryExisting
            | RenderPhase::AppendAndContinue
            | RenderPhase::StartDigit
            | RenderPhase::Format { .. }
            | RenderPhase::Special { .. }
            | RenderPhase::Done => {}
        }
        for slot in [
            &mut self.r,
            &mut self.s,
            &mut self.minus,
            &mut self.plus,
            &mut self.source_r,
            &mut self.source_s,
            &mut self.source_minus,
            &mut self.source_plus,
            &mut self.auxiliary,
            &mut self.quotient,
            &mut self.ten,
        ] {
            Self::release(slot, context)?;
        }
        for text in [self.digits.take(), self.output.take()]
            .into_iter()
            .flatten()
        {
            for receipt in text.receipts {
                context.release_scratch(receipt);
            }
        }
        Ok(())
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<FloatText>, Error> {
        if self.finished {
            return Err(Error::internal("float render job has already finished"));
        }
        match &mut self.phase {
            RenderPhase::Start => {
                if is_nan(self.input)
                    || is_zero(self.input)
                    || self.input & 0x7ff0_0000_0000_0000 == 0x7ff0_0000_0000_0000
                {
                    self.phase = RenderPhase::Special { position: 0 };
                    return Ok(Progress::Continue);
                }
                let bits = self.input & 0x7fff_ffff_ffff_ffff;
                let exponent = ((bits & 0x7ff0_0000_0000_0000) >> 52) as i32;
                let fraction = bits & 0x000f_ffff_ffff_ffff;
                let (mantissa, binary_exponent) = if exponent == 0 {
                    (fraction, -1074)
                } else {
                    (fraction | 0x0010_0000_0000_0000, exponent - 1023 - 52)
                };
                let power_of_two = mantissa == 0x0010_0000_0000_0000;
                let (r, shift_r, s, shift_s, minus, shift_minus, plus, shift_plus) =
                    if binary_exponent >= 0 {
                        if power_of_two {
                            (
                                mantissa << 2,
                                binary_exponent as u32,
                                4,
                                0,
                                1,
                                binary_exponent as u32,
                                2,
                                binary_exponent as u32,
                            )
                        } else {
                            (
                                mantissa << 1,
                                binary_exponent as u32,
                                2,
                                0,
                                1,
                                binary_exponent as u32,
                                1,
                                binary_exponent as u32,
                            )
                        }
                    } else if power_of_two && exponent != 1 {
                        (
                            mantissa << 2,
                            0,
                            1,
                            (2 - binary_exponent) as u32,
                            1,
                            0,
                            2,
                            0,
                        )
                    } else {
                        (
                            mantissa << 1,
                            0,
                            1,
                            (1 - binary_exponent) as u32,
                            1,
                            0,
                            1,
                            0,
                        )
                    };
                self.shift_r = shift_r;
                self.shift_s = shift_s;
                self.shift_minus = shift_minus;
                self.shift_plus = shift_plus;
                if self.source_r.is_none() {
                    self.source_r = Some(Self::constant(r, context)?);
                }
                if self.source_s.is_none() {
                    self.source_s = Some(Self::constant(s, context)?);
                }
                if self.source_minus.is_none() {
                    self.source_minus = Some(Self::constant(minus, context)?);
                }
                if self.source_plus.is_none() {
                    self.source_plus = Some(Self::constant(plus, context)?);
                }
                if self.ten.is_none() {
                    self.ten = Some(Self::constant(10, context)?);
                }
                let job =
                    BigIntShiftJob::new(required_handle(self.source_r)?, shift_r, true, context)?;
                self.phase = RenderPhase::SetupR(job);
                Ok(Progress::Continue)
            }
            RenderPhase::SetupR(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.r = Some(value);
                    Self::release(&mut self.source_r, context)?;
                    self.phase = RenderPhase::PrepareSetupS;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareSetupS => {
                let job = BigIntShiftJob::new(
                    required_handle(self.source_s)?,
                    self.shift_s,
                    true,
                    context,
                )?;
                self.phase = RenderPhase::SetupS(job);
                Ok(Progress::Continue)
            }
            RenderPhase::SetupS(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.s = Some(value);
                    Self::release(&mut self.source_s, context)?;
                    self.phase = RenderPhase::PrepareSetupMinus;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareSetupMinus => {
                let job = BigIntShiftJob::new(
                    required_handle(self.source_minus)?,
                    self.shift_minus,
                    true,
                    context,
                )?;
                self.phase = RenderPhase::SetupMinus(job);
                Ok(Progress::Continue)
            }
            RenderPhase::SetupMinus(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.minus = Some(value);
                    Self::release(&mut self.source_minus, context)?;
                    self.phase = RenderPhase::PrepareSetupPlus;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareSetupPlus => {
                let job = BigIntShiftJob::new(
                    required_handle(self.source_plus)?,
                    self.shift_plus,
                    true,
                    context,
                )?;
                self.phase = RenderPhase::SetupPlus(job);
                Ok(Progress::Continue)
            }
            RenderPhase::SetupPlus(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.plus = Some(value);
                    Self::release(&mut self.source_plus, context)?;
                    self.phase = RenderPhase::NormalizeRestart;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::NormalizeLess(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(less) => {
                    self.phase = RenderPhase::NormalizeDecision { less };
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::NormalizeDecision { less } => {
                let less = *less;
                if less {
                    let job = BigIntMultiplyJob::new(
                        required_handle(self.r)?,
                        required_handle(self.ten)?,
                        context,
                    )?;
                    self.phase = RenderPhase::NormalizeR(job);
                } else {
                    let job = BigIntMultiplyJob::new(
                        required_handle(self.s)?,
                        required_handle(self.ten)?,
                        context,
                    )?;
                    self.phase = RenderPhase::NormalizeHighMultiply(job);
                }
                Ok(Progress::Continue)
            }
            RenderPhase::NormalizeR(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    Self::replace(&mut self.r, value, context)?;
                    self.phase = RenderPhase::PrepareNormalizeMinus;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareNormalizeMinus => {
                let job = BigIntMultiplyJob::new(
                    required_handle(self.minus)?,
                    required_handle(self.ten)?,
                    context,
                )?;
                self.phase = RenderPhase::NormalizeMinus(job);
                Ok(Progress::Continue)
            }
            RenderPhase::NormalizeMinus(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    Self::replace(&mut self.minus, value, context)?;
                    self.phase = RenderPhase::PrepareNormalizePlus;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareNormalizePlus => {
                let job = BigIntMultiplyJob::new(
                    required_handle(self.plus)?,
                    required_handle(self.ten)?,
                    context,
                )?;
                self.phase = RenderPhase::NormalizePlus(job);
                Ok(Progress::Continue)
            }
            RenderPhase::NormalizePlus(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    Self::replace(&mut self.plus, value, context)?;
                    self.decimal_adjustment += 1;
                    self.phase = RenderPhase::NormalizeRestart;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::NormalizeHighMultiply(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.auxiliary = Some(value);
                    self.phase = RenderPhase::PrepareNormalizeHighCompare;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareNormalizeHighCompare => {
                let job = Self::compare(
                    required_handle(self.r)?,
                    required_handle(self.auxiliary)?,
                    CompareOp::GreaterEqual,
                    context,
                )?;
                self.phase = RenderPhase::NormalizeHighCompare(job);
                Ok(Progress::Continue)
            }
            RenderPhase::NormalizeHighCompare(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(high) => {
                    self.phase = RenderPhase::Done;
                    if high {
                        let value = self
                            .auxiliary
                            .take()
                            .ok_or_else(|| Error::internal("float render operand is missing"))?;
                        Self::replace(&mut self.s, value, context)?;
                        self.decimal_adjustment -= 1;
                        self.phase = RenderPhase::NormalizeRestart;
                    } else {
                        Self::release(&mut self.auxiliary, context)?;
                        self.phase = RenderPhase::PrepareDigit;
                    }
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::NormalizeRestart => {
                let job = Self::compare(
                    required_handle(self.r)?,
                    required_handle(self.s)?,
                    CompareOp::Less,
                    context,
                )?;
                self.phase = RenderPhase::NormalizeLess(job);
                Ok(Progress::Continue)
            }
            RenderPhase::PrepareDigit => {
                self.start_digit(context)?;
                Ok(Progress::Continue)
            }
            RenderPhase::DigitMultiply(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.auxiliary = Some(value);
                    self.phase = RenderPhase::PrepareDigitDivide;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareDigitDivide => {
                let job = BigIntDivModJob::with_remainder(
                    required_handle(self.auxiliary)?,
                    required_handle(self.s)?,
                    context,
                )?;
                self.phase = RenderPhase::DigitDivide(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitDivide(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(quotient) => {
                    let remainder = job
                        .take_remainder()
                        .ok_or_else(|| Error::internal("float render remainder is missing"))?;
                    self.digit = context
                        .bigint(quotient)?
                        .limbs
                        .first()
                        .copied()
                        .unwrap_or(0) as u8;
                    Self::release(&mut self.auxiliary, context)?;
                    Self::replace(&mut self.r, remainder, context)?;
                    context.release(quotient)?;
                    self.phase = RenderPhase::PrepareDigitLow;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareDigitLow => {
                let op = if self.even {
                    CompareOp::LessEqual
                } else {
                    CompareOp::Less
                };
                let job = Self::compare(
                    required_handle(self.r)?,
                    required_handle(self.minus)?,
                    op,
                    context,
                )?;
                self.phase = RenderPhase::DigitLow(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitLow(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(low) => {
                    self.phase = RenderPhase::Done;
                    self.low = low;
                    self.phase = RenderPhase::PrepareHighAdd;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareHighAdd => {
                let job = BigIntAddJob::new(
                    required_handle(self.r)?,
                    required_handle(self.plus)?,
                    context,
                )?;
                self.phase = RenderPhase::DigitHighAdd(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitHighAdd(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.auxiliary = Some(value);
                    self.phase = RenderPhase::PrepareDigitHighCompare;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareDigitHighCompare => {
                let op = if self.even {
                    CompareOp::GreaterEqual
                } else {
                    CompareOp::Greater
                };
                let job = Self::compare(
                    required_handle(self.auxiliary)?,
                    required_handle(self.s)?,
                    op,
                    context,
                )?;
                self.phase = RenderPhase::DigitHighCompare(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitHighCompare(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(high) => {
                    self.phase = RenderPhase::Done;
                    self.high = high;
                    Self::release(&mut self.auxiliary, context)?;
                    if !self.low && !high {
                        self.phase = RenderPhase::AppendAndContinue;
                    } else if self.low && high {
                        self.phase = RenderPhase::PrepareMidShift;
                    } else {
                        self.round_up = high;
                        self.phase = RenderPhase::Carry;
                    }
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareMidShift => {
                let job = BigIntShiftJob::new(required_handle(self.r)?, 1, true, context)?;
                self.phase = RenderPhase::DigitMidShift(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitMidShift(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.auxiliary = Some(value);
                    self.phase = RenderPhase::PrepareDigitMidGreater;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareDigitMidGreater => {
                let job = Self::compare(
                    required_handle(self.auxiliary)?,
                    required_handle(self.s)?,
                    CompareOp::Greater,
                    context,
                )?;
                self.phase = RenderPhase::DigitMidGreater(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitMidGreater(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(greater) => {
                    self.phase = RenderPhase::Done;
                    if greater {
                        Self::release(&mut self.auxiliary, context)?;
                        self.round_up = true;
                        self.phase = RenderPhase::Carry;
                    } else {
                        self.phase = RenderPhase::PrepareMidLess;
                    }
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareMidLess => {
                let job = Self::compare(
                    required_handle(self.auxiliary)?,
                    required_handle(self.s)?,
                    CompareOp::Less,
                    context,
                )?;
                self.phase = RenderPhase::DigitMidLess(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitMidLess(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(less) => {
                    self.phase = RenderPhase::Done;
                    Self::release(&mut self.auxiliary, context)?;
                    self.round_up = !less && self.digit & 1 != 0;
                    self.phase = RenderPhase::Carry;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::DigitScaleMinus(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    Self::replace(&mut self.minus, value, context)?;
                    self.phase = RenderPhase::PrepareDigitScalePlus;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::PrepareDigitScalePlus => {
                let job = BigIntMultiplyJob::new(
                    required_handle(self.plus)?,
                    required_handle(self.ten)?,
                    context,
                )?;
                self.phase = RenderPhase::DigitScalePlus(job);
                Ok(Progress::Continue)
            }
            RenderPhase::DigitScalePlus(job) => match job.step_with(context)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    Self::replace(&mut self.plus, value, context)?;
                    self.phase = RenderPhase::PrepareDigit;
                    Ok(Progress::Continue)
                }
            },
            RenderPhase::Carry => {
                context.work(1)?;
                if self.round_up {
                    self.digit += 1;
                }
                let overflow = self.digit == 10;
                if overflow {
                    self.digit = 0;
                }
                let digit = self.digit;
                self.digits_mut()?.bytes.push(digit);
                if overflow {
                    if self.digits()?.bytes.len() == 1 {
                        self.carry_out = true;
                        self.begin_format()?;
                    } else {
                        self.carry_index = self.digits()?.bytes.len() - 2;
                        self.phase = RenderPhase::CarryExisting;
                    }
                } else {
                    self.begin_format()?;
                }
                Ok(Progress::Continue)
            }
            RenderPhase::CarryExisting => {
                context.work(1)?;
                let index = self.carry_index;
                let digits = &mut self.digits_mut()?.bytes;
                if digits[index] < 9 {
                    digits[index] += 1;
                    self.begin_format()?;
                } else {
                    digits[index] = 0;
                    if index == 0 {
                        self.carry_out = true;
                        self.begin_format()?;
                    } else {
                        self.carry_index -= 1;
                    }
                }
                Ok(Progress::Continue)
            }
            RenderPhase::AppendAndContinue => {
                self.append_digit(context)?;
                self.phase = RenderPhase::StartDigit;
                Ok(Progress::Continue)
            }
            RenderPhase::StartDigit => {
                let job = BigIntMultiplyJob::new(
                    required_handle(self.minus)?,
                    required_handle(self.ten)?,
                    context,
                )?;
                self.phase = RenderPhase::DigitScaleMinus(job);
                Ok(Progress::Continue)
            }
            RenderPhase::Format { position } => {
                let position = *position;
                if position == self.format_len()? {
                    for slot in [
                        &mut self.r,
                        &mut self.s,
                        &mut self.minus,
                        &mut self.plus,
                        &mut self.source_r,
                        &mut self.source_s,
                        &mut self.source_minus,
                        &mut self.source_plus,
                        &mut self.auxiliary,
                        &mut self.quotient,
                        &mut self.ten,
                    ] {
                        Self::release(slot, context)?;
                    }
                    self.digits
                        .take()
                        .ok_or_else(|| Error::internal("float render digits are missing"))?
                        .dispose_with(context);
                    self.phase = RenderPhase::Done;
                    return Ok(Progress::Continue);
                }
                context.work(1)?;
                let byte = self.format_byte(position)?;
                self.output_mut()?.bytes.push(byte);
                self.phase = RenderPhase::Format {
                    position: position + 1,
                };
                Ok(Progress::Continue)
            }
            RenderPhase::Special { position } => {
                let position = *position;
                let bytes = self.special_bytes();
                if position == bytes.len() {
                    self.digits
                        .take()
                        .ok_or_else(|| Error::internal("float render digits are missing"))?
                        .dispose_with(context);
                    self.phase = RenderPhase::Done;
                    return Ok(Progress::Continue);
                }
                context.work(1)?;
                self.output_mut()?.bytes.push(bytes[position]);
                self.phase = RenderPhase::Special {
                    position: position + 1,
                };
                Ok(Progress::Continue)
            }
            RenderPhase::Done => {
                let output = self
                    .output
                    .take()
                    .ok_or_else(|| Error::internal("float render output is missing"))?;
                self.finished = true;
                Ok(Progress::Done(output))
            }
        }
    }
}

impl FloatText {
    fn dispose_with<C: PrimitiveContext>(mut self, context: &mut C) {
        for receipt in self.receipts.drain(..) {
            context.release_scratch(receipt);
        }
    }
}

impl Job for FloatRenderJob {
    type Output = FloatText;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

impl crate::trace::Trace for FloatRenderJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for handle in [
            self.r,
            self.s,
            self.minus,
            self.plus,
            self.source_r,
            self.source_s,
            self.source_minus,
            self.source_plus,
            self.auxiliary,
            self.quotient,
            self.ten,
        ]
        .into_iter()
        .flatten()
        {
            handle.trace_handles(visitor);
        }
        match &self.phase {
            RenderPhase::SetupR(job)
            | RenderPhase::SetupS(job)
            | RenderPhase::SetupMinus(job)
            | RenderPhase::SetupPlus(job)
            | RenderPhase::DigitMidShift(job) => job.trace_handles(visitor),
            RenderPhase::NormalizeR(job)
            | RenderPhase::NormalizeMinus(job)
            | RenderPhase::NormalizePlus(job)
            | RenderPhase::NormalizeHighMultiply(job)
            | RenderPhase::DigitMultiply(job)
            | RenderPhase::DigitScaleMinus(job)
            | RenderPhase::DigitScalePlus(job) => job.trace_handles(visitor),
            RenderPhase::DigitDivide(job) => job.trace_handles(visitor),
            RenderPhase::DigitHighAdd(job) => job.trace_handles(visitor),
            RenderPhase::NormalizeLess(job)
            | RenderPhase::NormalizeHighCompare(job)
            | RenderPhase::DigitLow(job)
            | RenderPhase::DigitHighCompare(job)
            | RenderPhase::DigitMidGreater(job)
            | RenderPhase::DigitMidLess(job) => job.trace_handles(visitor),
            RenderPhase::Start
            | RenderPhase::NormalizeDecision { .. }
            | RenderPhase::NormalizeRestart
            | RenderPhase::PrepareSetupS
            | RenderPhase::PrepareSetupMinus
            | RenderPhase::PrepareSetupPlus
            | RenderPhase::PrepareNormalizeMinus
            | RenderPhase::PrepareNormalizePlus
            | RenderPhase::PrepareNormalizeHighCompare
            | RenderPhase::PrepareDigit
            | RenderPhase::PrepareDigitDivide
            | RenderPhase::PrepareDigitLow
            | RenderPhase::PrepareHighAdd
            | RenderPhase::PrepareDigitHighCompare
            | RenderPhase::PrepareMidShift
            | RenderPhase::PrepareDigitMidGreater
            | RenderPhase::PrepareMidLess
            | RenderPhase::PrepareDigitScalePlus
            | RenderPhase::Carry
            | RenderPhase::CarryExisting
            | RenderPhase::AppendAndContinue
            | RenderPhase::StartDigit
            | RenderPhase::Format { .. }
            | RenderPhase::Special { .. }
            | RenderPhase::Done => {}
        }
    }
}

#[cfg(test)]
mod resume_tests {
    use super::FloatRenderJob;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::ResourceKind;
    use crate::job::Progress;
    use crate::vm::RegisterVm;

    #[test]
    fn denied_float_render_resumes_without_leaking_temporary_slots() {
        let unlimited = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let mut kernel = Kernel::new(unlimited);
        let root = kernel.root();
        let program = kernel
            .compile_root(root, "value = 3.14159\n", CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let value = vm.register(&program, "value").unwrap().as_float().unwrap();
        let mut job = FloatRenderJob::new(value, &mut meter).unwrap();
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
            match job.step_with(&mut meter) {
                Ok(Progress::Done(text)) => {
                    meter.ledger.set_limits_for_test(root, unlimited);
                    assert_eq!(text.as_bytes(), b"3.14159");
                    text.dispose(&mut meter);
                    break;
                }
                Ok(Progress::Continue) => resume = false,
                Err(error) => {
                    assert!(matches!(
                        error.resource,
                        Some(ResourceKind::Work | ResourceKind::LiveHeapBytes)
                    ));
                    resume = true;
                }
            }
            meter.ledger.set_limits_for_test(root, unlimited);
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "job={job:?}");
    }
}
