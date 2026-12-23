use crate::accounting::Meter;
use crate::decimal::{DecimalRenderJob, DecimalText};
use crate::error::{Error, ResourceKind};
use crate::float::{is_infinite, is_nan, is_negative, is_zero};
use crate::float_exponent::FloatExponentJob;
use crate::float_render::{FloatRenderJob, FloatText};
use crate::format_layout::{GroupingState, NumericLayout};
use crate::format_spec::FormatSpec;
use crate::heap::Handle;
use crate::job::Progress;
use crate::metered::MeteredVec;
use crate::output::{RenderSink, TextRenderSink};
use crate::scaled_decimal::ScaledDecimalJob;
use crate::trace::Trace;
use crate::value::Value;

#[derive(Debug)]
enum SourceJob {
    Float(Box<FloatRenderJob>),
    Decimal(DecimalRenderJob),
}

#[derive(Debug)]
enum SourceText {
    Float(FloatText),
    Decimal(DecimalText),
}

impl SourceText {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Float(text) => text.as_bytes(),
            Self::Decimal(_) => &[],
        }
    }

    fn dispose(self, meter: &mut Meter<'_>) {
        match self {
            Self::Float(text) => text.dispose(meter),
            Self::Decimal(text) => text.dispose(meter),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Source,
    Exponent,
    Scale,
    Digits,
    Build,
    FirstPad,
    Sign,
    NumericPad,
    Content,
    LastPad,
    Done,
}

#[derive(Debug)]
pub struct FloatFormatJob {
    value: Value,
    spec: FormatSpec,
    sink: TextRenderSink,
    source: Option<SourceJob>,
    exponent_job: Option<FloatExponentJob>,
    scale_job: Option<ScaledDecimalJob>,
    digits_job: Option<DecimalRenderJob>,
    source_text: Option<SourceText>,
    text: Option<DecimalText>,
    rounded: Option<Handle>,
    content: MeteredVec<u8>,
    phase: Phase,
    scale: i64,
    significant: usize,
    exponent: i32,
    build_position: usize,
    exponent_position: usize,
    integer_count: usize,
    default_has_point: bool,
    default_integer_done: bool,
    grouping: GroupingState,
    numeric_zero: bool,
    special: Option<&'static [u8]>,
    sign: Option<u8>,
    sign_done: bool,
    fill: u32,
    padding_remaining: u64,
    numeric_padding: u64,
    right_padding: u64,
    content_position: usize,
    finished: bool,
}

impl FloatFormatJob {
    pub fn new(value: Value, spec: FormatSpec, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let sink = TextRenderSink::new(meter)?;
        Self::with_sink(value, spec, sink, meter)
    }

    pub(crate) fn with_sink(
        value: Value,
        spec: FormatSpec,
        sink: TextRenderSink,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let negative = match value {
            Value::Float(bits) => is_negative(bits) && !(spec.negative_zero && is_zero(bits)),
            Value::BigInt(handle) => meter.bigint(handle)?.negative,
            _ => return Err(Error::internal("float format requires a numeric value")),
        };
        let sign = spec.rendered_sign(negative);
        let presentation = spec.presentation;
        let special = match value {
            Value::Float(bits) if is_nan(bits) || is_infinite(bits) => {
                let nan = is_nan(bits);
                Some(match (nan, presentation.is_ascii_uppercase()) {
                    (true, true) => b"NAN" as &'static [u8],
                    (true, false) => b"nan" as &'static [u8],
                    (false, true) => b"INF" as &'static [u8],
                    (false, false) => b"inf" as &'static [u8],
                })
            }
            _ => None,
        };
        let default_shortest = presentation == 0 && spec.precision.is_none();
        let needs_source =
            default_shortest || matches!(presentation, 0 | b'g' | b'G' | b'e' | b'E');
        let source = if special.is_some() || !needs_source {
            None
        } else if default_shortest {
            let bits = value
                .as_float()
                .ok_or_else(|| Error::internal("shortest float source is missing"))?;
            Some(SourceJob::Float(Box::new(FloatRenderJob::new(
                bits, meter,
            )?)))
        } else {
            match value {
                Value::Float(bits) => Some(SourceJob::Float(Box::new(FloatRenderJob::new(
                    bits, meter,
                )?))),
                Value::BigInt(handle) => {
                    Some(SourceJob::Decimal(DecimalRenderJob::new(handle, meter)?))
                }
                _ => return Err(Error::internal("float format source is invalid")),
            }
        };
        let mut result = Self {
            value,
            spec,
            sink,
            source,
            exponent_job: None,
            scale_job: None,
            digits_job: None,
            source_text: None,
            text: None,
            rounded: None,
            content: MeteredVec::default(),
            phase: if special.is_some() {
                Phase::Build
            } else if needs_source {
                Phase::Source
            } else {
                Phase::Scale
            },
            scale: 0,
            significant: 0,
            exponent: 0,
            build_position: 0,
            exponent_position: 0,
            integer_count: 0,
            default_has_point: false,
            default_integer_done: false,
            grouping: GroupingState::default(),
            numeric_zero: false,
            special,
            sign,
            sign_done: false,
            fill: b' ' as u32,
            padding_remaining: 0,
            numeric_padding: 0,
            right_padding: 0,
            content_position: 0,
            finished: false,
        };
        if special.is_none() && !needs_source {
            let precision = result.precision();
            let scale = i128::from(precision)
                + if result.spec.presentation == b'%' {
                    2
                } else {
                    0
                };
            if let Err(error) = result.start_scale(scale, meter) {
                result.abort(meter)?;
                return Err(error);
            }
        }
        Ok(result)
    }

    fn precision(&self) -> i64 {
        self.spec.precision.unwrap_or(6).min(i64::MAX as u64) as i64
    }

    fn scale_to_i64(&self, value: i128, meter: &Meter<'_>) -> Result<i64, Error> {
        i64::try_from(value).map_err(|_| {
            Error::resource(
                ResourceKind::TextCodepoints,
                meter.current_account(),
                "formatted string size limit exceeded",
            )
        })
    }

    fn start_scale(&mut self, scale: i128, meter: &mut Meter<'_>) -> Result<(), Error> {
        let scale = self.scale_to_i64(scale, meter)?;
        self.scale = scale;
        self.phase = Phase::Scale;
        self.scale_job = Some(ScaledDecimalJob::new(self.value, scale, meter)?);
        Ok(())
    }

    fn start_digits(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.phase = Phase::Digits;
        let rounded = self
            .rounded
            .ok_or_else(|| Error::internal("rounded decimal value is missing"))?;
        self.digits_job = Some(DecimalRenderJob::new(rounded, meter)?);
        Ok(())
    }

    fn text(&self) -> Result<&DecimalText, Error> {
        self.text
            .as_ref()
            .ok_or_else(|| Error::internal("float format decimal text is missing"))
    }

    fn decimal_digits(&self) -> Result<usize, Error> {
        let text = self.text()?;
        let high = text
            .chunks
            .last()
            .copied()
            .ok_or_else(|| Error::internal("float format decimal text is empty"))?;
        let mut digits = 1;
        let mut divisor = 10;
        while high >= divisor && digits < 9 {
            digits += 1;
            divisor *= 10;
        }
        Ok((text.chunks.len() - 1) * 9 + digits)
    }

    fn decimal_digit(&self, position: usize) -> Result<u8, Error> {
        let text = self.text()?;
        let high_digits = self.decimal_digits()? - (text.chunks.len() - 1) * 9;
        if position < high_digits {
            let value = text.chunks[text.chunks.len() - 1];
            let mut divisor = 1;
            for _ in 0..high_digits - position - 1 {
                divisor *= 10;
            }
            return Ok(((value / divisor) % 10) as u8);
        }
        let position = position - high_digits;
        let chunk = text.chunks.len() - 2 - position / 9;
        let within = position % 9;
        let mut divisor = 1;
        for _ in 0..8 - within {
            divisor *= 10;
        }
        Ok(((text.chunks[chunk] / divisor) % 10) as u8)
    }

    fn push(&mut self, byte: u8, meter: &mut Meter<'_>) -> Result<(), Error> {
        meter.work(1)?;
        self.content.push(byte, meter)
    }

    fn push_build(&mut self, byte: u8, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.push(byte, meter)?;
        self.build_position += 1;
        Ok(())
    }

    fn push_exponent(&mut self, byte: u8, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.push(byte, meter)?;
        self.exponent_position += 1;
        Ok(())
    }

    fn float_exponent(text: &[u8]) -> i32 {
        let text = if text.first() == Some(&b'-') {
            &text[1..]
        } else {
            text
        };
        if let Some(index) = text.iter().position(|byte| matches!(byte, b'e' | b'E')) {
            let mut exponent = 0_i32;
            let mut negative = false;
            for &byte in &text[index + 1..] {
                match byte {
                    b'-' => negative = true,
                    b'+' => {}
                    _ => exponent = exponent * 10 + i32::from(byte - b'0'),
                }
            }
            return if negative { -exponent } else { exponent };
        }
        let point = text
            .iter()
            .position(|byte| *byte == b'.')
            .unwrap_or(text.len());
        if text[..point].iter().any(|byte| *byte != b'0') {
            return point as i32 - 1;
        }
        for (index, byte) in text.iter().enumerate().skip(point + 1) {
            if *byte != b'0' {
                return -(index as i32 - point as i32);
            }
        }
        0
    }

    fn start_significant_scale(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if matches!(self.spec.presentation, b'e' | b'E') {
            let precision = self.precision();
            self.significant = precision as usize + 1;
        } else {
            let significant = self.spec.precision.unwrap_or(6).max(1) as i128;
            self.significant = significant as usize;
        }
        self.start_scale(self.significant as i128 - 1 - self.exponent as i128, meter)
    }

    fn source_done(&mut self, text: SourceText, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.spec.presentation == 0 && self.spec.precision.is_none() {
            self.build_position = usize::from(text.bytes().first() == Some(&b'-'));
            self.source_text = Some(text);
            self.phase = Phase::Build;
            return Ok(());
        }
        match &text {
            SourceText::Float(text) => {
                let bits = self
                    .value
                    .as_float()
                    .ok_or_else(|| Error::internal("float exponent source is missing"))?;
                if !is_zero(bits) {
                    let candidate = Self::float_exponent(text.as_bytes());
                    self.exponent_job = Some(FloatExponentJob::new(bits, candidate));
                    self.phase = Phase::Exponent;
                } else {
                    self.exponent = 0;
                }
            }
            SourceText::Decimal(text) => {
                let high = text.chunks[text.chunks.len() - 1];
                let mut digits = 1;
                let mut divisor = 10;
                while high >= divisor && digits < 9 {
                    digits += 1;
                    divisor *= 10;
                }
                self.exponent = ((text.chunks.len() - 1) * 9 + digits) as i32 - 1;
            }
        }
        text.dispose(meter);
        if self.exponent_job.is_some() {
            return Ok(());
        }
        self.start_significant_scale(meter)
    }

    fn scale_done(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.start_digits(meter)
    }

    fn build_special(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        let bytes = self
            .special
            .ok_or_else(|| Error::internal("special float text is missing"))?;
        if self.build_position < bytes.len() {
            let byte = bytes[self.build_position];
            self.push_build(byte, meter)?;
            return Ok(false);
        }
        if self.spec.presentation == b'%' && self.build_position == bytes.len() {
            self.push(b'%', meter)?;
            self.build_position += 1;
            return Ok(false);
        }
        Ok(true)
    }

    fn build_default(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        let text = self
            .source_text
            .as_ref()
            .ok_or_else(|| Error::internal("shortest float text is missing"))?
            .bytes();
        if self.build_position < text.len() {
            let byte = text[self.build_position];
            if matches!(byte, b'e' | b'E') && self.spec.alternate && !self.default_has_point {
                self.push(b'.', meter)?;
                self.default_has_point = true;
                return Ok(false);
            }
            let integer = !self.default_integer_done && !matches!(byte, b'.' | b'e' | b'E');
            self.push_build(byte, meter)?;
            if matches!(byte, b'.' | b'e' | b'E') {
                self.default_integer_done = true;
            }
            if byte == b'.' {
                self.default_has_point = true;
            }
            if integer {
                self.integer_count += 1;
            }
            return Ok(false);
        }
        if self.spec.alternate && !self.default_has_point {
            self.push(b'.', meter)?;
            self.default_has_point = true;
            return Ok(false);
        }
        Ok(true)
    }

    fn build_fixed(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        let precision = self.precision() as usize;
        let digits = self.decimal_digits()?;
        let scale = precision;
        let integer_count = digits.saturating_sub(scale).max(1);
        self.integer_count = integer_count;
        let point = precision > 0 || self.spec.alternate;
        let fraction_end = integer_count + usize::from(point) + precision;
        if self.build_position < integer_count {
            let digit = if digits > scale {
                self.decimal_digit(self.build_position)?
            } else {
                0
            };
            self.push_build(b'0' + digit, meter)?;
            return Ok(false);
        }
        if self.build_position == integer_count && point {
            self.push_build(b'.', meter)?;
            return Ok(false);
        }
        if self.build_position < fraction_end {
            let fraction = self.build_position - integer_count - usize::from(point);
            let leading = scale.saturating_sub(digits);
            let source = digits.saturating_sub(scale);
            let digit = if fraction < leading {
                0
            } else {
                self.decimal_digit(source + fraction - leading)?
            };
            self.push_build(b'0' + digit, meter)?;
            return Ok(false);
        }
        if self.spec.presentation == b'%' && self.build_position == fraction_end {
            self.push_build(b'%', meter)?;
            return Ok(false);
        }
        Ok(true)
    }

    fn build_general_fixed(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        let point = self.exponent + 1;
        let integer_count = point.max(1) as usize;
        self.integer_count = integer_count;
        let leading = if point < 0 { -point as usize } else { 0 };
        let fraction_count = leading + self.significant.saturating_sub(point.max(0) as usize);
        let has_point = fraction_count > 0 || self.spec.alternate;
        let fraction_end = integer_count + usize::from(has_point) + fraction_count;
        if self.build_position < integer_count {
            let digit = if point > 0 && self.build_position < self.significant {
                self.decimal_digit(self.build_position)?
            } else {
                0
            };
            self.push_build(b'0' + digit, meter)?;
            return Ok(false);
        }
        if self.build_position == integer_count && has_point {
            self.push_build(b'.', meter)?;
            return Ok(false);
        }
        if self.build_position < fraction_end {
            let fraction = self.build_position - integer_count - usize::from(has_point);
            let digit = if fraction < leading {
                0
            } else {
                let position = point.max(0) as usize + fraction - leading;
                if position < self.decimal_digits()? {
                    self.decimal_digit(position)?
                } else {
                    0
                }
            };
            self.push_build(b'0' + digit, meter)?;
            return Ok(false);
        }
        self.trim_general(has_point, meter)?;
        Ok(true)
    }

    fn trim_general(&mut self, has_point: bool, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.spec.alternate || !has_point {
            return Ok(());
        }
        while self.content.as_slice().last() == Some(&b'0') {
            meter.work(1)?;
            self.content.pop();
        }
        if self.content.as_slice().last() == Some(&b'.') {
            meter.work(1)?;
            self.content.pop();
        }
        Ok(())
    }

    fn build_scientific(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        self.integer_count = 1;
        let count = if self.spec.presentation == b'e' || self.spec.presentation == b'E' {
            self.precision() as usize + 1
        } else {
            self.significant
        };
        let mantissa_end = 1 + usize::from(count > 1 || self.spec.alternate) + count - 1;
        if self.build_position < mantissa_end {
            if self.build_position == 1 {
                self.push_build(b'.', meter)?;
                return Ok(false);
            }
            let position = self.build_position.saturating_sub(1);
            let digit = if position < self.decimal_digits()? {
                self.decimal_digit(position)?
            } else {
                0
            };
            self.push_build(b'0' + digit, meter)?;
            return Ok(false);
        }
        if self.exponent_position == 0
            && (matches!(self.spec.presentation, b'g' | b'G') || self.spec.presentation == 0)
        {
            self.trim_general(count > 1 || self.spec.alternate, meter)?;
        }
        let absolute = self.exponent.unsigned_abs();
        let exponent_digits = absolute
            .checked_ilog10()
            .map_or(2, |digits| digits + 1)
            .max(2) as usize;
        let exponent_len = 2 + exponent_digits;
        if self.exponent_position == 0 {
            let marker = if self.spec.presentation.is_ascii_uppercase() {
                b'E'
            } else {
                b'e'
            };
            self.push_exponent(marker, meter)?;
            return Ok(false);
        }
        if self.exponent_position == 1 {
            self.push_exponent(if self.exponent < 0 { b'-' } else { b'+' }, meter)?;
            return Ok(false);
        }
        if self.exponent_position < exponent_len {
            let index = self.exponent_position - 2;
            let mut divisor = 1_u32;
            for _ in 0..exponent_digits - index - 1 {
                divisor *= 10;
            }
            self.push_exponent(b'0' + ((absolute / divisor) % 10) as u8, meter)?;
            return Ok(false);
        }
        Ok(true)
    }

    fn finish_build(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let grouping_size = if self.special.is_none() && self.spec.grouping.is_some() {
            3
        } else {
            0
        };
        let layout = NumericLayout::new(
            &self.spec,
            self.content.len() as u64,
            self.integer_count as u64,
            0,
            self.sign.is_some(),
            grouping_size,
            meter,
        )?;
        self.grouping = layout.grouping_state();
        self.numeric_zero = layout.numeric_zero;
        self.fill = layout.fill;
        self.padding_remaining = layout.first_padding;
        self.numeric_padding = layout.numeric_padding;
        self.right_padding = layout.right_padding;
        self.phase = Phase::FirstPad;
        Ok(())
    }

    fn write_fill(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let character = char::from_u32(self.fill)
            .ok_or_else(|| Error::internal("float fill is not a Unicode scalar"))?;
        let mut encoded = [0_u8; 4];
        for &byte in character.encode_utf8(&mut encoded).as_bytes() {
            self.sink.write(meter, byte)?;
        }
        self.padding_remaining -= 1;
        Ok(())
    }

    fn write_numeric_zero(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.grouping.write_separator(&mut self.sink, meter)? {
            return Ok(());
        }
        self.sink.write(meter, b'0')?;
        self.grouping.digit_done();
        self.padding_remaining -= 1;
        Ok(())
    }

    fn release_text(&mut self, meter: &mut Meter<'_>) {
        if let Some(text) = self.text.take() {
            text.dispose(meter);
        }
        if let Some(text) = self.source_text.take() {
            text.dispose(meter);
        }
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.source.take() {
            match job {
                SourceJob::Float(job) => job.abort(meter)?,
                SourceJob::Decimal(job) => job.abort(meter)?,
            }
        }
        if let Some(job) = self.exponent_job.take() {
            job.abort(meter)?;
        }
        if let Some(job) = self.scale_job.take() {
            job.abort(meter)?;
        }
        if let Some(job) = self.digits_job.take() {
            job.abort(meter)?;
        }
        if let Some(rounded) = self.rounded.take() {
            meter.release(rounded)?;
        }
        self.release_text(meter);
        self.content.release(meter);
        self.sink.abort(meter)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("float format job has already finished"));
        }
        match self.phase {
            Phase::Source => {
                if let Some(source) = &mut self.source {
                    let progress = match source {
                        SourceJob::Float(job) => match job.step_with(meter)? {
                            Progress::Continue => return Ok(Progress::Continue),
                            Progress::Done(text) => SourceText::Float(text),
                        },
                        SourceJob::Decimal(job) => match job.step_with(meter)? {
                            Progress::Continue => return Ok(Progress::Continue),
                            Progress::Done(text) => SourceText::Decimal(text),
                        },
                    };
                    self.source = None;
                    self.source_done(progress, meter)?;
                    return Ok(Progress::Continue);
                }
                let precision = self.precision();
                self.start_scale(precision.into(), meter)?;
                Ok(Progress::Continue)
            }
            Phase::Exponent => {
                if let Some(job) = &mut self.exponent_job {
                    if let Progress::Done(exponent) = job.step(meter)? {
                        self.exponent_job = None;
                        self.exponent = exponent;
                    }
                    return Ok(Progress::Continue);
                }
                self.start_significant_scale(meter)?;
                Ok(Progress::Continue)
            }
            Phase::Scale => {
                if self.scale_job.is_none() {
                    self.start_scale(self.scale.into(), meter)?;
                    return Ok(Progress::Continue);
                }
                let job = self
                    .scale_job
                    .as_mut()
                    .ok_or_else(|| Error::internal("float scale job is missing"))?;
                if let Progress::Done(handle) = job.step(meter)? {
                    self.scale_job = None;
                    self.rounded = Some(handle);
                    self.scale_done(meter)?;
                }
                Ok(Progress::Continue)
            }
            Phase::Digits => {
                if self.digits_job.is_none() {
                    self.start_digits(meter)?;
                    return Ok(Progress::Continue);
                }
                let job = self
                    .digits_job
                    .as_mut()
                    .ok_or_else(|| Error::internal("decimal digits job is missing"))?;
                if let Progress::Done(text) = job.step_with(meter)? {
                    self.digits_job = None;
                    self.text = Some(text);
                    let digits = self.decimal_digits()?;
                    if matches!(self.spec.presentation, b'g' | b'G' | b'e' | b'E' | 0)
                        && digits > self.significant
                    {
                        self.exponent += 1;
                    }
                    if self.spec.negative_zero && self.sign == Some(b'-') {
                        let rounded = self
                            .rounded
                            .ok_or_else(|| Error::internal("rounded decimal value is missing"))?;
                        if meter.bigint(rounded)?.is_zero() {
                            self.sign = self.spec.rendered_sign(false);
                        }
                    }
                    if let Some(rounded) = self.rounded.take() {
                        meter.release(rounded)?;
                    }
                    self.phase = Phase::Build;
                }
                Ok(Progress::Continue)
            }
            Phase::Build => {
                let complete = if self.special.is_some() {
                    self.build_special(meter)?
                } else if self.source_text.is_some() {
                    self.build_default(meter)?
                } else if matches!(self.spec.presentation, b'f' | b'F' | b'%') {
                    self.build_fixed(meter)?
                } else if matches!(self.spec.presentation, b'g' | b'G')
                    || self.spec.presentation == 0
                {
                    if -4 <= self.exponent && self.exponent < self.significant as i32 {
                        self.build_general_fixed(meter)?
                    } else {
                        self.build_scientific(meter)?
                    }
                } else {
                    if self.decimal_digits()? == 1 && self.text()?.chunks == [0] {
                        self.exponent = 0;
                    }
                    self.build_scientific(meter)?
                };
                if complete {
                    self.finish_build(meter)?;
                }
                Ok(Progress::Continue)
            }
            Phase::FirstPad | Phase::LastPad => {
                if self.padding_remaining == 0 {
                    self.phase = if self.phase == Phase::FirstPad {
                        Phase::Sign
                    } else {
                        Phase::Done
                    };
                    return Ok(Progress::Continue);
                }
                self.write_fill(meter)?;
                Ok(Progress::Continue)
            }
            Phase::NumericPad => {
                if self.padding_remaining == 0 {
                    self.phase = Phase::Content;
                    return Ok(Progress::Continue);
                }
                if self.numeric_zero {
                    self.write_numeric_zero(meter)?;
                } else {
                    self.write_fill(meter)?;
                }
                Ok(Progress::Continue)
            }
            Phase::Sign => {
                if let Some(sign) = self.sign.filter(|_| !self.sign_done) {
                    self.sink.write(meter, sign)?;
                    self.sign_done = true;
                    return Ok(Progress::Continue);
                }
                self.padding_remaining = self.numeric_padding;
                self.phase = Phase::NumericPad;
                Ok(Progress::Continue)
            }
            Phase::Content => {
                if self.content_position < self.content.len() {
                    if self.content_position < self.integer_count
                        && self.grouping.write_separator(&mut self.sink, meter)?
                    {
                        return Ok(Progress::Continue);
                    }
                    let byte = self.content.as_slice()[self.content_position];
                    self.sink.write(meter, byte)?;
                    if self.content_position < self.integer_count {
                        self.grouping.digit_done();
                    }
                    self.content_position += 1;
                    return Ok(Progress::Continue);
                }
                self.padding_remaining = self.right_padding;
                self.phase = Phase::LastPad;
                Ok(Progress::Continue)
            }
            Phase::Done => {
                self.release_text(meter);
                self.content.release(meter);
                self.finished = true;
                Ok(Progress::Done(self.sink.take_output()?))
            }
        }
    }
}

