use crate::accounting::Meter;
use crate::arithmetic::{BigIntMultiplyJob, BigIntShiftJob};
use crate::compare::CompareJob;
use crate::error::Error;
use crate::heap::Handle;
use crate::isa::CompareOp;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

#[derive(Debug)]
enum Pending {
    Multiply(BigIntMultiplyJob),
    Shift(BigIntShiftJob),
    Compare(CompareJob),
}

enum Completed {
    Handle(Handle),
    GreaterEqual(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThresholdPhase {
    Power,
    MultiplyNumerator,
    Shift,
    Compare,
}

#[derive(Debug)]
struct FloatDecimalThresholdJob {
    mantissa: Option<Handle>,
    five: Option<Handle>,
    power: Option<Handle>,
    numerator: Option<Handle>,
    denominator: Option<Handle>,
    pending: Option<Pending>,
    phase: ThresholdPhase,
    power_remaining: u32,
    binary_shift: i32,
    negative_decimal_exponent: bool,
    finished: bool,
}

impl FloatDecimalThresholdJob {
    fn new(bits: u64, decimal_exponent: i32, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let absolute = bits & 0x7fff_ffff_ffff_ffff;
        let encoded_exponent = ((absolute & 0x7ff0_0000_0000_0000) >> 52) as i32;
        let fraction = absolute & 0x000f_ffff_ffff_ffff;
        let source = if encoded_exponent == 0 {
            fraction
        } else {
            fraction | 0x0010_0000_0000_0000
        };
        let binary_exponent = if encoded_exponent == 0 {
            -1074
        } else {
            encoded_exponent - 1023 - 52
        };
        let mut mantissa = None;
        let mut five = None;
        let mut power = None;
        let mut denominator = None;
        let result = (|| {
            let mantissa_handle = meter.allocate_bigint(2)?;
            let value = meter.bigint_mut(mantissa_handle)?;
            value.limbs.push(source as u32);
            if source > u64::from(u32::MAX) {
                value.limbs.push((source >> 32) as u32);
            }
            mantissa = Some(mantissa_handle);
            let five_handle = meter.allocate_bigint(1)?;
            meter.bigint_mut(five_handle)?.limbs.push(5);
            five = Some(five_handle);
            let power_handle = meter.allocate_bigint(1)?;
            meter.bigint_mut(power_handle)?.limbs.push(1);
            power = Some(power_handle);
            let denominator_handle = meter.allocate_bigint(1)?;
            meter.bigint_mut(denominator_handle)?.limbs.push(1);
            denominator = Some(denominator_handle);
            Ok(())
        })();
        if let Err(error) = result {
            for handle in [mantissa, five, power, denominator].into_iter().flatten() {
                meter.release(handle)?;
            }
            return Err(error);
        }
        Ok(Self {
            mantissa,
            five,
            power,
            numerator: None,
            denominator,
            pending: None,
            phase: ThresholdPhase::Power,
            power_remaining: decimal_exponent.unsigned_abs(),
            binary_shift: binary_exponent - decimal_exponent,
            negative_decimal_exponent: decimal_exponent < 0,
            finished: false,
        })
    }

    fn release(slot: &mut Option<Handle>, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(handle) = slot.take() {
            meter.release(handle)?;
        }
        Ok(())
    }

    fn replace(
        slot: &mut Option<Handle>,
        value: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        Self::release(slot, meter)?;
        *slot = Some(value);
        Ok(())
    }

    fn cleanup(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for slot in [
            &mut self.mantissa,
            &mut self.five,
            &mut self.power,
            &mut self.numerator,
            &mut self.denominator,
        ] {
            Self::release(slot, meter)?;
        }
        Ok(())
    }

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(pending) = self.pending.take() {
            match pending {
                Pending::Multiply(job) => job.abort(meter)?,
                Pending::Shift(job) => job.abort(meter)?,
                Pending::Compare(_) => {}
            }
        }
        self.cleanup(meter)
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<bool>, Error> {
        if self.finished {
            return Err(Error::internal(
                "float decimal threshold job has already finished",
            ));
        }
        if let Some(pending) = &mut self.pending {
            let completed = match pending {
                Pending::Multiply(job) => match job.step_with(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(handle) => Completed::Handle(handle),
                },
                Pending::Shift(job) => match job.step_with(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(handle) => Completed::Handle(handle),
                },
                Pending::Compare(job) => match job.step_with(meter)? {
                    Progress::Continue => return Ok(Progress::Continue),
                    Progress::Done(value) => Completed::GreaterEqual(value),
                },
            };
            self.pending = None;
            match (self.phase, completed) {
                (ThresholdPhase::Power, Completed::Handle(handle)) => {
                    Self::replace(&mut self.power, handle, meter)?;
                    self.power_remaining -= 1;
                }
                (ThresholdPhase::MultiplyNumerator, Completed::Handle(handle)) => {
                    self.numerator = Some(handle);
                    Self::release(&mut self.mantissa, meter)?;
                    Self::release(&mut self.power, meter)?;
                    self.phase = ThresholdPhase::Shift;
                }
                (ThresholdPhase::Shift, Completed::Handle(handle)) => {
                    let slot = if self.binary_shift >= 0 {
                        &mut self.numerator
                    } else {
                        &mut self.denominator
                    };
                    Self::replace(slot, handle, meter)?;
                    self.phase = ThresholdPhase::Compare;
                }
                (ThresholdPhase::Compare, Completed::GreaterEqual(value)) => {
                    self.cleanup(meter)?;
                    self.finished = true;
                    return Ok(Progress::Done(value));
                }
                _ => return Err(Error::internal("invalid float decimal threshold phase")),
            }
            return Ok(Progress::Continue);
        }
        match self.phase {
            ThresholdPhase::Power => {
                if self.power_remaining != 0 {
                    let power = self
                        .power
                        .ok_or_else(|| Error::internal("decimal threshold power is missing"))?;
                    let five = self
                        .five
                        .ok_or_else(|| Error::internal("decimal threshold five is missing"))?;
                    self.pending = Some(Pending::Multiply(BigIntMultiplyJob::new(
                        power, five, meter,
                    )?));
                } else {
                    Self::release(&mut self.five, meter)?;
                    if self.negative_decimal_exponent {
                        self.phase = ThresholdPhase::MultiplyNumerator;
                    } else {
                        Self::release(&mut self.denominator, meter)?;
                        self.denominator = self.power.take();
                        self.numerator = self.mantissa.take();
                        self.phase = ThresholdPhase::Shift;
                    }
                }
            }
            ThresholdPhase::MultiplyNumerator => {
                let mantissa = self
                    .mantissa
                    .ok_or_else(|| Error::internal("decimal threshold mantissa is missing"))?;
                let power = self
                    .power
                    .ok_or_else(|| Error::internal("decimal threshold power is missing"))?;
                self.pending = Some(Pending::Multiply(BigIntMultiplyJob::new(
                    mantissa, power, meter,
                )?));
            }
            ThresholdPhase::Shift => {
                let input = if self.binary_shift >= 0 {
                    self.numerator
                } else {
                    self.denominator
                }
                .ok_or_else(|| Error::internal("decimal threshold shift input is missing"))?;
                self.pending = Some(Pending::Shift(BigIntShiftJob::new(
                    input,
                    self.binary_shift.unsigned_abs(),
                    true,
                    meter,
                )?));
            }
            ThresholdPhase::Compare => {
                let numerator = self
                    .numerator
                    .ok_or_else(|| Error::internal("decimal threshold numerator is missing"))?;
                let denominator = self
                    .denominator
                    .ok_or_else(|| Error::internal("decimal threshold denominator is missing"))?;
                self.pending = Some(Pending::Compare(CompareJob::new(
                    Value::BigInt(numerator),
                    Value::BigInt(denominator),
                    CompareOp::GreaterEqual,
                    meter,
                )?));
            }
        }
        Ok(Progress::Continue)
    }
}

impl Trace for FloatDecimalThresholdJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for handle in [
            self.mantissa,
            self.five,
            self.power,
            self.numerator,
            self.denominator,
        ]
        .into_iter()
        .flatten()
        {
            handle.trace_handles(visitor);
        }
        match &self.pending {
            Some(Pending::Multiply(job)) => job.trace_handles(visitor),
            Some(Pending::Shift(job)) => job.trace_handles(visitor),
            Some(Pending::Compare(job)) => job.trace_handles(visitor),
            None => {}
        }
    }
}

