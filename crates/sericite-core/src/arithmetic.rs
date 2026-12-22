use crate::accounting::{Meter, PrimitiveContext};
use crate::error::Error;
use crate::heap::Handle;
use crate::job::{Job, Progress};

#[derive(Debug, Clone, Copy)]
enum AddPhase {
    Compare { index: usize },
    Add { index: usize, carry: u64 },
    Subtract { index: usize, borrow: i64 },
    Trim,
    Done,
}

#[derive(Debug)]
pub struct BigIntAddJob {
    left: Handle,
    right: Handle,
    left_negative: bool,
    right_negative: bool,
    output: Handle,
    width: usize,
    negative: bool,
    phase: AddPhase,
    finished: bool,
}

impl BigIntAddJob {
    pub fn new<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        context: &mut C,
    ) -> Result<Self, Error> {
        Self::with_sign(left, right, false, context)
    }

    pub fn subtract<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        context: &mut C,
    ) -> Result<Self, Error> {
        Self::with_sign(left, right, true, context)
    }

    fn with_sign<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        negate_right: bool,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let left_value = context.bigint(left)?;
        let right_value = context.bigint(right)?;
        let left_negative = left_value.negative;
        let right_negative = right_value.negative != negate_right && !right_value.is_zero();
        let width = left_value.limbs.len().max(right_value.limbs.len());
        let same_sign = left_negative == right_negative;
        let output = context.allocate_bigint(width + 1)?;
        let phase = if width == 0 {
            AddPhase::Done
        } else if same_sign {
            AddPhase::Add { index: 0, carry: 0 }
        } else {
            AddPhase::Compare { index: width }
        };
        Ok(Self {
            left,
            right,
            left_negative,
            right_negative,
            output,
            width,
            negative: left_negative,
            phase,
            finished: false,
        })
    }

    pub fn handle(&self) -> Handle {
        self.output
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        context.release(self.output)
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("bigint add job has already finished"));
        }
        match self.phase {
            AddPhase::Compare { index } => {
                let Some(next_index) = index.checked_sub(1) else {
                    self.negative = false;
                    self.phase = AddPhase::Done;
                    return Ok(Progress::Continue);
                };
                context.work(1)?;
                let left = context.bigint(self.left)?;
                let right = context.bigint(self.right)?;
                let left_limb = left.limbs.get(next_index).copied().unwrap_or(0);
                let right_limb = right.limbs.get(next_index).copied().unwrap_or(0);
                if left_limb == right_limb {
                    self.phase = AddPhase::Compare { index: next_index };
                } else {
                    if left_limb < right_limb {
                        std::mem::swap(&mut self.left, &mut self.right);
                        std::mem::swap(&mut self.left_negative, &mut self.right_negative);
                    }
                    self.negative = self.left_negative;
                    self.phase = AddPhase::Subtract {
                        index: 0,
                        borrow: 0,
                    };
                }
                Ok(Progress::Continue)
            }
            AddPhase::Add { index, carry } => {
                context.work(1)?;
                let left = context.bigint(self.left)?;
                let right = context.bigint(self.right)?;
                let sum = u64::from(left.limbs.get(index).copied().unwrap_or(0))
                    + u64::from(right.limbs.get(index).copied().unwrap_or(0))
                    + carry;
                context.bigint_mut(self.output)?.limbs.push(sum as u32);
                if index + 1 == self.width {
                    if sum >> 32 != 0 {
                        context
                            .bigint_mut(self.output)?
                            .limbs
                            .push((sum >> 32) as u32);
                    }
                    self.phase = AddPhase::Trim;
                } else {
                    self.phase = AddPhase::Add {
                        index: index + 1,
                        carry: sum >> 32,
                    };
                }
                Ok(Progress::Continue)
            }
            AddPhase::Subtract { index, borrow } => {
                context.work(1)?;
                let left = context.bigint(self.left)?;
                let right = context.bigint(self.right)?;
                let mut value = i64::from(left.limbs.get(index).copied().unwrap_or(0))
                    - i64::from(right.limbs.get(index).copied().unwrap_or(0))
                    - borrow;
                let mut next_borrow = 0;
                if value < 0 {
                    value += 1_i64 << 32;
                    next_borrow = 1;
                }
                context.bigint_mut(self.output)?.limbs.push(value as u32);
                self.phase = if index + 1 == self.width {
                    AddPhase::Trim
                } else {
                    AddPhase::Subtract {
                        index: index + 1,
                        borrow: next_borrow,
                    }
                };
                Ok(Progress::Continue)
            }
            AddPhase::Trim => {
                if context.bigint(self.output)?.limbs.last() == Some(&0) {
                    context.work(1)?;
                    context.bigint_mut(self.output)?.limbs.pop();
                    return Ok(Progress::Continue);
                }
                self.phase = AddPhase::Done;
                Ok(Progress::Continue)
            }
            AddPhase::Done => {
                let bits = {
                    let output = context.bigint_mut(self.output)?;
                    output.negative = self.negative && !output.is_zero();
                    output.bit_length()
                };
                context.check_integer_bits(bits)?;
                self.finished = true;
                Ok(Progress::Done(self.output))
            }
        }
    }
}

