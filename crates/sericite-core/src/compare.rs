use std::cmp::Ordering;

use crate::accounting::{Meter, PrimitiveContext};
use crate::error::Error;
use crate::heap::Handle;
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
    Mixed {
        index: usize,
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
            (Value::Float(left), Value::Float(right)) => ComparePhase::Ready(Self::float_result(
                op,
                f64::from_bits(left),
                f64::from_bits(right),
            )),
            (Value::BigInt(integer), Value::Float(float)) => {
                Self::mixed_phase(context.bigint(integer)?, float, true, op)
            }
            (Value::Float(float), Value::BigInt(integer)) => {
                Self::mixed_phase(context.bigint(integer)?, float, false, op)
            }
            (Value::String(left_handle), Value::String(right_handle)) => {
                let left_empty = context.string(left_handle)?.is_empty();
                let right_empty = context.string(right_handle)?.is_empty();
                if left_empty || right_empty {
                    let ordering = match (left_empty, right_empty) {
                        (true, true) => Ordering::Equal,
                        (true, false) => Ordering::Less,
                        (false, true) => Ordering::Greater,
                        (false, false) => {
                            return Err(Error::internal("empty string comparison is inconsistent"));
                        }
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
                    (Value::Module(left), Value::Module(right)) => left == right,
                    (Value::Vfs(left), Value::Vfs(right)) => left == right,
                    (Value::Function(left), Value::Function(right)) => left == right,
                    (Value::Schema(left), Value::Schema(right))
                    | (Value::Record(left), Value::Record(right)) => left == right,
                    (Value::List(left), Value::List(right))
                    | (Value::Tuple(left), Value::Tuple(right))
                    | (Value::Dict(left), Value::Dict(right)) => left == right,
                    _ => false,
                };
                ComparePhase::Ready(op.equality(equal))
            }
            _ => {
                return Err(Error::type_error(
                    "ordering is only supported between numbers",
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

    fn float_result(op: CompareOp, left: f64, right: f64) -> bool {
        match op {
            CompareOp::Equal => left == right,
            CompareOp::NotEqual => left != right,
            CompareOp::Less => left < right,
            CompareOp::LessEqual => left <= right,
            CompareOp::Greater => left > right,
            CompareOp::GreaterEqual => left >= right,
        }
    }

    fn reverse_if(ordering: Ordering, reverse: bool) -> Ordering {
        if reverse {
            ordering.reverse()
        } else {
            ordering
        }
    }

    fn mixed_phase(
        integer: &crate::heap::BigInt,
        float_bits: u64,
        integer_left: bool,
        op: CompareOp,
    ) -> ComparePhase {
        let float = crate::float::from_bits(float_bits);
        if float.is_nan() {
            return ComparePhase::Ready(op == CompareOp::NotEqual);
        }
        if float.is_infinite() {
            let ordering = if float.is_sign_positive() {
                Ordering::Less
            } else {
                Ordering::Greater
            };
            return ComparePhase::Ready(Self::apply_ordering(
                op,
                Self::reverse_if(ordering, !integer_left),
            ));
        }
        if integer.is_zero() || float == 0.0 {
            let ordering = if integer.is_zero() && float == 0.0 {
                Ordering::Equal
            } else if integer.is_zero() {
                if float > 0.0 {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            } else if integer.negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
            return ComparePhase::Ready(Self::apply_ordering(
                op,
                Self::reverse_if(ordering, !integer_left),
            ));
        }
        if integer.negative != float.is_sign_negative() {
            let ordering = if integer.negative {
                Ordering::Less
            } else {
                Ordering::Greater
            };
            return ComparePhase::Ready(Self::apply_ordering(
                op,
                Self::reverse_if(ordering, !integer_left),
            ));
        }
        let exponent = ((float_bits & 0x7ff0_0000_0000_0000) >> 52) as i32;
        let mantissa = if exponent == 0 {
            float_bits & 0x000f_ffff_ffff_ffff
        } else {
            (float_bits & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000
        };
        let binary_exponent = if exponent == 0 {
            -1074
        } else {
            exponent - 1023 - 52
        };
        let mantissa_bits = 64 - mantissa.leading_zeros() as i32;
        let float_bits = if binary_exponent >= 0 {
            mantissa_bits + binary_exponent
        } else {
            mantissa_bits.saturating_sub(binary_exponent.unsigned_abs() as i32)
        };
        let integer_bits = integer.bit_length() as i32;
        if integer_bits != float_bits {
            let ordering = Self::reverse_if(
                integer_bits.cmp(&float_bits),
                integer.negative != !integer_left,
            );
            return ComparePhase::Ready(Self::apply_ordering(op, ordering));
        }
        ComparePhase::Mixed {
            index: integer.limbs.len(),
        }
    }

    fn float_limb(mantissa: u64, exponent: i32, index: usize) -> u32 {
        let word = |value: u64, index: usize| {
            if index == 0 {
                value as u32
            } else if index == 1 {
                (value >> 32) as u32
            } else {
                0
            }
        };
        if exponent >= 0 {
            let word_shift = (exponent / 32) as usize;
            let bit_shift = exponent % 32;
            let low = if index >= word_shift {
                let value = word(mantissa, index - word_shift);
                if bit_shift == 0 {
                    value
                } else {
                    value << bit_shift
                }
            } else {
                0
            };
            let high = if bit_shift != 0 && index > word_shift {
                word(mantissa, index - word_shift - 1) >> (32 - bit_shift)
            } else {
                0
            };
            low | high
        } else {
            let shift = exponent.unsigned_abs();
            let word_shift = (shift / 32) as usize;
            let bit_shift = shift % 32;
            let low = word(mantissa, index + word_shift) >> bit_shift;
            let high = if bit_shift == 0 {
                0
            } else {
                word(mantissa, index + word_shift + 1) << (32 - bit_shift)
            };
            low | high
        }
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
            ComparePhase::Mixed { index } => {
                context.work(1)?;
                let (integer_handle, float_bits, integer_left) = match (self.left, self.right) {
                    (Value::BigInt(integer), Value::Float(float)) => (integer, float, true),
                    (Value::Float(float), Value::BigInt(integer)) => (integer, float, false),
                    _ => return Err(Error::internal("mixed comparison values are invalid")),
                };
                let Some(next_index) = index.checked_sub(1) else {
                    return Err(Error::internal("mixed comparison index underflow"));
                };
                let integer = context.bigint(integer_handle)?;
                let exponent = ((float_bits & 0x7ff0_0000_0000_0000) >> 52) as i32;
                let mantissa = if exponent == 0 {
                    float_bits & 0x000f_ffff_ffff_ffff
                } else {
                    (float_bits & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000
                };
                let binary_exponent = if exponent == 0 {
                    -1074
                } else {
                    exponent - 1023 - 52
                };
                let integer_limb = integer.limbs.get(next_index).copied().unwrap_or(0);
                let float_limb = Self::float_limb(mantissa, binary_exponent, next_index);
                if integer_limb != float_limb {
                    let ordering = Self::reverse_if(
                        integer_limb.cmp(&float_limb),
                        integer.negative != !integer_left,
                    );
                    Self::apply_ordering(self.op, ordering)
                } else if next_index != 0 {
                    self.phase = ComparePhase::Mixed { index: next_index };
                    return Ok(Progress::Continue);
                } else {
                    let fraction = if binary_exponent >= 0 {
                        false
                    } else {
                        let shift = binary_exponent.unsigned_abs();
                        shift < 64 && mantissa & (1_u64 << shift).wrapping_sub(1) != 0
                            || shift >= 64
                    };
                    let mut ordering = if fraction {
                        Ordering::Less
                    } else {
                        Ordering::Equal
                    };
                    if integer.negative != !integer_left {
                        ordering = ordering.reverse();
                    }
                    Self::apply_ordering(self.op, ordering)
                }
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
                        (false, false) => {
                            return Err(Error::internal(
                                "string comparison positions are inconsistent",
                            ));
                        }
                    };
                    Self::apply_ordering(self.op, ordering)
                }
            }
        };
        self.finished = true;
        Ok(Progress::Done(result))
    }
}

impl crate::trace::Trace for CompareJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.left.trace_handles(visitor);
        self.right.trace_handles(visitor);
    }
}

impl Job for CompareJob {
    type Output = bool;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}
