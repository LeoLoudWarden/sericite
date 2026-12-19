use crate::Kernel;
use crate::accounting::{AccountId, AllocationReceipt, Meter, PrimitiveContext};
use crate::error::{Error, ErrorKind};
use crate::heap::Handle;
use crate::job::{Job, Progress};

const DECIMAL_BASE: u64 = 1_000_000_000;
const DECIMAL_TEXT_OVERHEAD_BYTES: u64 = 32;

#[derive(Debug)]
pub struct DecimalText {
    pub(crate) chunks: Vec<u32>,
    pub(crate) negative: bool,
    receipts: Vec<AllocationReceipt>,
}

impl DecimalText {
    pub fn dispose(mut self, meter: &mut Meter<'_>) {
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum RenderPhase {
    Copy { index: usize },
    Divide { index: usize, remainder: u64 },
    Chunk { remainder: u32 },
    Finish,
}

#[derive(Debug)]
pub struct DecimalRenderJob {
    input: Handle,
    working: Option<Handle>,
    text: Option<DecimalText>,
    phase: RenderPhase,
    finished: bool,
}

impl DecimalRenderJob {
    pub fn new<C: PrimitiveContext>(input: Handle, context: &mut C) -> Result<Self, Error> {
        context.work(1)?;
        let source = context.bigint(input)?;
        let width = source.limbs.len();
        let negative = source.negative && width != 0;
        let capacity = width.saturating_mul(2).max(1);
        let mut text = Self::allocate_text(capacity, negative, context)?;
        let working = if width == 0 {
            None
        } else {
            match context.allocate_bigint(width) {
                Ok(handle) => Some(handle),
                Err(error) => {
                    for receipt in text.receipts.drain(..) {
                        context.release_scratch(receipt);
                    }
                    return Err(error);
                }
            }
        };
        let phase = if width == 0 {
            RenderPhase::Chunk { remainder: 0 }
        } else {
            RenderPhase::Copy { index: 0 }
        };
        Ok(Self {
            input,
            working,
            text: Some(text),
            phase,
            finished: false,
        })
    }

    fn allocate_text<C: PrimitiveContext>(
        capacity: usize,
        negative: bool,
        context: &mut C,
    ) -> Result<DecimalText, Error> {
        let payload = u64::try_from(capacity)
            .ok()
            .and_then(|value| value.checked_mul(4))
            .ok_or_else(|| Error::internal("decimal text capacity overflow"))?;
        let estimated = DECIMAL_TEXT_OVERHEAD_BYTES
            .checked_add(payload)
            .ok_or_else(|| Error::internal("decimal text size overflow"))?;
        let base = context.allocate_scratch(estimated)?;
        let mut chunks = Vec::new();
        if chunks.try_reserve_exact(capacity).is_err() {
            context.release_scratch(base);
            return Err(Error::internal("decimal chunk buffer allocation failed"));
        }
        let actual = DECIMAL_TEXT_OVERHEAD_BYTES + chunks.capacity() as u64 * 4;
        let mut receipts = vec![base];
        if actual > estimated {
            match context.allocate_scratch(actual - estimated) {
                Ok(extra) => receipts.push(extra),
                Err(error) => {
                    for receipt in receipts {
                        context.release_scratch(receipt);
                    }
                    return Err(error);
                }
            }
        }
        Ok(DecimalText {
            chunks,
            negative,
            receipts,
        })
    }

    pub fn abort<C: PrimitiveContext>(mut self, context: &mut C) -> Result<(), Error> {
        if let Some(handle) = self.working.take() {
            context.release(handle)?;
        }
        if let Some(mut text) = self.text.take() {
            for receipt in text.receipts.drain(..) {
                context.release_scratch(receipt);
            }
        }
        Ok(())
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<DecimalText>, Error> {
        if self.finished {
            return Err(Error::internal("decimal render job has already finished"));
        }
        match self.phase {
            RenderPhase::Copy { index } => {
                context.work(1)?;
                let limb = context.bigint(self.input)?.limbs[index];
                let working = self
                    .working
                    .ok_or_else(|| Error::internal("decimal working value is missing"))?;
                context.bigint_mut(working)?.limbs.push(limb);
                let next = index + 1;
                self.phase = if next == context.bigint(self.input)?.limbs.len() {
                    RenderPhase::Divide {
                        index: next,
                        remainder: 0,
                    }
                } else {
                    RenderPhase::Copy { index: next }
                };
                Ok(Progress::Continue)
            }
            RenderPhase::Divide { index, remainder } => {
                context.work(1)?;
                let working = self
                    .working
                    .ok_or_else(|| Error::internal("decimal working value is missing"))?;
                let next_index = index
                    .checked_sub(1)
                    .ok_or_else(|| Error::internal("decimal division index underflow"))?;
                let bigint = context.bigint_mut(working)?;
                let dividend = (remainder << 32) | u64::from(bigint.limbs[next_index]);
                bigint.limbs[next_index] = (dividend / DECIMAL_BASE) as u32;
                let remainder = (dividend % DECIMAL_BASE) as u32;
                self.phase = if next_index == 0 {
                    RenderPhase::Chunk { remainder }
                } else {
                    RenderPhase::Divide {
                        index: next_index,
                        remainder: u64::from(remainder),
                    }
                };
                Ok(Progress::Continue)
            }
            RenderPhase::Chunk { remainder } => {
                context.work(1)?;
                self.text
                    .as_mut()
                    .ok_or_else(|| Error::internal("decimal text is missing"))?
                    .chunks
                    .push(remainder);
                let Some(working) = self.working else {
                    self.phase = RenderPhase::Finish;
                    return Ok(Progress::Continue);
                };
                let bigint = context.bigint_mut(working)?;
                bigint.normalize();
                self.phase = if bigint.limbs.is_empty() {
                    RenderPhase::Finish
                } else {
                    RenderPhase::Divide {
                        index: bigint.limbs.len(),
                        remainder: 0,
                    }
                };
                Ok(Progress::Continue)
            }
            RenderPhase::Finish => {
                if let Some(working) = self.working.take() {
                    context.release(working)?;
                }
                self.finished = true;
                let text = self
                    .text
                    .take()
                    .ok_or_else(|| Error::internal("decimal text is missing"))?;
                Ok(Progress::Done(text))
            }
        }
    }
}

impl Job for DecimalRenderJob {
    type Output = DecimalText;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Leading,
    Digits,
    Trailing,
    Multiply {
        next_position: usize,
        carry: u64,
        limb: usize,
    },
    Done,
}

#[derive(Debug)]
pub struct DecimalParseJob<'a> {
    input: &'a [u8],
    position: usize,
    phase: Phase,
    handle: Handle,
    negative: bool,
    saw_digit: bool,
    finished: bool,
}

impl<'a> DecimalParseJob<'a> {
    pub fn new<C: PrimitiveContext>(input: &'a str, meter: &mut C) -> Result<Self, Error> {
        meter.work(1)?;
        let capacity = input.len().div_ceil(9).max(1);
        let handle = meter.allocate_bigint(capacity)?;
        Ok(Self {
            input: input.as_bytes(),
            position: 0,
            phase: Phase::Leading,
            handle,
            negative: false,
            saw_digit: false,
            finished: false,
        })
    }

    pub fn handle(&self) -> Handle {
        self.handle
    }

    pub fn abort<C: PrimitiveContext>(self, meter: &mut C) -> Result<(), Error> {
        meter.release(self.handle)
    }

    fn consume<C: PrimitiveContext>(&mut self, meter: &mut C) -> Result<u8, Error> {
        meter.work(1)?;
        let byte = self.input[self.position];
        self.position += 1;
        Ok(byte)
    }

    fn finish_digit<C: PrimitiveContext>(
        &mut self,
        meter: &mut C,
        carry: u64,
    ) -> Result<(), Error> {
        let bigint = meter.bigint_mut(self.handle)?;
        if carry != 0 {
            bigint.limbs.push(carry as u32);
        }
        bigint.normalize();
        let bits = bigint.bit_length();
        meter.check_integer_bits(bits)
    }

    fn invalid(&self) -> Error {
        Error::conversion("cannot convert decimal text to int")
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        meter: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        match self.phase {
            Phase::Leading => match self.input.get(self.position).copied() {
                Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) => {
                    self.consume(meter)?;
                    Ok(Progress::Continue)
                }
                Some(b'+' | b'-') => {
                    self.negative = self.consume(meter)? == b'-';
                    self.phase = Phase::Digits;
                    Ok(Progress::Continue)
                }
                Some(b'0'..=b'9') => {
                    self.phase = Phase::Digits;
                    Ok(Progress::Continue)
                }
                Some(_) => Err(self.invalid()),
                None => Err(self.invalid()),
            },
            Phase::Digits => match self.input.get(self.position).copied() {
                Some(digit @ b'0'..=b'9') => {
                    meter.work(1)?;
                    self.saw_digit = true;
                    let carry = u64::from(digit - b'0');
                    if meter.bigint(self.handle)?.limbs.is_empty() {
                        let bigint = meter.bigint_mut(self.handle)?;
                        bigint.negative = self.negative;
                        self.position += 1;
                        self.finish_digit(meter, carry)?;
                    } else {
                        self.phase = Phase::Multiply {
                            next_position: self.position + 1,
                            carry,
                            limb: 0,
                        };
                    }
                    Ok(Progress::Continue)
                }
                Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) => {
                    self.consume(meter)?;
                    self.phase = Phase::Trailing;
                    Ok(Progress::Continue)
                }
                Some(_) => Err(self.invalid()),
                None if self.saw_digit => {
                    self.phase = Phase::Done;
                    Ok(Progress::Continue)
                }
                None => Err(self.invalid()),
            },
            Phase::Trailing => match self.input.get(self.position).copied() {
                Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) => {
                    self.consume(meter)?;
                    Ok(Progress::Continue)
                }
                Some(_) => Err(self.invalid()),
                None => {
                    self.phase = Phase::Done;
                    Ok(Progress::Continue)
                }
            },
            Phase::Multiply {
                next_position,
                carry,
                limb,
            } => {
                meter.work(1)?;
                let bigint = meter.bigint_mut(self.handle)?;
                let product = u64::from(bigint.limbs[limb]) * 10 + carry;
                bigint.limbs[limb] = product as u32;
                let next_carry = product >> 32;
                if limb + 1 < bigint.limbs.len() {
                    self.phase = Phase::Multiply {
                        next_position,
                        carry: next_carry,
                        limb: limb + 1,
                    };
                    return Ok(Progress::Continue);
                }
                self.position = next_position;
                self.phase = Phase::Digits;
                self.finish_digit(meter, next_carry)?;
                Ok(Progress::Continue)
            }
            Phase::Done => {
                self.finished = true;
                Ok(Progress::Done(self.handle))
            }
        }
    }
}

impl Job for DecimalParseJob<'_> {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        if self.finished {
            return Err(Error::new(
                ErrorKind::InternalError,
                "decimal parse job has already finished",
            )
            .into());
        }
        Ok(self.step_with(meter)?)
    }
}

impl Kernel {
    pub fn parse_decimal(&mut self, account: AccountId, input: &str) -> Result<Handle, Error> {
        let route = self.route(&[account])?;
        let mut meter = self.meter(route);
        let mut job = DecimalParseJob::new(input, &mut meter)?;
        loop {
            match job.step(&mut meter) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(handle)) => return Ok(handle),
                Err(error) => {
                    let handle = job.handle();
                    meter.release(handle)?;
                    return Err(error.into());
                }
            }
        }
    }
}

impl crate::trace::Trace for DecimalParseJob<'_> {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.handle.trace_handles(visitor);
    }
}

impl crate::trace::Trace for DecimalRenderJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.input.trace_handles(visitor);
        self.working.trace_handles(visitor);
    }
}