impl Job for BigIntAddJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug, Clone, Copy)]
enum NegatePhase {
    Copy { index: usize },
    Done,
}

#[derive(Debug)]
pub struct BigIntNegateJob {
    input: Handle,
    output: Handle,
    phase: NegatePhase,
    finished: bool,
}

impl BigIntNegateJob {
    pub fn new<C: PrimitiveContext>(input: Handle, context: &mut C) -> Result<Self, Error> {
        context.work(1)?;
        let width = context.bigint(input)?.limbs.len();
        let output = context.allocate_bigint(width)?;
        Ok(Self {
            input,
            output,
            phase: NegatePhase::Copy { index: 0 },
            finished: false,
        })
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        context.release(self.output)
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("bigint negate job has already finished"));
        }
        match self.phase {
            NegatePhase::Copy { index } => {
                let Some(&limb) = context.bigint(self.input)?.limbs.get(index) else {
                    self.phase = NegatePhase::Done;
                    return Ok(Progress::Continue);
                };
                context.work(1)?;
                context.bigint_mut(self.output)?.limbs.push(limb);
                self.phase = NegatePhase::Copy { index: index + 1 };
                Ok(Progress::Continue)
            }
            NegatePhase::Done => {
                let negative = !context.bigint(self.input)?.negative;
                let bits = {
                    let output = context.bigint_mut(self.output)?;
                    output.negative = negative && !output.is_zero();
                    output.bit_length()
                };
                context.check_integer_bits(bits)?;
                self.finished = true;
                Ok(Progress::Done(self.output))
            }
        }
    }
}

impl Job for BigIntNegateJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug, Clone, Copy)]
enum MultiplyPhase {
    Initialize {
        index: usize,
    },
    Multiply {
        left_index: usize,
        right_index: usize,
        carry: u64,
    },
    Carry {
        left_index: usize,
        carry: u64,
    },
    Trim,
    Finish,
    Done,
}

#[derive(Debug)]
pub struct BigIntMultiplyJob {
    left: Handle,
    right: Handle,
    output: Handle,
    left_width: usize,
    right_width: usize,
    width: usize,
    negative: bool,
    phase: MultiplyPhase,
    finished: bool,
}

