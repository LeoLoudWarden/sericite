use crate::accounting::Meter;
use crate::arithmetic::{BigIntAddJob, BigIntDivModJob, BigIntNegateJob};
use crate::error::{Error, ResourceKind};
use crate::heap::{BigInt, Handle};
use crate::job::{Job, Progress};
use crate::metered::{CreatedObjects, MeteredVec};
use crate::trace::Trace;
use crate::value::{SequenceKind, Value};

#[derive(Debug)]
enum RangePhase {
    Distance(BigIntAddJob),
    NegateStep {
        distance: Handle,
        job: BigIntNegateJob,
    },
    Divide {
        distance: Handle,
        step: Handle,
        release_step: bool,
        job: BigIntDivModJob,
    },
    Generate,
}

#[derive(Debug)]
pub struct RangeJob {
    start: Handle,
    step: Handle,
    defaults: [Option<Handle>; 2],
    phase: RangePhase,
    output: Option<Handle>,
    length: usize,
    position: usize,
    current: Handle,
    addition: Option<BigIntAddJob>,
    created: MeteredVec<Handle>,
    finished: bool,
}

impl RangeJob {
    pub fn new(
        start: Option<Handle>,
        stop: Handle,
        step: Option<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let mut defaults = [None, None];
        let result = (|| {
            let start = match start {
                Some(start) => start,
                None => {
                    let value = meter.allocate_bigint(0)?;
                    defaults[0] = Some(value);
                    value
                }
            };
            let step = match step {
                Some(step) => step,
                None => {
                    let value = meter.allocate_bigint(1)?;
                    meter.bigint_mut(value)?.limbs.push(1);
                    defaults[1] = Some(value);
                    value
                }
            };
            let (distance_left, distance_right) = if meter.bigint(step)?.is_negative() {
                (start, stop)
            } else {
                (stop, start)
            };
            Ok(Self {
                start,
                step,
                phase: RangePhase::Distance(BigIntAddJob::subtract(
                    distance_left,
                    distance_right,
                    meter,
                )?),
                defaults,
                output: None,
                length: 0,
                position: 0,
                current: start,
                addition: None,
                created: MeteredVec::default(),
                finished: false,
            })
        })();
        if result.is_err() {
            for handle in defaults.into_iter().flatten() {
                let _ = meter.release(handle);
            }
        }
        result
    }

    fn sequence_length_overflow(meter: &Meter<'_>) -> Error {
        Error::resource(
            ResourceKind::SequenceLength,
            meter.current_account(),
            "sequence length limit exceeded",
        )
    }

    fn length(quotient: &BigInt, remainder: &BigInt, meter: &Meter<'_>) -> Result<usize, Error> {
        if quotient.bit_length() > 64 {
            return Err(Self::sequence_length_overflow(meter));
        }
        let mut length = quotient
            .limbs
            .iter()
            .rev()
            .fold(0_u64, |value, limb| (value << 32) | u64::from(*limb));
        if !remainder.is_zero() {
            length = length
                .checked_add(1)
                .ok_or_else(|| Self::sequence_length_overflow(meter))?;
        }
        meter.check_sequence_length(length)?;
        usize::try_from(length).map_err(|_| Self::sequence_length_overflow(meter))
    }

    fn begin_generate(&mut self, length: usize, meter: &mut Meter<'_>) -> Result<(), Error> {
        let output = meter.allocate_sequence(SequenceKind::List, length)?;
        let created = match MeteredVec::with_capacity(length, meter) {
            Ok(created) => created,
            Err(error) => {
                meter.release(output)?;
                return Err(error);
            }
        };
        self.output = Some(output);
        self.created = created;
        self.length = length;
        self.position = 0;
        self.current = self.start;
        let previous = std::mem::replace(&mut self.phase, RangePhase::Generate);
        match previous {
            RangePhase::Distance(job) => job.abort(meter),
            RangePhase::Divide {
                distance,
                step,
                release_step,
                job,
            } => {
                let result = job.abort(meter).and(meter.release(distance));
                if release_step {
                    result.and(meter.release(step))
                } else {
                    result
                }
            }
            _ => Err(Error::internal("range length phase is invalid")),
        }
    }

    fn release_defaults(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let mut result = Ok(());
        for handle in &mut self.defaults {
            if let Some(handle) = handle.take() {
                result = result.and(meter.release(handle));
            }
        }
        result
    }

    pub(crate) fn created_len(&self) -> usize {
        self.created.len()
    }

