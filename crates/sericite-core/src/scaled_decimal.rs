use crate::accounting::Meter;
use crate::arithmetic::{BigIntAddJob, BigIntDivModJob, BigIntMultiplyJob, BigIntShiftJob};
use crate::compare::CompareJob;
use crate::error::{Error, ResourceKind};
use crate::float::{is_infinite, is_nan};
use crate::heap::Handle;
use crate::isa::CompareOp;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

fn required_handle(handle: Option<Handle>) -> Result<Handle, Error> {
    handle.ok_or_else(|| Error::internal("scaled decimal operand is missing"))
}

#[derive(Debug)]
enum Pending {
    Multiply(BigIntMultiplyJob),
    Shift(BigIntShiftJob),
    Divide(BigIntDivModJob),
    Add(BigIntAddJob),
    Compare(CompareJob),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Power,
    Copy,
    MultiplyNumerator,
    ShiftNumerator,
    ShiftDenominator,
    Divide,
    DoubleRemainder,
    CompareGreater,
    CompareLess,
    Increment,
    Done,
}

#[derive(Debug)]
pub struct ScaledDecimalJob {
    pending: Option<Pending>,
    phase: Phase,
    scale: i64,
    binary_shift: i64,
    initial: Option<Handle>,
    base: Option<Handle>,
    power: Option<Handle>,
    power_remaining: u64,
    numerator: Option<Handle>,
    denominator: Option<Handle>,
    quotient: Option<Handle>,
    remainder: Option<Handle>,
    doubled: Option<Handle>,
    round_up: bool,
    finished: bool,
}