impl BigIntMultiplyJob {
    pub fn new<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let left_value = context.bigint(left)?;
        let right_value = context.bigint(right)?;
        let left_width = left_value.limbs.len();
        let right_width = right_value.limbs.len();
        let negative = left_value.negative != right_value.negative;
        if left_width == 0 || right_width == 0 {
            let output = context.allocate_bigint(0)?;
            return Ok(Self {
                left,
                right,
                output,
                left_width,
                right_width,
                width: 0,
                negative: false,
                phase: MultiplyPhase::Done,
                finished: false,
            });
        }
        let minimum_bits = left_value
            .bit_length()
            .saturating_add(right_value.bit_length())
            .saturating_sub(1);
        context.check_integer_bits(minimum_bits)?;
        let width = left_width
            .checked_add(right_width)
            .ok_or_else(|| Error::internal("multiplication limb width overflow"))?;
        let output = context.allocate_bigint(width)?;
        Ok(Self {
            left,
            right,
            output,
            left_width,
            right_width,
            width,
            negative,
            phase: MultiplyPhase::Initialize { index: 0 },
            finished: false,
        })
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        context.release(self.output)
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("bigint multiply job has already finished"));
        }
        match self.phase {
            MultiplyPhase::Initialize { index } => {
                context.work(1)?;
                context.bigint_mut(self.output)?.limbs.push(0);
                let next = index + 1;
                self.phase = if next == self.width {
                    MultiplyPhase::Multiply {
                        left_index: 0,
                        right_index: 0,
                        carry: 0,
                    }
                } else {
                    MultiplyPhase::Initialize { index: next }
                };
                Ok(Progress::Continue)
            }
            MultiplyPhase::Multiply {
                left_index,
                right_index,
                carry,
            } => {
                context.work(1)?;
                let left_limb = context.bigint(self.left)?.limbs[left_index];
                let right_limb = context.bigint(self.right)?.limbs[right_index];
                let output_index = left_index + right_index;
                let output = context.bigint_mut(self.output)?;
                let value = u64::from(output.limbs[output_index])
                    + u64::from(left_limb) * u64::from(right_limb)
                    + carry;
                output.limbs[output_index] = value as u32;
                let carry = value >> 32;
                self.phase = if right_index + 1 == self.right_width {
                    MultiplyPhase::Carry { left_index, carry }
                } else {
                    MultiplyPhase::Multiply {
                        left_index,
                        right_index: right_index + 1,
                        carry,
                    }
                };
                Ok(Progress::Continue)
            }
            MultiplyPhase::Carry { left_index, carry } => {
                context.work(1)?;
                let output_index = left_index + self.right_width;
                let output = context.bigint_mut(self.output)?;
                if output.limbs[output_index] != 0 {
                    return Err(Error::internal("multiplication carry slot is occupied"));
                }
                output.limbs[output_index] = carry as u32;
                self.phase = if left_index + 1 == self.left_width {
                    MultiplyPhase::Trim
                } else {
                    MultiplyPhase::Multiply {
                        left_index: left_index + 1,
                        right_index: 0,
                        carry: 0,
                    }
                };
                Ok(Progress::Continue)
            }
            MultiplyPhase::Trim => {
                if context.bigint(self.output)?.limbs.last() == Some(&0) {
                    context.work(1)?;
                    context.bigint_mut(self.output)?.limbs.pop();
                    return Ok(Progress::Continue);
                }
                self.phase = MultiplyPhase::Finish;
                Ok(Progress::Continue)
            }
            MultiplyPhase::Finish => {
                let bits = {
                    let output = context.bigint_mut(self.output)?;
                    output.negative = self.negative && !output.is_zero();
                    output.bit_length()
                };
                context.check_integer_bits(bits)?;
                self.phase = MultiplyPhase::Done;
                Ok(Progress::Continue)
            }
            MultiplyPhase::Done => {
                self.finished = true;
                Ok(Progress::Done(self.output))
            }
        }
    }
}

impl Job for BigIntMultiplyJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DivModKind {
    FloorDivide,
    Modulo,
}

#[derive(Debug, Clone, Copy)]
enum DivModPhase {
    InitializeQuotient { index: usize },
    NextBit,
    Shift { index: usize, carry: u32 },
    Compare { index: usize },
    Subtract { index: usize, borrow: i64 },
    TrimRemainder,
    SetQuotientBit,
    TrimQuotient,
    IncrementQuotient { index: usize },
    ComplementRemainder { index: usize, borrow: i64 },
    TrimAdjustedRemainder,
    Finish,
}

#[derive(Debug)]
pub struct BigIntDivModJob {
    dividend: Handle,
    divisor: Handle,
    quotient: Handle,
    remainder: Handle,
    kind: DivModKind,
    dividend_width: usize,
    divisor_width: usize,
    remaining_bits: u32,
    dividend_negative: bool,
    divisor_negative: bool,
    phase: DivModPhase,
    preserve_remainder: bool,
    remainder_detached: bool,
    finished: bool,
}

impl BigIntDivModJob {
    pub fn new<C: PrimitiveContext>(
        dividend: Handle,
        divisor: Handle,
        kind: DivModKind,
        context: &mut C,
    ) -> Result<Self, Error> {
        Self::with_options(dividend, divisor, kind, false, context)
    }

