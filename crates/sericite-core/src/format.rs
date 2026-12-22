use crate::accounting::Meter;
use crate::error::Error;
use crate::format_float::FloatFormatJob;
use crate::format_integer::IntegerFormatJob;
use crate::format_spec::{FormatSpec, SpecParser};
use crate::heap::{Handle, decode_codepoint};
use crate::job::Progress;
use crate::output::{PrintJob, RenderSink, TextRenderSink};
use crate::trace::Trace;
use crate::value::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputPhase {
    Parse,
    Convert,
    Integer,
    Float,
    Left,
    Content,
    Right,
    Done,
}

#[derive(Debug)]
pub struct FormatJob {
    value: Value,
    spec: Handle,
    sink: TextRenderSink,
    parser: SpecParser,
    parsed: FormatSpec,
    phase: OutputPhase,
    conversion: Option<PrintJob>,
    integer: Option<IntegerFormatJob>,
    float: Option<FloatFormatJob>,
    content_position: usize,
    content_remaining: u64,
    padding_remaining: u64,
    left_padding: u64,
    right_padding: u64,
    finished: bool,
}

impl FormatJob {
    pub fn new(value: Value, spec: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        Ok(Self {
            value,
            spec,
            sink: TextRenderSink::new(meter)?,
            parser: SpecParser::default(),
            parsed: FormatSpec::default(),
            phase: OutputPhase::Parse,
            conversion: None,
            integer: None,
            float: None,
            content_position: 0,
            content_remaining: 0,
            padding_remaining: 0,
            left_padding: 0,
            right_padding: 0,
            finished: false,
        })
    }

    fn unsupported(value: Value) -> Error {
        let _ = value;
        Error::type_error("format spec is not supported for this value")
    }

    fn validate_numeric(value: Value, spec: FormatSpec) -> Result<(), Error> {
        let presentation = spec.presentation;
        match value {
            Value::BigInt(_) => {
                if !matches!(
                    presentation,
                    0 | b'b'
                        | b'c'
                        | b'd'
                        | b'o'
                        | b'x'
                        | b'X'
                        | b'e'
                        | b'E'
                        | b'f'
                        | b'F'
                        | b'g'
                        | b'G'
                        | b'%'
                ) {
                    return Err(Self::unsupported(value));
                }
                if spec.precision.is_some()
                    && matches!(presentation, 0 | b'b' | b'c' | b'd' | b'o' | b'x' | b'X')
                {
                    return Err(Error::conversion("invalid format spec"));
                }
            }
            Value::Float(_) => {
                if !matches!(
                    presentation,
                    0 | b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'%'
                ) {
                    return Err(Self::unsupported(value));
                }
            }
            _ => return Err(Self::unsupported(value)),
        }
        Ok(())
    }

    fn validate_string(spec: FormatSpec) -> Result<(), Error> {
        if !matches!(spec.presentation, 0 | b's')
            || spec.align == Some(b'=')
            || spec.sign.is_some()
            || spec.negative_zero
            || spec.alternate
            || spec.zero
            || spec.grouping.is_some()
        {
            return Err(Error::conversion("invalid format spec"));
        }
        Ok(())
    }

    fn prepare(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.parsed = self.parser.spec();
        let string = self.value.as_string();
        if string.is_none() {
            Self::validate_numeric(self.value, self.parsed)?;
            let integer_presentation = matches!(
                self.parsed.presentation,
                0 | b'b' | b'c' | b'd' | b'o' | b'x' | b'X'
            );
            if let Value::BigInt(input) = self.value
                && integer_presentation
            {
                let sink = std::mem::take(&mut self.sink);
                self.integer = Some(IntegerFormatJob::with_sink(
                    input,
                    self.parsed,
                    sink,
                    meter,
                )?);
                self.phase = OutputPhase::Integer;
                return Ok(());
            }
            let sink = std::mem::take(&mut self.sink);
            self.float = Some(FloatFormatJob::with_sink(
                self.value,
                self.parsed,
                sink,
                meter,
            )?);
            self.phase = OutputPhase::Float;
            return Ok(());
        }
        Self::validate_string(self.parsed)?;
        let string = meter
            .string(string.ok_or_else(|| Error::internal("format string value is missing"))?)?;
        let content = self
            .parsed
            .precision
            .map_or(string.codepoints, |precision| {
                string.codepoints.min(precision)
            });
        let padding = self.parsed.width.saturating_sub(content);
        let (left, right) = match self.parsed.align.unwrap_or(b'<') {
            b'>' => (padding, 0),
            b'^' => (padding / 2, padding - padding / 2),
            _ => (0, padding),
        };
        self.content_remaining = content;
        self.left_padding = left;
        self.right_padding = right;
        self.padding_remaining = left;
        self.phase = OutputPhase::Left;
        Ok(())
    }

