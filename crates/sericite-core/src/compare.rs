use std::cmp::Ordering;

use crate::accounting::{Meter, PrimitiveContext};
use crate::error::Error;
use crate::isa::CompareOp;
use crate::job::{Job, Progress};
use crate::value::Value;

#[derive(Debug, Clone, Copy)]
enum ComparePhase {
    Ready(bool),
    BigInt { index: usize },
}

#[derive(Debug)]
pub struct CompareJob {
    left: Value,
    right: Value,
    op: CompareOp,
    phase: ComparePhase,
    finished: bool,
}

impl CompareJob {
    pub fn new<C: PrimitiveContext>(
        left: Value,
        right: Value,
        op: CompareOp,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let phase = match (left, right) {
            (Value::BigInt(left_handle), Value::BigInt(right_handle)) => {
                let left_value = context.bigint(left_handle)?;
                let right_value = context.bigint(right_handle)?;
                if left_value.negative != right_value.negative {
                    let ordering = if left_value.negative {
                        Ordering::Less
                    } else {
                        Ordering::Greater
                    };
                    ComparePhase::Ready(Self::apply_ordering(op, ordering))
                } else {
                    let width = left_value.limbs.len().max(right_value.limbs.len());
                    if width == 0 {
                        ComparePhase::Ready(Self::apply_ordering(op, Ordering::Equal))
                    } else {
                        ComparePhase::BigInt { index: width }
                    }
                }
            }
            _ if op.is_equality() => {
                let equal = match (left, right) {
                    (Value::None, Value::None) => true,
                    (Value::Bool(left), Value::Bool(right)) => left == right,
                    _ => false,
                };
                ComparePhase::Ready(op.equality(equal))
            }
            _ => {
                return Err(Error::type_error(
                    "ordering is only supported between integers",
                ));
            }
        };
        Ok(Self {
            left,
            right,
            op,
            phase,
            finished: false,
        })
    }

    fn apply_ordering(op: CompareOp, ordering: Ordering) -> bool {
        match op {
            CompareOp::Equal => ordering == Ordering::Equal,
            CompareOp::NotEqual => ordering != Ordering::Equal,
            CompareOp::Less => ordering == Ordering::Less,
            CompareOp::LessEqual => ordering != Ordering::Greater,
            CompareOp::Greater => ordering == Ordering::Greater,
            CompareOp::GreaterEqual => ordering != Ordering::Less,
        }
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<bool>, Error> {
        if self.finished {
            return Err(Error::internal("compare job has already finished"));
        }
        let result = match self.phase {
            ComparePhase::Ready(result) => result,
            ComparePhase::BigInt { index } => {
                context.work(1)?;
                let Value::BigInt(left_handle) = self.left else {
                    return Err(Error::internal("left comparison value is not a bigint"));
                };
                let Value::BigInt(right_handle) = self.right else {
                    return Err(Error::internal("right comparison value is not a bigint"));
                };
                let next_index = index
                    .checked_sub(1)
                    .ok_or_else(|| Error::internal("comparison index underflow"))?;
                let left = context.bigint(left_handle)?;
                let right = context.bigint(right_handle)?;
                let left_limb = left.limbs.get(next_index).copied().unwrap_or(0);
                let right_limb = right.limbs.get(next_index).copied().unwrap_or(0);
                if left_limb == right_limb && next_index != 0 {
                    self.phase = ComparePhase::BigInt { index: next_index };
                    return Ok(Progress::Continue);
                }
                let mut ordering = left_limb.cmp(&right_limb);
                if left.negative && ordering != Ordering::Equal {
                    ordering = ordering.reverse();
                }
                Self::apply_ordering(self.op, ordering)
            }
        };
        self.finished = true;
        Ok(Progress::Done(result))
    }
}

impl Job for CompareJob {
    type Output = bool;

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Self::Output>, Error> {
        self.step_with(meter)
    }
}