    pub fn take_created(&mut self) -> Option<CreatedObjects> {
        if self.created.is_empty() && !self.created.has_receipt() {
            return None;
        }
        let (handles, receipt) = std::mem::take(&mut self.created).into_parts();
        Some(CreatedObjects { handles, receipt })
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let mut result = self.release_defaults(meter);
        result = result.and(match self.phase {
            RangePhase::Distance(job) => job.abort(meter),
            RangePhase::NegateStep { distance, job } => {
                job.abort(meter).and(meter.release(distance))
            }
            RangePhase::Divide {
                distance,
                step,
                release_step,
                job,
            } => {
                let result = job.abort(meter).and(meter.release(distance));
                if release_step {
                    result.and(meter.release(step))
                } else {
                    result
                }
            }
            RangePhase::Generate => Ok(()),
        });
        if let Some(addition) = self.addition.take() {
            result = result.and(addition.abort(meter));
        }
        if let Some(output) = self.output.take() {
            result = result.and(meter.release(output));
        }
        let (handles, receipt) = std::mem::take(&mut self.created).into_parts();
        for handle in handles {
            result = result.and(meter.release(handle));
        }
        if let Some(receipt) = receipt {
            meter.release_scratch(receipt);
        }
        result
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("range job has already finished"));
        }
        match &mut self.phase {
            RangePhase::Distance(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(distance) => {
                    let value = meter.bigint(distance)?;
                    if value.is_zero() || value.is_negative() {
                        self.begin_generate(0, meter)?;
                        return Ok(Progress::Continue);
                    }
                    if meter.bigint(self.step)?.is_negative() {
                        let job = BigIntNegateJob::new(self.step, meter)?;
                        self.phase = RangePhase::NegateStep { distance, job };
                    } else {
                        let job = BigIntDivModJob::with_remainder(distance, self.step, meter)?;
                        self.phase = RangePhase::Divide {
                            distance,
                            step: self.step,
                            release_step: false,
                            job,
                        };
                    }
                    Ok(Progress::Continue)
                }
            },
            RangePhase::NegateStep { distance, job } => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(step) => {
                    let job = BigIntDivModJob::with_remainder(*distance, step, meter)?;
                    self.phase = RangePhase::Divide {
                        distance: *distance,
                        step,
                        release_step: true,
                        job,
                    };
                    Ok(Progress::Continue)
                }
            },
            RangePhase::Divide { job, .. } => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(quotient) => {
                    let length = {
                        let quotient = meter.bigint(quotient)?;
                        let remainder = meter.bigint(job.remainder())?;
                        Self::length(quotient, remainder, meter)?
                    };
                    self.begin_generate(length, meter)?;
                    Ok(Progress::Continue)
                }
            },
            RangePhase::Generate => {
                let output = self
                    .output
                    .ok_or_else(|| Error::internal("range output is missing"))?;
                if self.position == self.length {
                    self.release_defaults(meter)?;
                    self.finished = true;
                    return Ok(Progress::Done(Value::List(output)));
                }
                if self.position == 0 {
                    meter.work(1)?;
                    if let Some(start) = self.defaults[0] {
                        self.created.push(start, meter)?;
                        self.defaults[0] = None;
                    }
                    meter
                        .sequence_mut(output)?
                        .elements
                        .push(Value::BigInt(self.start));
                    self.position = 1;
                    return Ok(Progress::Continue);
                }
                if self.addition.is_none() {
                    self.addition = Some(BigIntAddJob::new(self.current, self.step, meter)?);
                    return Ok(Progress::Continue);
                }
                let addition = self
                    .addition
                    .as_mut()
                    .ok_or_else(|| Error::internal("range addition job is missing"))?;
                match addition.step(meter)? {
                    Progress::Continue => Ok(Progress::Continue),
                    Progress::Done(next) => {
                        meter.work(1)?;
                        self.created.push(next, meter)?;
                        self.addition = None;
                        meter
                            .sequence_mut(output)?
                            .elements
                            .push(Value::BigInt(next));
                        self.current = next;
                        self.position += 1;
                        Ok(Progress::Continue)
                    }
                }
            }
        }
    }

    pub fn trace(&self, visitor: &mut dyn FnMut(Handle)) {
        self.start.trace_handles(visitor);
        self.step.trace_handles(visitor);
        for handle in self.defaults.iter().flatten() {
            handle.trace_handles(visitor);
        }
        match &self.phase {
            RangePhase::Distance(job) => job.trace_handles(visitor),
            RangePhase::NegateStep { distance, job } => {
                distance.trace_handles(visitor);
                job.trace_handles(visitor);
            }
            RangePhase::Divide {
                distance,
                step,
                release_step,
                job,
            } => {
                distance.trace_handles(visitor);
                if *release_step {
                    step.trace_handles(visitor);
                }
                job.trace_handles(visitor);
            }
            RangePhase::Generate => {}
        }
        self.output.trace_handles(visitor);
        self.current.trace_handles(visitor);
        self.addition.trace_handles(visitor);
        for handle in self.created.iter() {
            handle.trace_handles(visitor);
        }
    }
}

impl Trace for RangeJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.trace(visitor);
    }
}

#[cfg(test)]
mod tests {
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::ResourceKind;
    use crate::job::Progress;
    use crate::vm::RegisterVm;

    #[test]
    fn range_resumes_after_repeated_work_denials_without_retiring_early() {
        let limits = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let source = "values = range(10, 0, -2)\nprint(values)\n";
        let mut kernel = Kernel::new(limits);
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        let mut denials = 0;
        let mut finished = false;
        for _ in 0..1000 {
            let used = meter.account_work(root).unwrap();
            meter.ledger.set_limits_for_test(
                root,
                ResourceLimits {
                    max_work: Some(used),
                    ..limits
                },
            );
            let retired = vm.instructions_retired();
            let result = vm.step(&program, &mut meter);
            meter.ledger.set_limits_for_test(root, limits);
            match result {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(())) => {
                    finished = true;
                    break;
                }
                Err(error) => {
                    assert_eq!(error.resource, Some(ResourceKind::Work));
                    assert_eq!(vm.instructions_retired(), retired);
                    denials += 1;
                }
            }
            if vm.step(&program, &mut meter).unwrap() == Progress::Done(()) {
                finished = true;
                break;
            }
        }
        assert!(
            finished,
            "denials={denials}, work={}",
            meter.account_work(root).unwrap()
        );
        assert!(denials > 10);
        assert_eq!(
            String::from_utf8(vm.stdout().bytes()).unwrap(),
            "[10, 8, 6, 4, 2]\n"
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