impl ScaledDecimalJob {
    pub fn new(value: Value, scale: i64, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let mut initial = None;
        let mut base = None;
        let mut power = None;
        let mut denominator = None;
        let mut pending = None;
        let result = (|| {
            let (source, binary_exponent, integer_copy) = match value {
                Value::Float(bits) => {
                    if is_nan(bits) || is_infinite(bits) {
                        return Err(Error::internal("cannot scale a non-finite float"));
                    }
                    let absolute = bits & 0x7fff_ffff_ffff_ffff;
                    let encoded_exponent = ((absolute & 0x7ff0_0000_0000_0000) >> 52) as i32;
                    let fraction = absolute & 0x000f_ffff_ffff_ffff;
                    let mantissa = if encoded_exponent == 0 {
                        fraction
                    } else {
                        fraction | 0x0010_0000_0000_0000
                    };
                    let exponent = if encoded_exponent == 0 {
                        -1074
                    } else {
                        encoded_exponent - 1023 - 52
                    };
                    (mantissa, exponent, None)
                }
                Value::BigInt(handle) => (0, 0, Some(handle)),
                _ => return Err(Error::internal("decimal scaling requires a numeric value")),
            };
            if let Some(handle) = integer_copy {
                pending = Some(Pending::Shift(BigIntShiftJob::new(handle, 0, true, meter)?));
            } else {
                let output = meter.allocate_bigint(2)?;
                let bigint = meter.bigint_mut(output)?;
                if source != 0 {
                    bigint.limbs.push(source as u32);
                    if source > u64::from(u32::MAX) {
                        bigint.limbs.push((source >> 32) as u32);
                    }
                }
                initial = Some(output);
            }
            let base_handle = meter.allocate_bigint(1)?;
            meter.bigint_mut(base_handle)?.limbs.push(5);
            base = Some(base_handle);
            let power_handle = meter.allocate_bigint(1)?;
            meter.bigint_mut(power_handle)?.limbs.push(1);
            power = Some(power_handle);
            let denominator_handle = meter.allocate_bigint(1)?;
            meter.bigint_mut(denominator_handle)?.limbs.push(1);
            denominator = Some(denominator_handle);
            let binary_shift = (binary_exponent as i64).checked_add(scale).ok_or_else(|| {
                Error::resource(
                    ResourceKind::IntegerBits,
                    meter.current_account(),
                    "decimal scale is too large",
                )
            })?;
            Ok(binary_shift)
        })();
        let binary_shift = match result {
            Ok(value) => value,
            Err(error) => {
                if let Some(Pending::Shift(job)) = pending.take() {
                    job.abort(meter)?;
                }
                for handle in [initial, base, power, denominator].into_iter().flatten() {
                    meter.release(handle)?;
                }
                return Err(error);
            }
        };
        let phase = if matches!(pending, Some(Pending::Shift(_))) {
            Phase::Copy
        } else {
            Phase::Power
        };
        Ok(Self {
            pending,
            phase,
            scale,
            binary_shift,
            initial,
            base,
            power,
            power_remaining: scale.unsigned_abs(),
            numerator: None,
            denominator,
            quotient: None,
            remainder: None,
            doubled: None,
            round_up: false,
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

    fn start_shift(
        &mut self,
        input: Handle,
        left: bool,
        phase: Phase,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let shift = if self.binary_shift >= 0 {
            self.binary_shift
        } else {
            self.binary_shift.checked_abs().ok_or_else(|| {
                Error::resource(
                    ResourceKind::IntegerBits,
                    meter.current_account(),
                    "decimal scale is too large",
                )
            })?
        };
        let shift = u32::try_from(shift).map_err(|_| {
            Error::resource(
                ResourceKind::IntegerBits,
                meter.current_account(),
                "decimal scale is too large",
            )
        })?;
        self.phase = phase;
        self.pending = Some(Pending::Shift(BigIntShiftJob::new(
            input, shift, left, meter,
        )?));
        Ok(())
    }

    fn cleanup(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for slot in [
            &mut self.initial,
            &mut self.base,
            &mut self.power,
            &mut self.numerator,
            &mut self.denominator,
            &mut self.remainder,
            &mut self.doubled,
        ] {
            Self::release(slot, meter)?;
        }
        Ok(())
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(pending) = self.pending.take() {
            match pending {
                Pending::Multiply(job) => job.abort(meter)?,
                Pending::Shift(job) => job.abort(meter)?,
                Pending::Divide(job) => job.abort(meter)?,
                Pending::Add(job) => job.abort(meter)?,
                Pending::Compare(_) => {}
            }
        }
        self.cleanup(meter)?;
        if let Some(quotient) = self.quotient.take() {
            meter.release(quotient)?;
        }
        Ok(())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("scaled decimal job has already finished"));
        }
        if matches!(self.pending.as_ref(), Some(Pending::Compare(_))) {
            let mut job = match self.pending.take() {
                Some(Pending::Compare(job)) => job,
                _ => return Err(Error::internal("scaled decimal comparison is missing")),
            };
            match job.step_with(meter)? {
                Progress::Continue => self.pending = Some(Pending::Compare(job)),
                Progress::Done(value) if self.phase == Phase::CompareGreater => {
                    if value {
                        self.round_up = true;
                        self.phase = Phase::Increment;
                    } else {
                        self.pending = Some(Pending::Compare(CompareJob::new(
                            Value::BigInt(required_handle(self.doubled)?),
                            Value::BigInt(required_handle(self.denominator)?),
                            CompareOp::Less,
                            meter,
                        )?));
                        self.phase = Phase::CompareLess;
                    }
                }
                Progress::Done(less) => {
                    self.round_up = !less
                        && meter
                            .bigint(self.quotient.ok_or_else(|| {
                                Error::internal("scaled decimal quotient is missing")
                            })?)?
                            .limbs
                            .first()
                            .is_some_and(|limb| limb & 1 == 1);
                    self.phase = Phase::Increment;
                }
            }
            return Ok(Progress::Continue);
        }
        if let Some(pending) = &mut self.pending {
            let result = match pending {
                Pending::Multiply(job) => job.step_with(meter),
                Pending::Shift(job) => job.step_with(meter),
                Pending::Divide(job) => job.step_with(meter),
                Pending::Add(job) => job.step_with(meter),
                Pending::Compare(_) => {
                    return Err(Error::internal(
                        "scaled decimal pending comparison is inconsistent",
                    ));
                }
            };
            if let Progress::Done(output) = result? {
                if self.phase == Phase::Divide
                    && let Pending::Divide(job) = pending
                {
                    self.remainder = job.take_remainder();
                }
                self.pending = None;
                match self.phase {
                    Phase::Power => {
                        Self::replace(&mut self.power, output, meter)?;
                        self.power_remaining -= 1;
                    }
                    Phase::Copy => {
                        meter.bigint_mut(output)?.negative = false;
                        Self::replace(&mut self.initial, output, meter)?;
                        self.phase = Phase::Power;
                    }
                    Phase::MultiplyNumerator => {
                        Self::replace(&mut self.numerator, output, meter)?;
                        Self::release(&mut self.initial, meter)?;
                        Self::release(&mut self.power, meter)?;
                        if self.binary_shift < 0 {
                            self.start_shift(
                                required_handle(self.denominator)?,
                                true,
                                Phase::ShiftDenominator,
                                meter,
                            )?;
                        } else {
                            self.start_shift(
                                required_handle(self.numerator)?,
                                true,
                                Phase::ShiftNumerator,
                                meter,
                            )?;
                        }
                    }
                    Phase::ShiftNumerator => {
                        Self::replace(&mut self.numerator, output, meter)?;
                        if self.binary_shift < 0 {
                            self.start_shift(
                                required_handle(self.denominator)?,
                                true,
                                Phase::ShiftDenominator,
                                meter,
                            )?;
                        } else {
                            self.phase = Phase::Divide;
                        }
                    }
                    Phase::ShiftDenominator => {
                        Self::replace(&mut self.denominator, output, meter)?;
                        self.phase = Phase::Divide;
                    }
                    Phase::Divide => {
                        let job = self.pending.take();
                        if let Some(Pending::Divide(mut job)) = job {
                            self.remainder = job.take_remainder();
                        }
                        self.quotient = Some(output);
                        self.phase = Phase::DoubleRemainder;
                        self.pending = Some(Pending::Shift(BigIntShiftJob::new(
                            self.remainder.ok_or_else(|| {
                                Error::internal("scaled decimal remainder is missing")
                            })?,
                            1,
                            true,
                            meter,
                        )?));
                    }
                    Phase::DoubleRemainder => {
                        Self::replace(&mut self.doubled, output, meter)?;
                        self.phase = Phase::CompareGreater;
                        self.pending = Some(Pending::Compare(CompareJob::new(
                            Value::BigInt(required_handle(self.doubled)?),
                            Value::BigInt(required_handle(self.denominator)?),
                            CompareOp::Greater,
                            meter,
                        )?));
                    }
                    Phase::CompareGreater | Phase::CompareLess => {
                        return Err(Error::internal(
                            "scaled decimal comparison phase is inconsistent",
                        ));
                    }
                    Phase::Increment => {
                        Self::release(&mut self.quotient, meter)?;
                        self.quotient = Some(output);
                        self.phase = Phase::Done;
                    }
                    _ => return Err(Error::internal("invalid scaled decimal pending phase")),
                }
            }
            return Ok(Progress::Continue);
        }
        match self.phase {
            Phase::Power => {
                if self.power_remaining != 0 {
                    let job = BigIntMultiplyJob::new(
                        required_handle(self.power)?,
                        required_handle(self.base)?,
                        meter,
                    )?;
                    self.pending = Some(Pending::Multiply(job));
                    return Ok(Progress::Continue);
                }
                Self::release(&mut self.base, meter)?;
                if self.scale >= 0 {
                    if self.numerator.is_none() {
                        self.numerator = self.initial.take();
                    }
                    let job = BigIntMultiplyJob::new(
                        required_handle(self.numerator)?,
                        required_handle(self.power)?,
                        meter,
                    )?;
                    self.pending = Some(Pending::Multiply(job));
                    self.phase = Phase::MultiplyNumerator;
                } else {
                    self.numerator = self.initial.take();
                    Self::replace(
                        &mut self.denominator,
                        required_handle(self.power.take())?,
                        meter,
                    )?;
                    if self.binary_shift < 0 {
                        self.start_shift(
                            required_handle(self.denominator)?,
                            true,
                            Phase::ShiftDenominator,
                            meter,
                        )?;
                    } else {
                        self.start_shift(
                            required_handle(self.numerator)?,
                            true,
                            Phase::ShiftNumerator,
                            meter,
                        )?;
                    }
                }
                Ok(Progress::Continue)
            }
            Phase::Copy => {
                let output = required_handle(self.initial.take())?;
                meter.bigint_mut(output)?.negative = false;
                self.initial = Some(output);
                self.phase = Phase::Power;
                Ok(Progress::Continue)
            }
            Phase::MultiplyNumerator => {
                Self::release(&mut self.initial, meter)?;
                Self::release(&mut self.power, meter)?;
                if self.binary_shift < 0 {
                    self.start_shift(
                        required_handle(self.denominator)?,
                        true,
                        Phase::ShiftDenominator,
                        meter,
                    )?;
                    Ok(Progress::Continue)
                } else {
                    self.start_shift(
                        required_handle(self.numerator)?,
                        true,
                        Phase::ShiftNumerator,
                        meter,
                    )
                    .map(|_| Progress::Continue)
                }
            }
            Phase::ShiftNumerator => self
                .start_shift(
                    required_handle(self.numerator)?,
                    true,
                    Phase::ShiftNumerator,
                    meter,
                )
                .map(|_| Progress::Continue),
            Phase::ShiftDenominator => self
                .start_shift(
                    required_handle(self.denominator)?,
                    true,
                    Phase::ShiftDenominator,
                    meter,
                )
                .map(|_| Progress::Continue),
            Phase::Divide => {
                let numerator = required_handle(self.numerator)?;
                let denominator = required_handle(self.denominator)?;
                self.pending = Some(Pending::Divide(BigIntDivModJob::with_remainder(
                    numerator,
                    denominator,
                    meter,
                )?));
                Ok(Progress::Continue)
            }
            Phase::DoubleRemainder => {
                self.pending = Some(Pending::Shift(BigIntShiftJob::new(
                    self.remainder
                        .ok_or_else(|| Error::internal("scaled decimal remainder is missing"))?,
                    1,
                    true,
                    meter,
                )?));
                Ok(Progress::Continue)
            }
            Phase::CompareGreater => {
                let mut job = match self.pending.take() {
                    Some(Pending::Compare(job)) => job,
                    None => CompareJob::new(
                        Value::BigInt(required_handle(self.doubled)?),
                        Value::BigInt(required_handle(self.denominator)?),
                        CompareOp::Greater,
                        meter,
                    )?,
                    _ => return Err(Error::internal("greater comparison is invalid")),
                };
                match job.step_with(meter)? {
                    Progress::Continue => {
                        self.pending = Some(Pending::Compare(job));
                    }
                    Progress::Done(greater) => {
                        if greater {
                            self.round_up = true;
                            self.phase = Phase::Increment;
                        } else {
                            self.pending = Some(Pending::Compare(CompareJob::new(
                                Value::BigInt(required_handle(self.doubled)?),
                                Value::BigInt(required_handle(self.denominator)?),
                                CompareOp::Less,
                                meter,
                            )?));
                            self.phase = Phase::CompareLess;
                        }
                    }
                }
                Ok(Progress::Continue)
            }
            Phase::CompareLess => {
                let mut job = match self.pending.take() {
                    Some(Pending::Compare(job)) => job,
                    None => CompareJob::new(
                        Value::BigInt(required_handle(self.doubled)?),
                        Value::BigInt(required_handle(self.denominator)?),
                        CompareOp::Less,
                        meter,
                    )?,
                    _ => return Err(Error::internal("less comparison is invalid")),
                };
                match job.step_with(meter)? {
                    Progress::Continue => {
                        self.pending = Some(Pending::Compare(job));
                    }
                    Progress::Done(less) => {
                        self.round_up = !less
                            && meter
                                .bigint(self.quotient.ok_or_else(|| {
                                    Error::internal("scaled decimal quotient is missing")
                                })?)?
                                .limbs
                                .first()
                                .is_some_and(|limb| limb & 1 == 1);
                        self.phase = Phase::Increment;
                    }
                }
                Ok(Progress::Continue)
            }
            Phase::Increment => {
                if self.round_up {
                    let one = match self.initial {
                        Some(handle) => handle,
                        None => {
                            let handle = meter.allocate_bigint(1)?;
                            meter.bigint_mut(handle)?.limbs.push(1);
                            self.initial = Some(handle);
                            handle
                        }
                    };
                    let job = BigIntAddJob::new(
                        self.quotient
                            .ok_or_else(|| Error::internal("scaled decimal quotient is missing"))?,
                        one,
                        meter,
                    )?;
                    self.pending = Some(Pending::Add(job));
                } else {
                    self.phase = Phase::Done;
                }
                Ok(Progress::Continue)
            }
            Phase::Done => {
                self.cleanup(meter)?;
                self.finished = true;
                let output = self
                    .quotient
                    .take()
                    .ok_or_else(|| Error::internal("scaled decimal quotient is missing"))?;
                Ok(Progress::Done(output))
            }
        }
    }
}

impl Trace for ScaledDecimalJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for handle in [
            self.initial,
            self.base,
            self.power,
            self.numerator,
            self.denominator,
            self.quotient,
            self.remainder,
            self.doubled,
        ]
        .into_iter()
        .flatten()
        {
            handle.trace_handles(visitor);
        }
        match &self.pending {
            Some(Pending::Multiply(job)) => job.trace_handles(visitor),
            Some(Pending::Shift(job)) => job.trace_handles(visitor),
            Some(Pending::Divide(job)) => job.trace_handles(visitor),
            Some(Pending::Add(job)) => job.trace_handles(visitor),
            Some(Pending::Compare(job)) => job.trace_handles(visitor),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Phase, ScaledDecimalJob};
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::{ErrorKind, ResourceKind};
    use crate::job::Progress;
    use crate::value::Value;
    use crate::vm::RegisterVm;