    fn write_codepoint(&mut self, codepoint: u32, meter: &mut Meter<'_>) -> Result<(), Error> {
        let character = char::from_u32(codepoint)
            .ok_or_else(|| Error::internal("format fill is not a Unicode scalar"))?;
        let mut encoded = [0_u8; 4];
        for &byte in character.encode_utf8(&mut encoded).as_bytes() {
            self.sink.write(meter, byte)?;
        }
        Ok(())
    }

    fn write_content(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let handle = self
            .value
            .as_string()
            .ok_or_else(|| Error::internal("formatted string value is missing"))?;
        let bytes = std::mem::take(&mut meter.string_mut(handle)?.bytes);
        let result = (|| {
            let (_, width) = decode_codepoint(&bytes, self.content_position)
                .ok_or_else(|| Error::internal("formatted string contains invalid UTF-8"))?;
            for &byte in &bytes[self.content_position..self.content_position + width] {
                self.sink.write(meter, byte)?;
            }
            self.content_position += width;
            self.content_remaining -= 1;
            Ok(())
        })();
        meter.string_mut(handle)?.bytes = bytes;
        result
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.conversion.take() {
            job.abort(meter)?;
        }
        if let Some(job) = self.integer.take() {
            job.abort(meter)?;
        }
        if let Some(job) = self.float.take() {
            job.abort(meter)?;
        }
        self.sink.abort(meter)
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("format job has already finished"));
        }
        if self.phase == OutputPhase::Parse && meter.string(self.spec)?.bytes.is_empty() {
            self.conversion = Some(PrintJob::render(self.value, meter, false)?);
            self.phase = OutputPhase::Convert;
        }
        if self.phase == OutputPhase::Parse
            && self.value.as_string().is_none()
            && !matches!(self.value, Value::BigInt(_) | Value::Float(_))
        {
            return Err(Self::unsupported(self.value));
        }
        match self.phase {
            OutputPhase::Parse => {
                let bytes = std::mem::take(&mut meter.string_mut(self.spec)?.bytes);
                let result = self.parser.step(&bytes, meter);
                meter.string_mut(self.spec)?.bytes = bytes;
                if result? {
                    self.prepare(meter)?;
                }
                Ok(Progress::Continue)
            }
            OutputPhase::Convert => {
                let job = self
                    .conversion
                    .as_mut()
                    .ok_or_else(|| Error::internal("format conversion is missing"))?;
                if job.step(&mut self.sink, meter)? == Progress::Done(()) {
                    self.phase = OutputPhase::Done;
                }
                Ok(Progress::Continue)
            }
            OutputPhase::Integer => {
                let job = self
                    .integer
                    .as_mut()
                    .ok_or_else(|| Error::internal("integer format job is missing"))?;
                if let Progress::Done(handle) = job.step(meter)? {
                    self.finished = true;
                    return Ok(Progress::Done(handle));
                }
                Ok(Progress::Continue)
            }
            OutputPhase::Float => {
                let job = self
                    .float
                    .as_mut()
                    .ok_or_else(|| Error::internal("float format job is missing"))?;
                if let Progress::Done(handle) = job.step(meter)? {
                    self.finished = true;
                    return Ok(Progress::Done(handle));
                }
                Ok(Progress::Continue)
            }
            OutputPhase::Left | OutputPhase::Right => {
                if self.padding_remaining == 0 {
                    self.phase = if self.phase == OutputPhase::Left {
                        OutputPhase::Content
                    } else {
                        OutputPhase::Done
                    };
                    if self.phase == OutputPhase::Right {
                        self.padding_remaining = self.right_padding;
                    }
                    return Ok(Progress::Continue);
                }
                self.write_codepoint(self.parsed.fill, meter)?;
                self.padding_remaining -= 1;
                Ok(Progress::Continue)
            }
            OutputPhase::Content => {
                if self.content_remaining == 0 {
                    self.padding_remaining = self.right_padding;
                    self.phase = OutputPhase::Right;
                    return Ok(Progress::Continue);
                }
                self.write_content(meter)?;
                Ok(Progress::Continue)
            }
            OutputPhase::Done => {
                self.finished = true;
                Ok(Progress::Done(self.sink.take_output()?))
            }
        }
    }
}

impl Trace for FormatJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.value.trace_handles(visitor);
        self.spec.trace_handles(visitor);
        self.sink.trace_handles(visitor);
        self.conversion.trace_handles(visitor);
        self.integer.trace_handles(visitor);
        self.float.trace_handles(visitor);
    }
}

#[cfg(test)]
mod tests {
    use super::FormatJob;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::ResourceKind;
    use crate::job::Progress;
    use crate::vm::RegisterVm;

    #[test]
    fn denied_work_and_heap_growth_resume_without_losing_format_positions() {
        let unlimited = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let mut kernel = Kernel::new(unlimited);
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "value = 'abc'\nspec = '*>8'\n",
                CompileLimits::default(),
            )
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let value = vm.register(&program, "value").unwrap();
        let spec = vm.register(&program, "spec").unwrap().as_string().unwrap();
        let mut job = FormatJob::new(value, spec, &mut meter).unwrap();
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
                    assert_eq!(meter.string(handle).unwrap().bytes, b"*****abc");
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