    pub fn with_remainder<C: PrimitiveContext>(
        dividend: Handle,
        divisor: Handle,
        context: &mut C,
    ) -> Result<Self, Error> {
        Self::with_options(dividend, divisor, DivModKind::FloorDivide, true, context)
    }

    fn with_options<C: PrimitiveContext>(
        dividend: Handle,
        divisor: Handle,
        kind: DivModKind,
        preserve_remainder: bool,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let dividend_value = context.bigint(dividend)?;
        let divisor_value = context.bigint(divisor)?;
        if divisor_value.is_zero() {
            return Err(Error::zero_division(if kind == DivModKind::FloorDivide {
                "division by zero"
            } else {
                "modulo by zero"
            }));
        }
        let dividend_width = dividend_value.limbs.len();
        let divisor_width = divisor_value.limbs.len();
        let remaining_bits = dividend_value.bit_length();
        let dividend_negative = dividend_value.negative;
        let divisor_negative = divisor_value.negative;
        let quotient = context.allocate_bigint(dividend_width)?;
        let remainder = match context.allocate_bigint(divisor_width + 1) {
            Ok(handle) => handle,
            Err(error) => {
                context.release(quotient)?;
                return Err(error);
            }
        };
        let phase = if dividend_width == 0 {
            DivModPhase::TrimQuotient
        } else {
            DivModPhase::InitializeQuotient { index: 0 }
        };
        Ok(Self {
            dividend,
            divisor,
            quotient,
            remainder,
            kind,
            dividend_width,
            divisor_width,
            remaining_bits,
            dividend_negative,
            divisor_negative,
            phase,
            preserve_remainder,
            remainder_detached: false,
            finished: false,
        })
    }

    pub fn remainder(&self) -> Handle {
        self.remainder
    }