#[derive(Debug)]
pub(crate) struct FloatExponentJob {
    bits: u64,
    candidate: i32,
    upper: bool,
    threshold: Option<FloatDecimalThresholdJob>,
    finished: bool,
}

impl FloatExponentJob {
    pub(crate) fn new(bits: u64, candidate: i32) -> Self {
        Self {
            bits,
            candidate,
            upper: false,
            threshold: None,
            finished: false,
        }
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(threshold) = self.threshold.take() {
            threshold.abort(meter)?;
        }
        Ok(())
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<i32>, Error> {
        if self.finished {
            return Err(Error::internal("float exponent job has already finished"));
        }
        if let Some(threshold) = &mut self.threshold {
            if let Progress::Done(greater_equal) = threshold.step(meter)? {
                self.threshold = None;
                let exponent = if self.upper {
                    self.finished = true;
                    self.candidate + i32::from(greater_equal)
                } else if greater_equal {
                    self.upper = true;
                    return Ok(Progress::Continue);
                } else {
                    self.finished = true;
                    self.candidate - 1
                };
                return Ok(Progress::Done(exponent));
            }
            return Ok(Progress::Continue);
        }
        let decimal_exponent = self.candidate + i32::from(self.upper);
        self.threshold = Some(FloatDecimalThresholdJob::new(
            self.bits,
            decimal_exponent,
            meter,
        )?);
        Ok(Progress::Continue)
    }
}

impl Trace for FloatExponentJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.threshold.trace_handles(visitor);
    }
}

