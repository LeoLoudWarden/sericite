use crate::accounting::Meter;
use crate::decimal::{DecimalRenderJob, DecimalText};
use crate::error::Error;
use crate::format_layout::{GroupingState, NumericLayout};
use crate::format_spec::FormatSpec;
use crate::heap::Handle;
use crate::job::Progress;
use crate::output::{RenderSink, TextRenderSink};
use crate::trace::Trace;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Start,
    FirstPad,
    Sign,
    Prefix,
    NumericPad,
    Digits,
    LastPad,
    Done,
}

#[derive(Debug)]
pub struct IntegerFormatJob {
    input: Handle,
    spec: FormatSpec,
    sink: TextRenderSink,
    render: Option<DecimalRenderJob>,
    text: Option<DecimalText>,
    phase: Phase,
    fill: u32,
    digit_count: u64,
    digit_position: u64,
    grouping: GroupingState,
    numeric_zero: bool,
    sign: Option<u8>,
    sign_done: bool,
    prefix: &'static [u8],
    prefix_position: usize,
    padding_remaining: u64,
    numeric_padding: u64,
    right_padding: u64,
    chunk: usize,
    value: u32,
    divisor: u32,
    finished: bool,
}

impl IntegerFormatJob {
    pub fn new(input: Handle, spec: FormatSpec, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let sink = TextRenderSink::new(meter)?;
        Self::with_sink(input, spec, sink, meter)
    }

    pub(crate) fn with_sink(
        input: Handle,
        spec: FormatSpec,
        sink: TextRenderSink,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let decimal = matches!(spec.presentation, 0 | b'd');
        let render = if decimal {
            match DecimalRenderJob::new(input, meter) {
                Ok(job) => Some(job),
                Err(error) => {
                    sink.abort(meter)?;
                    return Err(error);
                }
            }
        } else {
            None
        };
        Ok(Self {
            input,
            spec,
            sink,
            render,
            text: None,
            phase: Phase::Start,
            fill: b' ' as u32,
            digit_count: 0,
            digit_position: 0,
            grouping: GroupingState::default(),
            numeric_zero: false,
            sign: None,
            sign_done: false,
            prefix: b"",
            prefix_position: 0,
            padding_remaining: 0,
            numeric_padding: 0,
            right_padding: 0,
            chunk: 0,
            value: 0,
            divisor: 1,
            finished: false,
        })
    }

    fn invalid() -> Error {
        Error::conversion("invalid format spec")
    }

    fn character_value(&self, meter: &Meter<'_>) -> Result<u32, Error> {
        let value = meter.bigint(self.input)?;
        if value.negative {
            return Err(Self::invalid());
        }
        match value.limbs.as_slice() {
            [] => Ok(0),
            [value] if *value <= 0x10ffff => Ok(*value),
            _ => Err(Self::invalid()),
        }
    }

    fn base_digit(&self, position: u64, meter: &Meter<'_>) -> Result<u8, Error> {
        let value = meter.bigint(self.input)?;
        if value.limbs.is_empty() {
            return Ok(0);
        }
        let bits = match self.spec.presentation {
            b'b' => 1,
            b'o' => 3,
            b'x' | b'X' => 4,
            _ => return Err(Error::internal("integer base digit has no base")),
        };
        let shift = (self.digit_count - position - 1) as u32 * bits;
        let limb = (shift / 32) as usize;
        let offset = shift % 32;
        let mut word = u64::from(value.limbs[limb]) >> offset;
        if offset + bits > 32 {
            word |= u64::from(value.limbs[limb + 1]) << (32 - offset);
        }
        Ok((word & ((1_u64 << bits) - 1)) as u8)
    }