    pub fn take_remainder(&mut self) -> Option<Handle> {
        if self.finished && self.preserve_remainder && !self.remainder_detached {
            self.remainder_detached = true;
            Some(self.remainder)
        } else {
            None
        }
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        let quotient = context.release(self.quotient);
        let remainder = if self.remainder_detached {
            Ok(())
        } else {
            context.release(self.remainder)
        };
        quotient?;
        remainder
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("bigint divmod job has already finished"));
        }
        match self.phase {
            DivModPhase::InitializeQuotient { index } => {
                context.work(1)?;
                context.bigint_mut(self.quotient)?.limbs.push(0);
                let next = index + 1;
                self.phase = if next == self.dividend_width {
                    DivModPhase::NextBit
                } else {
                    DivModPhase::InitializeQuotient { index: next }
                };
                Ok(Progress::Continue)
            }
            DivModPhase::NextBit => {
                if self.remaining_bits == 0 {
                    self.phase = DivModPhase::TrimQuotient;
                    return Ok(Progress::Continue);
                }
                context.work(1)?;
                self.remaining_bits -= 1;
                let bit = self.remaining_bits;
                let limb = context.bigint(self.dividend)?.limbs[(bit / 32) as usize];
                let incoming = (limb >> (bit % 32)) & 1;
                self.phase = DivModPhase::Shift {
                    index: 0,
                    carry: incoming,
                };
                Ok(Progress::Continue)
            }
            DivModPhase::Shift { index, carry } => {
                context.work(1)?;
                let remainder = context.bigint_mut(self.remainder)?;
                if remainder.limbs.is_empty() {
                    if carry != 0 {
                        remainder.limbs.push(carry);
                    }
                    self.phase = DivModPhase::Compare {
                        index: remainder.limbs.len().max(self.divisor_width),
                    };
                    return Ok(Progress::Continue);
                }
                let current = remainder.limbs[index];
                remainder.limbs[index] = (current << 1) | carry;
                let next_carry = current >> 31;
                if index + 1 == remainder.limbs.len() {
                    if next_carry != 0 {
                        remainder.limbs.push(next_carry);
                    }
                    self.phase = DivModPhase::Compare {
                        index: remainder.limbs.len().max(self.divisor_width),
                    };
                } else {
                    self.phase = DivModPhase::Shift {
                        index: index + 1,
                        carry: next_carry,
                    };
                }
                Ok(Progress::Continue)
            }
            DivModPhase::Compare { index } => {
                let Some(next_index) = index.checked_sub(1) else {
                    self.phase = DivModPhase::Subtract {
                        index: 0,
                        borrow: 0,
                    };
                    return Ok(Progress::Continue);
                };
                context.work(1)?;
                let remainder_limb = context
                    .bigint(self.remainder)?
                    .limbs
                    .get(next_index)
                    .copied()
                    .unwrap_or(0);
                let divisor_limb = context
                    .bigint(self.divisor)?
                    .limbs
                    .get(next_index)
                    .copied()
                    .unwrap_or(0);
                if remainder_limb == divisor_limb {
                    self.phase = if next_index == 0 {
                        DivModPhase::Subtract {
                            index: 0,
                            borrow: 0,
                        }
                    } else {
                        DivModPhase::Compare { index: next_index }
                    };
                } else if remainder_limb > divisor_limb {
                    self.phase = DivModPhase::Subtract {
                        index: 0,
                        borrow: 0,
                    };
                } else {
                    self.phase = DivModPhase::NextBit;
                }
                Ok(Progress::Continue)
            }
            DivModPhase::Subtract { index, borrow } => {
                context.work(1)?;
                let divisor_limb = context
                    .bigint(self.divisor)?
                    .limbs
                    .get(index)
                    .copied()
                    .unwrap_or(0);
                let remainder = context.bigint_mut(self.remainder)?;
                let width = remainder.limbs.len().max(self.divisor_width);
                let mut value =
                    i64::from(remainder.limbs[index]) - i64::from(divisor_limb) - borrow;
                let mut next_borrow = 0;
                if value < 0 {
                    value += 1_i64 << 32;
                    next_borrow = 1;
                }
                remainder.limbs[index] = value as u32;
                self.phase = if index + 1 == width {
                    DivModPhase::TrimRemainder
                } else {
                    DivModPhase::Subtract {
                        index: index + 1,
                        borrow: next_borrow,
                    }
                };
                Ok(Progress::Continue)
            }
            DivModPhase::TrimRemainder => {
                if context.bigint(self.remainder)?.limbs.last() == Some(&0) {
                    context.work(1)?;
                    context.bigint_mut(self.remainder)?.limbs.pop();
                    return Ok(Progress::Continue);
                }
                self.phase = DivModPhase::SetQuotientBit;
                Ok(Progress::Continue)
            }
            DivModPhase::SetQuotientBit => {
                context.work(1)?;
                let bit = self.remaining_bits;
                context.bigint_mut(self.quotient)?.limbs[(bit / 32) as usize] |= 1 << (bit % 32);
                self.phase = DivModPhase::NextBit;
                Ok(Progress::Continue)
            }
            DivModPhase::TrimQuotient => {
                if context.bigint(self.quotient)?.limbs.last() == Some(&0) {
                    context.work(1)?;
                    context.bigint_mut(self.quotient)?.limbs.pop();
                    return Ok(Progress::Continue);
                }
                let needs_floor_adjustment = self.dividend_negative != self.divisor_negative
                    && !context.bigint(self.remainder)?.is_zero();
                self.phase = if needs_floor_adjustment {
                    DivModPhase::IncrementQuotient { index: 0 }
                } else {
                    DivModPhase::Finish
                };
                Ok(Progress::Continue)
            }
            DivModPhase::IncrementQuotient { index } => {
                context.work(1)?;
                let quotient = context.bigint_mut(self.quotient)?;
                if index == quotient.limbs.len() {
                    quotient.limbs.push(1);
                    self.phase = DivModPhase::ComplementRemainder {
                        index: 0,
                        borrow: 0,
                    };
                    return Ok(Progress::Continue);
                }
                let (value, carry) = quotient.limbs[index].overflowing_add(1);
                quotient.limbs[index] = value;
                self.phase = if carry {
                    DivModPhase::IncrementQuotient { index: index + 1 }
                } else {
                    DivModPhase::ComplementRemainder {
                        index: 0,
                        borrow: 0,
                    }
                };
                Ok(Progress::Continue)
            }
            DivModPhase::ComplementRemainder { index, borrow } => {
                context.work(1)?;
                let divisor_limb = context.bigint(self.divisor)?.limbs[index];
                let remainder = context.bigint_mut(self.remainder)?;
                let current = remainder.limbs.get(index).copied().unwrap_or(0);
                let mut value = i64::from(divisor_limb) - i64::from(current) - borrow;
                let mut next_borrow = 0;
                if value < 0 {
                    value += 1_i64 << 32;
                    next_borrow = 1;
                }
                if index == remainder.limbs.len() {
                    remainder.limbs.push(value as u32);
                } else {
                    remainder.limbs[index] = value as u32;
                }
                self.phase = if index + 1 == self.divisor_width {
                    DivModPhase::TrimAdjustedRemainder
                } else {
                    DivModPhase::ComplementRemainder {
                        index: index + 1,
                        borrow: next_borrow,
                    }
                };
                Ok(Progress::Continue)
            }
            DivModPhase::TrimAdjustedRemainder => {
                if context.bigint(self.remainder)?.limbs.last() == Some(&0) {
                    context.work(1)?;
                    context.bigint_mut(self.remainder)?.limbs.pop();
                    return Ok(Progress::Continue);
                }
                self.phase = DivModPhase::Finish;
                Ok(Progress::Continue)
            }
            DivModPhase::Finish => {
                let quotient_bits = {
                    let quotient = context.bigint_mut(self.quotient)?;
                    quotient.negative =
                        self.dividend_negative != self.divisor_negative && !quotient.is_zero();
                    quotient.bit_length()
                };
                let remainder_bits = {
                    let remainder = context.bigint_mut(self.remainder)?;
                    remainder.negative = self.divisor_negative && !remainder.is_zero();
                    remainder.bit_length()
                };
                context.check_integer_bits(quotient_bits)?;
                context.check_integer_bits(remainder_bits)?;
                let (result, unused) = match self.kind {
                    DivModKind::FloorDivide => (self.quotient, self.remainder),
                    DivModKind::Modulo => (self.remainder, self.quotient),
                };
                if !self.preserve_remainder {
                    context.release(unused)?;
                }
                self.finished = true;
                Ok(Progress::Done(result))
            }
        }
    }
}