    #[test]
    fn missing_remainder_is_an_internal_error_and_aborts_cleanly() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut job =
            ScaledDecimalJob::new(Value::Float(1.0_f64.to_bits()), 0, &mut meter).unwrap();
        job.pending = None;
        job.phase = Phase::DoubleRemainder;

        let error = job.step(&mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InternalError);
        assert_eq!(error.message, "scaled decimal remainder is missing");
        job.abort(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn denied_scaling_resumes_without_repeating_completed_transitions() {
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
        let value = vm.register(&program, "value").unwrap();
        let mut job = ScaledDecimalJob::new(value, 2, &mut meter).unwrap();
        let mut denials = 0;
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
            match job.step(&mut meter) {
                Ok(Progress::Done(handle)) => {
                    meter.ledger.set_limits_for_test(root, unlimited);
                    assert_eq!(meter.bigint(handle).unwrap().to_hex(), "13a");
                    meter.release(handle).unwrap();
                    break;
                }
                Ok(Progress::Continue) => resume = false,
                Err(error) => {
                    assert!(
                        matches!(
                            error.resource,
                            Some(ResourceKind::Work | ResourceKind::LiveHeapBytes)
                        ),
                        "unexpected scaling denial: {error:?}; phase={:?}",
                        job.phase
                    );
                    denials += 1;
                    resume = true;
                }
            }
            meter.ledger.set_limits_for_test(root, unlimited);
        }
        assert!(denials > 10);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