impl Trace for FloatFormatJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.value.trace_handles(visitor);
        self.sink.trace_handles(visitor);
        match &self.source {
            Some(SourceJob::Float(job)) => job.trace_handles(visitor),
            Some(SourceJob::Decimal(job)) => job.trace_handles(visitor),
            None => {}
        }
        self.exponent_job.trace_handles(visitor);
        self.scale_job.trace_handles(visitor);
        self.digits_job.trace_handles(visitor);
        self.rounded.trace_handles(visitor);
    }
}

#[cfg(test)]
mod tests {
    use super::FloatFormatJob;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::ResourceKind;
    use crate::format_spec::FormatSpec;
    use crate::job::Progress;
    use crate::value::Value;
    use crate::vm::RegisterVm;

    #[test]
    fn decimal_indices_are_visible_for_a_three_digit_coefficient() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let program = kernel
            .compile_root(root, "value = 314\n", CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let input = vm.register(&program, "value").unwrap().as_bigint().unwrap();
        let mut render = crate::decimal::DecimalRenderJob::new(input, &mut meter).unwrap();
        let text = loop {
            if let Progress::Done(text) = render.step_with(&mut meter).unwrap() {
                break text;
            }
        };
        assert_eq!(text.chunks, [314]);
        let mut job = FloatFormatJob::new(
            Value::BigInt(input),
            FormatSpec {
                presentation: b'g',
                precision: Some(3),
                ..FormatSpec::default()
            },
            &mut meter,
        )
        .unwrap();
        job.text = Some(text);
        assert_eq!(job.decimal_digit(0).unwrap(), 3);
        assert_eq!(job.decimal_digit(1).unwrap(), 1);
        assert_eq!(job.decimal_digit(2).unwrap(), 4);
        job.abort(&mut meter).unwrap();
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
    }