    fn prepare(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let bigint = meter.bigint(self.input)?;
        let presentation = self.spec.presentation;
        if presentation == b'c' {
            let codepoint = self.character_value(meter)?;
            if char::from_u32(codepoint).is_none() {
                return Err(Self::invalid());
            }
        }
        if self.spec.negative_zero {
            return Err(Self::invalid());
        }
        if presentation == b'c'
            && (self.spec.sign.is_some() || self.spec.alternate || self.spec.grouping.is_some())
        {
            return Err(Self::invalid());
        }
        if self.spec.grouping == Some(b',') && !matches!(presentation, 0 | b'd') {
            return Err(Self::invalid());
        }
        self.digit_count = match presentation {
            b'b' => bigint.bit_length().max(1) as u64,
            b'o' => bigint.bit_length().div_ceil(3).max(1) as u64,
            b'x' | b'X' => bigint.bit_length().div_ceil(4).max(1) as u64,
            b'c' => 1,
            _ => {
                let text = self
                    .text
                    .as_ref()
                    .ok_or_else(|| Error::internal("integer decimal text is missing"))?;
                let high = text.chunks[text.chunks.len() - 1];
                let mut high_digits = 1;
                let mut divisor = 10;
                while high >= divisor && high_digits < 9 {
                    high_digits += 1;
                    divisor *= 10;
                }
                ((text.chunks.len() - 1) * 9 + high_digits) as u64
            }
        };
        let grouping_size = match self.spec.grouping {
            Some(_) if matches!(presentation, 0 | b'd') => 3,
            Some(b'_') if matches!(presentation, b'b' | b'o' | b'x' | b'X') => 4,
            _ => 0,
        };
        self.sign = if bigint.negative {
            Some(b'-')
        } else {
            self.spec.sign
        };
        self.prefix = if self.spec.alternate {
            match presentation {
                b'b' => b"0b",
                b'o' => b"0o",
                b'x' => b"0x",
                b'X' => b"0X",
                _ => b"",
            }
        } else {
            b""
        };
        let layout = NumericLayout::new(
            &self.spec,
            self.digit_count,
            self.digit_count,
            self.prefix.len() as u64,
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
        self.chunk = 0;
        self.value = 0;
        self.divisor = 1;
        if !matches!(presentation, 0 | b'd') {
            self.phase = Phase::FirstPad;
        } else {
            self.chunk = self
                .text
                .as_ref()
                .ok_or_else(|| Error::internal("integer decimal text is missing"))?
                .chunks
                .len()
                - 1;
            self.begin_decimal_chunk()?;
        }
        Ok(())
    }

    fn begin_decimal_chunk(&mut self) -> Result<(), Error> {
        let text = self
            .text
            .as_ref()
            .ok_or_else(|| Error::internal("integer decimal text is missing"))?;
        self.value = text.chunks[self.chunk];
        self.divisor = 100_000_000;
        while self.divisor > 1 && self.value < self.divisor {
            self.divisor /= 10;
        }
        Ok(())
    }

    fn write_codepoint(&mut self, codepoint: u32, meter: &mut Meter<'_>) -> Result<(), Error> {
        let character = char::from_u32(codepoint)
            .ok_or_else(|| Error::internal("integer fill is not a Unicode scalar"))?;
        let mut encoded = [0_u8; 4];
        for &byte in character.encode_utf8(&mut encoded).as_bytes() {
            self.sink.write(meter, byte)?;
        }
        Ok(())
    }

    fn write_fill(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.write_codepoint(self.fill, meter)?;
        self.padding_remaining -= 1;
        Ok(())
    }

    fn write_decimal_digit(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let digit = (self.value / self.divisor) as u8;
        self.sink.write(meter, b'0' + digit)?;
        self.value %= self.divisor;
        if self.divisor == 1 && self.chunk != 0 {
            self.chunk -= 1;
            self.begin_decimal_chunk()?;
        } else if self.divisor > 1 {
            self.divisor /= 10;
        }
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

    fn write_digit(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.grouping.write_separator(&mut self.sink, meter)? {
            return Ok(());
        }
        match self.spec.presentation {
            0 | b'd' => self.write_decimal_digit(meter)?,
            b'c' => {
                let codepoint = self.character_value(meter)?;
                self.write_codepoint(codepoint, meter)?;
            }
            _ => {
                let digit = self.base_digit(self.digit_position, meter)?;
                let byte = if digit < 10 {
                    b'0' + digit
                } else if self.spec.presentation == b'X' {
                    b'A' + digit - 10
                } else {
                    b'a' + digit - 10
                };
                self.sink.write(meter, byte)?;
            }
        }
        self.digit_position += 1;
        self.grouping.digit_done();
        Ok(())
    }

    fn finish_digits(&mut self, meter: &mut Meter<'_>) {
        if let Some(text) = self.text.take() {
            text.dispose(meter);
        }
        self.padding_remaining = self.right_padding;
        self.phase = Phase::LastPad;
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(render) = self.render.take() {
            render.abort(meter)?;
        }
        if let Some(text) = self.text.take() {
            text.dispose(meter);
        }
        self.sink.abort(meter)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("integer format job has already finished"));
        }
        match self.phase {
            Phase::Start => {
                if let Some(render) = &mut self.render {
                    match render.step_with(meter)? {
                        Progress::Continue => return Ok(Progress::Continue),
                        Progress::Done(text) => {
                            self.text = Some(text);
                            self.render = None;
                        }
                    }
                }
                self.prepare(meter)?;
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
                    self.phase = Phase::Digits;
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
                self.phase = Phase::Prefix;
                Ok(Progress::Continue)
            }
            Phase::Prefix => {
                if self.prefix_position < self.prefix.len() {
                    self.sink.write(meter, self.prefix[self.prefix_position])?;
                    self.prefix_position += 1;
                    return Ok(Progress::Continue);
                }
                self.padding_remaining = self.numeric_padding;
                self.phase = if self.padding_remaining == 0 {
                    Phase::Digits
                } else {
                    Phase::NumericPad
                };
                Ok(Progress::Continue)
            }
            Phase::Digits => {
                if self.digit_position == self.digit_count {
                    self.finish_digits(meter);
                    return Ok(Progress::Continue);
                }
                self.write_digit(meter)?;
                Ok(Progress::Continue)
            }
            Phase::Done => {
                self.finished = true;
                Ok(Progress::Done(self.sink.take_output()?))
            }
        }
    }
}

impl Trace for IntegerFormatJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.input.trace_handles(visitor);
        self.sink.trace_handles(visitor);
        self.render.trace_handles(visitor);
    }
}

#[cfg(test)]
mod tests {
    use super::IntegerFormatJob;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::ResourceKind;
    use crate::format_spec::FormatSpec;
    use crate::job::Progress;
    use crate::vm::RegisterVm;

    #[test]
    fn denied_integer_work_and_heap_growth_resume_without_losing_digits() {
        let unlimited = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let mut kernel = Kernel::new(unlimited);
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "value = 123456789012345678901234567890\n",
                CompileLimits::default(),
            )
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let input = vm.register(&program, "value").unwrap().as_bigint().unwrap();
        let mut job = IntegerFormatJob::new(input, FormatSpec::default(), &mut meter).unwrap();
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
                        b"123456789012345678901234567890"
                    );
                    meter.release(handle).unwrap();
                    break;
                }
                Ok(Progress::Continue) => resume = false,
                Err(error) => {
                    assert!(matches!(
                        error.resource,
                        Some(ResourceKind::Work | ResourceKind::LiveHeapBytes)
                    ));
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
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
