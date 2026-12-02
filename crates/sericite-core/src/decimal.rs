use crate::Kernel;
use crate::accounting::{AccountId, Meter, PrimitiveContext};
use crate::error::{Error, ErrorKind};
use crate::heap::Handle;
use crate::job::{Job, Progress};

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

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Self::Output>, Error> {
        if self.finished {
            return Err(Error::new(
                ErrorKind::InternalError,
                "decimal parse job has already finished",
            ));
        }
        self.step_with(meter)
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
                    return Err(error);
                }
            }
        }
    }
}