    #[test]
    fn denied_float_work_and_heap_growth_resume_without_losing_exponent_state() {
        let unlimited = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let mut kernel = Kernel::new(unlimited);
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "value = 3.14159\nspec = '.3g'\n",
                CompileLimits::default(),
            )
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let value = vm.register(&program, "value").unwrap();
        let spec = FormatSpec {
            presentation: b'g',
            precision: Some(3),
            ..FormatSpec::default()
        };
        let mut job = FloatFormatJob::new(value, spec, &mut meter).unwrap();
        let mut denials = 0;
        let mut heap_denials = 0;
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
                    assert_eq!(
                        meter.string(handle).unwrap().bytes,
                        b"3.14",
                        "scale={} exponent={} significant={} build_position={}",
                        job.scale,
                        job.exponent,
                        job.significant,
                        job.build_position
                    );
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
                        "unexpected format denial: {error:?}; phase={:?}; scale={}; exponent={}",
                        job.phase,
                        job.scale,
                        job.exponent
                    );
                    if error.resource == Some(ResourceKind::LiveHeapBytes) {
                        heap_denials += 1;
                    }
                    denials += 1;
                    resume = true;
                }
            }
            meter.ledger.set_limits_for_test(root, unlimited);
        }
        assert!(denials > 10);
        assert!(heap_denials > 0);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(
            meter.live_heap_bytes(root).unwrap(),
            0,
            "remaining job: {job:?}"
        );
    }
}