impl Job for BigIntDivModJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug, Clone, Copy)]
enum PowerPhase {
    Scan,
    StartSquare { bit: u32 },
    Multiply,
    RetryMultiply { square: bool, bit: u32 },
    Done,
}

#[derive(Debug)]
struct PendingPowerMultiply {
    job: BigIntMultiplyJob,
    square: bool,
    bit: u32,
}

#[derive(Debug)]
pub struct BigIntPowerJob {
    base: Handle,
    exponent: Handle,
    result: Handle,
    remaining_bits: u32,
    pending: Option<PendingPowerMultiply>,
    phase: PowerPhase,
    finished: bool,
}

impl BigIntPowerJob {
    pub fn new<C: PrimitiveContext>(
        base: Handle,
        exponent: Handle,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let base_value = context.bigint(base)?;
        let exponent_value = context.bigint(exponent)?;
        if exponent_value.negative {
            return Err(Error::type_error(
                "negative integer powers require float support",
            ));
        }
        let exponent_zero = exponent_value.is_zero();
        let exponent_bits = exponent_value.bit_length();
        let exponent_odd = exponent_value
            .limbs
            .first()
            .is_some_and(|limb| limb & 1 == 1);
        let base_zero = base_value.is_zero();
        let base_bits = base_value.bit_length();
        let base_negative = base_value.negative;
        let base_one = base_value.limbs.len() == 1 && base_value.limbs[0] == 1;
        let fast = exponent_zero || base_zero || base_one;
        if fast {
            if exponent_zero || base_one {
                context.check_integer_bits(1)?;
            }
        } else {
            context.check_integer_power_bits(base_bits, exponent_value)?;
        }
        let zero_result = base_zero && !exponent_zero;
        let output = context.allocate_bigint(1)?;
        if !zero_result {
            output_initialize_one(context, output)?;
        }
        let negative_result = base_one && base_negative && exponent_odd;
        if negative_result {
            context.bigint_mut(output)?.negative = true;
        }
        Ok(Self {
            base,
            exponent,
            result: output,
            remaining_bits: if fast { 0 } else { exponent_bits },
            pending: None,
            phase: if fast {
                PowerPhase::Done
            } else {
                PowerPhase::Scan
            },
            finished: false,
        })
    }