#[cfg(test)]
mod tests {
    use super::FloatExponentJob;
    use crate::Kernel;
    use crate::job::Progress;

    fn exponent(bits: u64, candidate: i32) -> i32 {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut job = FloatExponentJob::new(bits, candidate);
        let exponent = loop {
            match job.step(&mut meter).unwrap() {
                Progress::Continue => {}
                Progress::Done(exponent) => break exponent,
            }
        };
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
        exponent
    }

    #[test]
    fn exact_exponent_covers_decimal_power_neighbors_in_both_directions() {
        let cases = [
            (0x0000000000000001, -324), // 1e-323, bits -1
            (0x0000000000000002, -324), // 1e-323, bits +0
            (0x0000000000000003, -323), // 1e-323, bits +1
            (0x000730d67819e8d1, -309), // 1e-308, bits -1
            (0x000730d67819e8d2, -309), // 1e-308, bits +0
            (0x000730d67819e8d3, -308), // 1e-308, bits +1
            (0x3b282db34012b250, -24),  // 1e-23, bits -1
            (0x3b282db34012b251, -24),  // 1e-23, bits +0
            (0x3b282db34012b252, -23),  // 1e-23, bits +1
            (0x3e7ad7f29abcaf47, -8),   // 1e-7, bits -1
            (0x3e7ad7f29abcaf48, -8),   // 1e-7, bits +0
            (0x3e7ad7f29abcaf49, -7),   // 1e-7, bits +1
            (0x3f1a36e2eb1c432c, -5),   // 1e-4, bits -1
            (0x3f1a36e2eb1c432d, -4),   // 1e-4, bits +0
            (0x3f1a36e2eb1c432e, -4),   // 1e-4, bits +1
            (0x3fb9999999999999, -2),   // 1e-1, bits -1
            (0x3fb999999999999a, -1),   // 1e-1, bits +0
            (0x3fb999999999999b, -1),   // 1e-1, bits +1
            (0x3fefffffffffffff, -1),   // 1e0, bits -1
            (0x3ff0000000000000, 0),    // 1e0, bits +0
            (0x3ff0000000000001, 0),    // 1e0, bits +1
            (0x4023ffffffffffff, 0),    // 1e1, bits -1
            (0x4024000000000000, 1),    // 1e1, bits +0
            (0x4024000000000001, 1),    // 1e1, bits +1
            (0x430c6bf52633ffff, 14),   // 1e15, bits -1
            (0x430c6bf526340000, 15),   // 1e15, bits +0
            (0x430c6bf526340001, 15),   // 1e15, bits +1
            (0x4341c37937e07fff, 15),   // 1e16, bits -1
            (0x4341c37937e08000, 16),   // 1e16, bits +0
            (0x4341c37937e08001, 16),   // 1e16, bits +1
            (0x4480f0cf064dd591, 21),   // 1e22, bits -1
            (0x4480f0cf064dd592, 22),   // 1e22, bits +0
            (0x4480f0cf064dd593, 22),   // 1e22, bits +1
            (0x44b52d02c7e14af5, 22),   // 1e23, bits -1
            (0x44b52d02c7e14af6, 22),   // 1e23, bits +0
            (0x44b52d02c7e14af7, 23),   // 1e23, bits +1
            (0x54b249ad2594c37c, 99),   // 1e100, bits -1
            (0x54b249ad2594c37d, 100),  // 1e100, bits +0
            (0x54b249ad2594c37e, 100),  // 1e100, bits +1
            (0x7fac7b1f3cac7432, 306),  // 1e307, bits -1
            (0x7fac7b1f3cac7433, 306),  // 1e307, bits +0
            (0x7fac7b1f3cac7434, 307),  // 1e307, bits +1
            (0x7fe1ccf385ebc89f, 307),  // 1e308, bits -1
            (0x7fe1ccf385ebc8a0, 308),  // 1e308, bits +0
            (0x7fe1ccf385ebc8a1, 308),  // 1e308, bits +1
            (0x0000000000000001, -324), // minimum subnormal
            (0x000fffffffffffff, -308), // maximum subnormal
            (0x0010000000000000, -308), // minimum normal
            (0x0010000000000001, -308), // minimum normal, bits +1
            (0x7fefffffffffffff, 308),  // maximum finite
        ];
        for (bits, expected) in cases {
            for candidate in [expected - 1, expected, expected + 1] {
                assert_eq!(
                    exponent(bits, candidate),
                    expected,
                    "bits=0x{bits:016x} candidate={candidate}"
                );
            }
        }
    }
}
