use std::cmp::Ordering;

use crate::accounting::{Meter, PrimitiveContext};
use crate::error::Error;
use crate::isa::CompareOp;
use crate::job::{Job, Progress};
use crate::value::Value;

#[derive(Debug, Clone, Copy)]
enum ComparePhase {
    Ready(bool),
    BigInt {
        index: usize,
    },
    String {
        left_position: usize,
        right_position: usize,
    },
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
            (Value::String(left_handle), Value::String(right_handle)) => {
                let left_empty = context.string(left_handle)?.is_empty();
                let right_empty = context.string(right_handle)?.is_empty();
                if left_empty || right_empty {
                    let ordering = match (left_empty, right_empty) {
                        (true, true) => Ordering::Equal,
                        (true, false) => Ordering::Less,
                        (false, true) => Ordering::Greater,
                        (false, false) => unreachable!(),
                    };
                    ComparePhase::Ready(Self::apply_ordering(op, ordering))
                } else {
                    ComparePhase::String {
                        left_position: 0,
                        right_position: 0,
                    }
                }
            }
            _ if op.is_equality() => {
                let equal = match (left, right) {
                    (Value::None, Value::None) => true,
                    (Value::Bool(left), Value::Bool(right)) => left == right,
                    (Value::Vm(left), Value::Vm(right)) => left == right,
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
            ComparePhase::String {
                left_position,
                right_position,
            } => {
                context.work(1)?;
                let Value::String(left_handle) = self.left else {
                    return Err(Error::internal("left comparison value is not a string"));
                };
                let Value::String(right_handle) = self.right else {
                    return Err(Error::internal("right comparison value is not a string"));
                };
                let left = context.string(left_handle)?;
                let right = context.string(right_handle)?;
                let (left_codepoint, left_width) = left
                    .next_codepoint(left_position)
                    .ok_or_else(|| Error::internal("left string position is invalid"))?;
                let (right_codepoint, right_width) = right
                    .next_codepoint(right_position)
                    .ok_or_else(|| Error::internal("right string position is invalid"))?;
                if left_codepoint != right_codepoint {
                    Self::apply_ordering(self.op, left_codepoint.cmp(&right_codepoint))
                } else {
                    let next_left = left_position + left_width;
                    let next_right = right_position + right_width;
                    let left_end = next_left == left.bytes.len();
                    let right_end = next_right == right.bytes.len();
                    if !left_end && !right_end {
                        self.phase = ComparePhase::String {
                            left_position: next_left,
                            right_position: next_right,
                        };
                        return Ok(Progress::Continue);
                    }
                    let ordering = match (left_end, right_end) {
                        (true, true) => Ordering::Equal,
                        (true, false) => Ordering::Less,
                        (false, true) => Ordering::Greater,
                        (false, false) => unreachable!(),
                    };
                    Self::apply_ordering(self.op, ordering)
                }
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