    pub fn abort<C: PrimitiveContext>(mut self, context: &mut C) -> Result<(), Error> {
        if let Some(pending) = self.pending.take() {
            pending.job.abort(context)?;
        }
        context.release(self.result)
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("bigint power job has already finished"));
        }
        if let PowerPhase::RetryMultiply { square, bit } = self.phase {
            let job = BigIntMultiplyJob::new(self.result, self.base, context)?;
            self.pending = Some(PendingPowerMultiply { job, square, bit });
            self.phase = PowerPhase::Multiply;
            return Ok(Progress::Continue);
        }
        if matches!(self.phase, PowerPhase::Multiply) {
            let pending = self
                .pending
                .as_mut()
                .ok_or_else(|| Error::internal("power multiplication is missing"))?;
            if let Progress::Done(output) = pending.job.step_with(context)? {
                let pending = self
                    .pending
                    .take()
                    .ok_or_else(|| Error::internal("power multiplication is missing"))?;
                context.release(self.result)?;
                self.result = output;
                if pending.square && pending.bit == 1 {
                    match BigIntMultiplyJob::new(self.result, self.base, context) {
                        Ok(job) => {
                            self.pending = Some(PendingPowerMultiply {
                                job,
                                square: false,
                                bit: 0,
                            });
                        }
                        Err(error) => {
                            self.phase = PowerPhase::RetryMultiply {
                                square: pending.square,
                                bit: pending.bit,
                            };
                            return Err(error);
                        }
                    }
                } else {
                    self.phase = PowerPhase::Scan;
                }
            }
            return Ok(Progress::Continue);
        }
        match self.phase {
            PowerPhase::Scan => {
                if self.remaining_bits == 0 {
                    self.phase = PowerPhase::Done;
                    return Ok(Progress::Continue);
                }
                context.work(1)?;
                self.remaining_bits -= 1;
                let bit_index = self.remaining_bits;
                let limb = context.bigint(self.exponent)?.limbs[(bit_index / 32) as usize];
                let bit = (limb >> (bit_index % 32)) & 1;
                self.phase = PowerPhase::StartSquare { bit };
                Ok(Progress::Continue)
            }
            PowerPhase::StartSquare { bit } => {
                let job = BigIntMultiplyJob::new(self.result, self.result, context)?;
                self.pending = Some(PendingPowerMultiply {
                    job,
                    square: true,
                    bit,
                });
                self.phase = PowerPhase::Multiply;
                Ok(Progress::Continue)
            }
            PowerPhase::Multiply | PowerPhase::RetryMultiply { .. } => Err(Error::internal(
                "power multiplication phase is inconsistent",
            )),
            PowerPhase::Done => {
                self.finished = true;
                Ok(Progress::Done(self.result))
            }
        }
    }
}

fn output_initialize_one<C: PrimitiveContext>(
    context: &mut C,
    output: Handle,
) -> Result<(), Error> {
    context.bigint_mut(output)?.limbs.push(1);
    Ok(())
}

impl Job for BigIntPowerJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug, Clone, Copy)]
enum ShiftPhase {
    Write { index: usize },
    Trim,
    Done,
}

#[derive(Debug)]
pub struct BigIntShiftJob {
    input: Handle,
    output: Handle,
    shift: u32,
    left: bool,
    width: usize,
    phase: ShiftPhase,
    finished: bool,
}

