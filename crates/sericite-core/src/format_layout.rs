use crate::accounting::Meter;
use crate::error::{Error, ResourceKind};
use crate::format_spec::FormatSpec;
use crate::output::{RenderSink, TextRenderSink};

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct GroupingPlan {
    size: u64,
    byte: u8,
}

impl GroupingPlan {
    fn new(grouping: Option<u8>, size: u64) -> Self {
        Self {
            size,
            byte: grouping.unwrap_or(0),
        }
    }

    fn separators(self, digits: u64) -> u64 {
        if self.size == 0 || digits == 0 {
            0
        } else {
            (digits - 1) / self.size
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct NumericLayout {
    pub fill: u32,
    pub first_padding: u64,
    pub numeric_padding: u64,
    pub right_padding: u64,
    pub numeric_zero: bool,
    grouping: GroupingPlan,
    grouped_digits: u64,
}

impl NumericLayout {
    pub fn new(
        spec: &FormatSpec,
        content_len: u64,
        integer_digits: u64,
        prefix_len: u64,
        has_sign: bool,
        grouping_size: u64,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let grouping = GroupingPlan::new(spec.grouping, grouping_size);
        let other_content = content_len
            .checked_sub(integer_digits)
            .and_then(|len| len.checked_add(prefix_len))
            .and_then(|len| len.checked_add(u64::from(has_sign)))
            .ok_or_else(|| size_error(meter))?;
        let current_len = content_len
            .checked_add(grouping.separators(integer_digits))
            .and_then(|len| len.checked_add(prefix_len))
            .and_then(|len| len.checked_add(u64::from(has_sign)))
            .ok_or_else(|| size_error(meter))?;
        let padding = spec.width.saturating_sub(current_len);
        let zero = spec.zero && !spec.fill_explicit;
        let align = if zero && spec.align.is_none() {
            b'='
        } else {
            spec.align.unwrap_or(b'>')
        };
        let numeric_zero = zero && align == b'=';
        let grouped_digits = if numeric_zero && grouping.size != 0 && integer_digits != 0 {
            minimum_grouped_digits(spec.width, other_content, integer_digits, grouping.size)
                .try_into()
                .map_err(|_| size_error(meter))?
        } else if numeric_zero {
            integer_digits
                .checked_add(padding)
                .ok_or_else(|| size_error(meter))?
        } else {
            integer_digits
        };
        let numeric_padding = if numeric_zero {
            grouped_digits - integer_digits
        } else if align == b'=' {
            padding
        } else {
            0
        };
        let (first_padding, right_padding) = match align {
            b'>' => (padding, 0),
            b'^' => (padding / 2, padding - padding / 2),
            b'=' => (0, 0),
            _ => (0, padding),
        };
        Ok(Self {
            fill: if zero { b'0' as u32 } else { spec.fill },
            first_padding,
            numeric_padding,
            right_padding,
            numeric_zero,
            grouping,
            grouped_digits,
        })
    }

    pub fn grouping_state(&self) -> GroupingState {
        GroupingState {
            plan: self.grouping,
            digits: self.grouped_digits,
            position: 0,
            separator_done: false,
        }
    }
}

fn size_error(meter: &Meter<'_>) -> Error {
    Error::resource(
        ResourceKind::TextCodepoints,
        meter.current_account(),
        "formatted string size limit exceeded",
    )
}

fn minimum_grouped_digits(width: u64, other_content: u64, minimum: u64, group: u64) -> u128 {
    let required = width.saturating_sub(other_content);
    if required <= 1 {
        return u128::from(minimum);
    }
    let group = u128::from(group);
    let digits = 1 + (group * u128::from(required - 1)).div_ceil(group + 1);
    digits.max(u128::from(minimum))
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct GroupingState {
    plan: GroupingPlan,
    digits: u64,
    position: u64,
    separator_done: bool,
}

impl GroupingState {
    pub fn write_separator(
        &mut self,
        sink: &mut TextRenderSink,
        meter: &mut Meter<'_>,
    ) -> Result<bool, Error> {
        if self.separator_done
            || self.plan.size == 0
            || self.position == 0
            || self.position >= self.digits
            || !(self.digits - self.position).is_multiple_of(self.plan.size)
        {
            return Ok(false);
        }
        sink.write(meter, self.plan.byte)?;
        self.separator_done = true;
        Ok(true)
    }

    pub fn digit_done(&mut self) {
        self.position += 1;
        self.separator_done = false;
    }
}

#[cfg(test)]
mod tests {
    use super::minimum_grouped_digits;

    fn rendered_len(digits: u64, group: u64) -> u64 {
        digits + (digits - 1) / group
    }

    #[test]
    fn grouped_digit_formula_uses_the_minimum_digit_count() {
        for group in [3, 4] {
            for minimum in 1..20 {
                for other_content in 0..5 {
                    for width in 0..50 {
                        let digits =
                            minimum_grouped_digits(width, other_content, minimum, group) as u64;
                        assert!(digits >= minimum);
                        if digits > minimum {
                            assert!(other_content + rendered_len(digits - 1, group) < width);
                        }
                        assert!(other_content + rendered_len(digits, group) >= width);
                    }
                }
            }
        }
    }
}