impl BigIntShiftJob {
    pub fn new<C: PrimitiveContext>(
        input: Handle,
        shift: u32,
        left: bool,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let value = context.bigint(input)?;
        let source_width = value.limbs.len();
        let word_shift = (shift / 32) as usize;
        let width = if left {
            source_width
                .checked_add(word_shift)
                .and_then(|width| width.checked_add(1))
                .ok_or_else(|| Error::internal("shift result width overflow"))?
        } else {
            source_width.saturating_sub(word_shift)
        };
        if left && !value.is_zero() {
            context.check_integer_bits(value.bit_length().saturating_add(shift))?;
        }
        let output = context.allocate_bigint(width)?;
        Ok(Self {
            input,
            output,
            shift,
            left,
            width,
            phase: ShiftPhase::Write { index: 0 },
            finished: false,
        })
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        context.release(self.output)
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("bigint shift job has already finished"));
        }
        match self.phase {
            ShiftPhase::Write { index } => {
                if index == self.width {
                    self.phase = ShiftPhase::Trim;
                    return Ok(Progress::Continue);
                }
                context.work(1)?;
                let word_shift = (self.shift / 32) as usize;
                let bit_shift = self.shift % 32;
                let input = context.bigint(self.input)?;
                let limb = if self.left {
                    let low = if index >= word_shift {
                        let limb = input.limbs.get(index - word_shift).copied().unwrap_or(0);
                        if bit_shift == 0 {
                            limb
                        } else {
                            limb << bit_shift
                        }
                    } else {
                        0
                    };
                    let high = if bit_shift != 0 && index > word_shift {
                        input
                            .limbs
                            .get(index - word_shift - 1)
                            .copied()
                            .unwrap_or(0)
                            >> (32 - bit_shift)
                    } else {
                        0
                    };
                    low | high
                } else {
                    let low =
                        input.limbs.get(index + word_shift).copied().unwrap_or(0) >> bit_shift;
                    let high = if bit_shift == 0 {
                        0
                    } else {
                        input
                            .limbs
                            .get(index + word_shift + 1)
                            .copied()
                            .unwrap_or(0)
                            << (32 - bit_shift)
                    };
                    low | high
                };
                context.bigint_mut(self.output)?.limbs.push(limb);
                self.phase = ShiftPhase::Write { index: index + 1 };
                Ok(Progress::Continue)
            }
            ShiftPhase::Trim => {
                if context.bigint(self.output)?.limbs.last() == Some(&0) {
                    context.work(1)?;
                    context.bigint_mut(self.output)?.limbs.pop();
                    return Ok(Progress::Continue);
                }
                self.phase = ShiftPhase::Done;
                Ok(Progress::Continue)
            }
            ShiftPhase::Done => {
                let negative = context.bigint(self.input)?.negative;
                let bits = {
                    let output = context.bigint_mut(self.output)?;
                    output.negative = negative && !output.is_zero();
                    output.bit_length()
                };
                context.check_integer_bits(bits)?;
                self.finished = true;
                Ok(Progress::Done(self.output))
            }
        }
    }
}

impl Job for BigIntShiftJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug)]
pub enum BigIntJob {
    Add(BigIntAddJob),
    Negate(BigIntNegateJob),
    Multiply(BigIntMultiplyJob),
    DivMod(BigIntDivModJob),
    Power(BigIntPowerJob),
}

impl BigIntJob {
    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        match self {
            Self::Add(job) => job.abort(context),
            Self::Negate(job) => job.abort(context),
            Self::Multiply(job) => job.abort(context),
            Self::DivMod(job) => job.abort(context),
            Self::Power(job) => job.abort(context),
        }
    }
}

impl Job for BigIntJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        match self {
            Self::Add(job) => job.step(meter),
            Self::Negate(job) => job.step(meter),
            Self::Multiply(job) => job.step(meter),
            Self::DivMod(job) => job.step(meter),
            Self::Power(job) => job.step(meter),
        }
    }
}

use crate::trace::Trace;

impl Trace for BigIntAddJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.left.trace_handles(visitor);
        self.right.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

impl Trace for BigIntNegateJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.input.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

impl Trace for BigIntMultiplyJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.left.trace_handles(visitor);
        self.right.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

impl Trace for BigIntDivModJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.dividend.trace_handles(visitor);
        self.divisor.trace_handles(visitor);
        self.quotient.trace_handles(visitor);
        if !self.remainder_detached {
            self.remainder.trace_handles(visitor);
        }
    }
}

impl Trace for BigIntPowerJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.base.trace_handles(visitor);
        self.exponent.trace_handles(visitor);
        self.result.trace_handles(visitor);
        if let Some(pending) = &self.pending {
            pending.job.trace_handles(visitor);
        }
    }
}

impl Trace for BigIntShiftJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.input.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

impl Trace for BigIntJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match self {
            Self::Add(job) => job.trace_handles(visitor),
            Self::Negate(job) => job.trace_handles(visitor),
            Self::Multiply(job) => job.trace_handles(visitor),
            Self::DivMod(job) => job.trace_handles(visitor),
            Self::Power(job) => job.trace_handles(visitor),
        }
    }
}
