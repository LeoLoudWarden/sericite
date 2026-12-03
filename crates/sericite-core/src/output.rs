use crate::Kernel;
use crate::accounting::{AccountId, AllocationReceipt, Meter};
use crate::decimal::{DecimalRenderJob, DecimalText};
use crate::error::Error;
use crate::float_render::{FloatRenderJob, FloatText};
use crate::heap::Handle;
use crate::job::{Job, Progress};
use crate::value::Value;

const OUTPUT_CHUNK_BYTES: usize = 64;

#[derive(Debug)]
struct OutputChunk {
    bytes: [u8; OUTPUT_CHUNK_BYTES],
    len: usize,
    previous: Option<Box<OutputChunk>>,
}

#[derive(Debug, Default)]
pub struct VirtualStdout {
    newest: Option<Box<OutputChunk>>,
    len: usize,
}

impl VirtualStdout {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut chunks = Vec::new();
        let mut current = self.newest.as_deref();
        while let Some(chunk) = current {
            chunks.push(chunk);
            current = chunk.previous.as_deref();
        }
        let mut bytes = Vec::with_capacity(self.len);
        for chunk in chunks.into_iter().rev() {
            bytes.extend_from_slice(&chunk.bytes[..chunk.len]);
        }
        bytes
    }

    pub(crate) fn write_byte(&mut self, byte: u8) {
        if self
            .newest
            .as_ref()
            .is_none_or(|chunk| chunk.len == OUTPUT_CHUNK_BYTES)
        {
            self.newest = Some(Box::new(OutputChunk {
                bytes: [0; OUTPUT_CHUNK_BYTES],
                len: 0,
                previous: self.newest.take(),
            }));
        }
        let chunk = self.newest.as_mut().expect("stdout chunk was just created");
        chunk.bytes[chunk.len] = byte;
        chunk.len += 1;
        self.len += 1;
    }
}

#[derive(Debug)]
pub(crate) struct StdoutReader {
    pending: Option<Box<OutputChunk>>,
    ordered: Option<Box<OutputChunk>>,
    consumed: Option<Box<OutputChunk>>,
    len: usize,
    chunk_position: usize,
}

impl StdoutReader {
    pub(crate) fn new(stdout: VirtualStdout) -> Self {
        Self {
            pending: stdout.newest,
            ordered: None,
            consumed: None,
            len: stdout.len,
            chunk_position: 0,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn reverse_step(&mut self) -> bool {
        let Some(mut chunk) = self.pending.take() else {
            return false;
        };
        self.pending = chunk.previous.take();
        chunk.previous = self.ordered.take();
        self.ordered = Some(chunk);
        true
    }

    pub(crate) fn read_byte(&mut self) -> Option<u8> {
        let chunk = self.ordered.as_ref()?;
        let byte = chunk.bytes[self.chunk_position];
        self.chunk_position += 1;
        if self.chunk_position == chunk.len {
            let mut chunk = self.ordered.take()?;
            self.ordered = chunk.previous.take();
            chunk.previous = self.consumed.take();
            self.consumed = Some(chunk);
            self.chunk_position = 0;
        }
        Some(byte)
    }

    fn prepend(
        mut newer: Option<Box<OutputChunk>>,
        older: Option<Box<OutputChunk>>,
    ) -> Option<Box<OutputChunk>> {
        let Some(mut head) = newer.take() else {
            return older;
        };
        let mut tail = &mut head;
        while tail.previous.is_some() {
            tail = tail.previous.as_mut().unwrap();
        }
        tail.previous = older;
        Some(head)
    }

    pub(crate) fn restore(mut self) -> VirtualStdout {
        let mut reversed = None;
        while let Some(mut chunk) = self.ordered.take() {
            self.ordered = chunk.previous.take();
            chunk.previous = reversed;
            reversed = Some(chunk);
        }
        let processed = Self::prepend(reversed, self.consumed.take());
        let newest = Self::prepend(self.pending.take(), processed);
        VirtualStdout {
            newest,
            len: self.len,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum OutputPhase {
    Start,
    Digits,
    Newline,
    Done,
}

#[derive(Debug)]
struct DecimalOutputJob {
    text: Option<DecimalText>,
    phase: OutputPhase,
    chunk: usize,
    value: u32,
    divisor: u32,
    newline: bool,
    finished: bool,
}

impl DecimalOutputJob {
    fn new(text: DecimalText, newline: bool) -> Self {
        Self {
            text: Some(text),
            phase: OutputPhase::Start,
            chunk: 0,
            value: 0,
            divisor: 1,
            newline,
            finished: false,
        }
    }

    fn begin_most_significant(&mut self) -> Result<(), Error> {
        let text = self
            .text
            .as_ref()
            .ok_or_else(|| Error::internal("decimal output text is missing"))?;
        self.chunk = text
            .chunks
            .len()
            .checked_sub(1)
            .ok_or_else(|| Error::internal("decimal output has no chunks"))?;
        self.value = text.chunks[self.chunk];
        self.divisor = 100_000_000;
        while self.divisor > 1 && self.value < self.divisor {
            self.divisor /= 10;
        }
        self.phase = OutputPhase::Digits;
        Ok(())
    }

    fn begin_next_chunk(&mut self) -> Result<(), Error> {
        let text = self
            .text
            .as_ref()
            .ok_or_else(|| Error::internal("decimal output text is missing"))?;
        self.chunk = self
            .chunk
            .checked_sub(1)
            .ok_or_else(|| Error::internal("decimal output chunk underflow"))?;
        self.value = text.chunks[self.chunk];
        self.divisor = 100_000_000;
        Ok(())
    }

    fn abort(mut self, meter: &mut Meter<'_>) {
        if let Some(text) = self.text.take() {
            text.dispose(meter);
        }
    }

    fn step(
        &mut self,
        stdout: &mut VirtualStdout,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("decimal output job has already finished"));
        }
        match self.phase {
            OutputPhase::Start => {
                let negative = self
                    .text
                    .as_ref()
                    .ok_or_else(|| Error::internal("decimal output text is missing"))?
                    .negative;
                if negative {
                    meter.write_stdout(stdout, b'-')?;
                    self.text
                        .as_mut()
                        .ok_or_else(|| Error::internal("decimal output text is missing"))?
                        .negative = false;
                } else {
                    self.begin_most_significant()?;
                }
                Ok(Progress::Continue)
            }
            OutputPhase::Digits => {
                let digit = (self.value / self.divisor) as u8;
                meter.write_stdout(stdout, b'0' + digit)?;
                self.value %= self.divisor;
                if self.divisor == 1 {
                    if self.chunk == 0 {
                        self.phase = OutputPhase::Newline;
                    } else {
                        self.begin_next_chunk()?;
                    }
                } else {
                    self.divisor /= 10;
                }
                Ok(Progress::Continue)
            }
            OutputPhase::Newline => {
                if self.newline {
                    meter.write_stdout(stdout, b'\n')?;
                }
                self.phase = OutputPhase::Done;
                Ok(Progress::Continue)
            }
            OutputPhase::Done => {
                if let Some(text) = self.text.take() {
                    text.dispose(meter);
                }
                self.finished = true;
                Ok(Progress::Done(()))
            }
        }
    }
}

#[derive(Debug)]
enum PrintPhase {
    Render(DecimalRenderJob),
    Write(DecimalOutputJob),
}

#[derive(Debug)]
pub struct DecimalPrintJob {
    phase: PrintPhase,
    newline: bool,
    finished: bool,
}

impl DecimalPrintJob {
    pub fn new(input: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Ok(Self {
            phase: PrintPhase::Render(DecimalRenderJob::new(input, meter)?),
            newline: true,
            finished: false,
        })
    }

    pub fn with_newline(
        input: Handle,
        meter: &mut Meter<'_>,
        newline: bool,
    ) -> Result<Self, Error> {
        let mut job = Self::new(input, meter)?;
        job.newline = newline;
        Ok(job)
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            PrintPhase::Render(job) => job.abort(meter),
            PrintPhase::Write(job) => {
                job.abort(meter);
                Ok(())
            }
        }
    }

    pub fn step(
        &mut self,
        stdout: &mut VirtualStdout,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("decimal print job has already finished"));
        }
        match &mut self.phase {
            PrintPhase::Render(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(text) => {
                    self.phase = PrintPhase::Write(DecimalOutputJob::new(text, self.newline));
                    Ok(Progress::Continue)
                }
            },
            PrintPhase::Write(job) => match job.step(stdout, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(()) => {
                    self.finished = true;
                    Ok(Progress::Done(()))
                }
            },
        }
    }
}

#[derive(Debug)]
enum FloatPrintPhase {
    Render(Box<FloatRenderJob>),
    Write {
        text: Option<FloatText>,
        position: usize,
    },
}

#[derive(Debug)]
pub struct FloatPrintJob {
    phase: FloatPrintPhase,
    newline: bool,
    finished: bool,
}

impl FloatPrintJob {
    pub fn new(input: u64, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Ok(Self {
            phase: FloatPrintPhase::Render(Box::new(FloatRenderJob::new(input, meter)?)),
            newline: true,
            finished: false,
        })
    }

    pub fn with_newline(input: u64, meter: &mut Meter<'_>, newline: bool) -> Result<Self, Error> {
        let mut job = Self::new(input, meter)?;
        job.newline = newline;
        Ok(job)
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            FloatPrintPhase::Render(job) => job.abort(meter),
            FloatPrintPhase::Write { mut text, .. } => {
                if let Some(text) = text.take() {
                    text.dispose(meter);
                }
                Ok(())
            }
        }
    }

    pub fn step(
        &mut self,
        stdout: &mut VirtualStdout,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("float print job has already finished"));
        }
        match &mut self.phase {
            FloatPrintPhase::Render(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(text) => {
                    self.phase = FloatPrintPhase::Write {
                        text: Some(text),
                        position: 0,
                    };
                    Ok(Progress::Continue)
                }
            },
            FloatPrintPhase::Write { text, position } => {
                let length = text.as_ref().unwrap().as_bytes().len();
                if *position < length {
                    let byte = text.as_ref().unwrap().as_bytes()[*position];
                    meter.write_stdout(stdout, byte)?;
                    *position += 1;
                } else if *position == length {
                    if self.newline {
                        meter.write_stdout(stdout, b'\n')?;
                    }
                    *position += 1;
                } else {
                    text.take().unwrap().dispose(meter);
                    self.finished = true;
                    return Ok(Progress::Done(()));
                }
                Ok(Progress::Continue)
            }
        }
    }
}

#[derive(Debug)]
struct SequenceFrame {
    handle: Handle,
    kind: crate::value::SequenceKind,
    index: usize,
    length: usize,
    comma_done: bool,
}

#[derive(Debug)]
pub struct SequencePrintJob {
    frames: Vec<SequenceFrame>,
    receipt: Option<AllocationReceipt>,
    punctuation: Option<(&'static [u8], usize)>,
    pending: Option<Box<PrintJob>>,
    next_value: Option<Value>,
    trailing_newline: bool,
    newline_done: bool,
    finished: bool,
}

impl SequencePrintJob {
    fn new(value: Value, meter: &mut Meter<'_>, trailing_newline: bool) -> Result<Self, Error> {
        meter.work(1)?;
        let bytes = 64 * size_of::<SequenceFrame>() as u64;
        let receipt = meter.allocate_scratch(bytes)?;
        let mut frames = Vec::new();
        if frames.try_reserve_exact(64).is_err() {
            meter.release_scratch(receipt);
            return Err(Error::internal("sequence render stack allocation failed"));
        }
        let (handle, kind) = value.as_sequence().unwrap();
        let length = meter.sequence(handle)?.elements.len();
        frames.push(SequenceFrame {
            handle,
            kind,
            index: 0,
            length,
            comma_done: false,
        });
        Ok(Self {
            frames,
            receipt: Some(receipt),
            punctuation: Some((
                if kind == crate::value::SequenceKind::List {
                    b"["
                } else {
                    b"("
                },
                0,
            )),
            pending: None,
            next_value: None,
            trailing_newline,
            newline_done: false,
            finished: false,
        })
    }

    fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.pending {
            job.abort(meter)?;
        }
        if let Some(receipt) = self.receipt {
            meter.release_scratch(receipt);
        }
        Ok(())
    }

    fn start_value(&mut self, value: Value, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some((handle, kind)) = value.as_sequence() {
            let active = self.frames.iter().any(|frame| frame.handle == handle);
            if active || self.frames.len() == 64 {
                let text: &'static [u8] = if active {
                    if kind == crate::value::SequenceKind::List {
                        b"[...]"
                    } else {
                        b"(...)"
                    }
                } else {
                    b"<max depth>"
                };
                self.punctuation = Some((text, 0));
            } else {
                let length = meter.sequence(handle)?.elements.len();
                self.frames.push(SequenceFrame {
                    handle,
                    kind,
                    index: 0,
                    length,
                    comma_done: false,
                });
                self.punctuation = Some((
                    if kind == crate::value::SequenceKind::List {
                        b"["
                    } else {
                        b"("
                    },
                    0,
                ));
            }
        } else {
            self.pending = Some(Box::new(PrintJob::nested(value, meter)?));
        }
        Ok(())
    }

    fn step(
        &mut self,
        stdout: &mut VirtualStdout,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("sequence print job has already finished"));
        }
        if let Some((bytes, position)) = &mut self.punctuation {
            if *position < bytes.len() {
                meter.write_stdout(stdout, bytes[*position])?;
                *position += 1;
                return Ok(Progress::Continue);
            }
            self.punctuation = None;
        }
        if let Some(job) = &mut self.pending {
            if let Progress::Done(()) = job.step(stdout, meter)? {
                self.pending = None;
            }
            return Ok(Progress::Continue);
        }
        if let Some(value) = self.next_value.take() {
            self.start_value(value, meter)?;
            return Ok(Progress::Continue);
        }
        let Some(frame) = self.frames.last_mut() else {
            if self.trailing_newline && !self.newline_done {
                self.newline_done = true;
                self.punctuation = Some((b"\n", 0));
                return Ok(Progress::Continue);
            }
            if let Some(receipt) = self.receipt.take() {
                meter.release_scratch(receipt);
            }
            self.finished = true;
            return Ok(Progress::Done(()));
        };
        if frame.index < frame.length {
            let index = frame.index;
            frame.index += 1;
            let value = meter.sequence(frame.handle)?.elements[index];
            if index != 0 {
                self.next_value = Some(value);
                self.punctuation = Some((b", ", 0));
            } else {
                self.next_value = Some(value);
            }
            return Ok(Progress::Continue);
        }
        if frame.kind == crate::value::SequenceKind::Tuple && frame.length == 1 && !frame.comma_done
        {
            frame.comma_done = true;
            self.punctuation = Some((b",", 0));
            return Ok(Progress::Continue);
        }
        let kind = frame.kind;
        self.frames.pop();
        self.punctuation = Some((
            if kind == crate::value::SequenceKind::List {
                b"]"
            } else {
                b")"
            },
            0,
        ));
        Ok(Progress::Continue)
    }
}

#[derive(Debug)]
enum ValuePrintPhase {
    Scalar {
        bytes: &'static [u8],
        position: usize,
    },
    String {
        handle: Handle,
        position: usize,
        opened: bool,
        closed: bool,
        escape: Option<u8>,
    },
    Decimal(DecimalPrintJob),
    Float(Box<FloatPrintJob>),
    Sequence(Box<SequencePrintJob>),
}

#[derive(Debug)]
pub struct PrintJob {
    phase: ValuePrintPhase,
    trailing_newline: bool,
    repr_strings: bool,
    finished: bool,
}

impl PrintJob {
    pub fn new(value: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::with_mode(value, meter, true, false)
    }

    pub fn nested(value: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::with_mode(value, meter, false, true)
    }

    fn with_mode(
        value: Value,
        meter: &mut Meter<'_>,
        trailing_newline: bool,
        repr_strings: bool,
    ) -> Result<Self, Error> {
        let phase =
            match value {
                Value::BigInt(handle) => ValuePrintPhase::Decimal(DecimalPrintJob::with_newline(
                    handle,
                    meter,
                    trailing_newline,
                )?),
                Value::Float(bits) => ValuePrintPhase::Float(Box::new(
                    FloatPrintJob::with_newline(bits, meter, trailing_newline)?,
                )),
                Value::None => {
                    meter.work(1)?;
                    ValuePrintPhase::Scalar {
                        bytes: b"None",
                        position: 0,
                    }
                }
                Value::Bool(value) => {
                    meter.work(1)?;
                    ValuePrintPhase::Scalar {
                        bytes: if value { b"True" } else { b"False" },
                        position: 0,
                    }
                }
                Value::String(handle) => {
                    meter.work(1)?;
                    ValuePrintPhase::String {
                        handle,
                        position: 0,
                        opened: false,
                        closed: false,
                        escape: None,
                    }
                }
                Value::List(_) | Value::Tuple(_) => ValuePrintPhase::Sequence(Box::new(
                    SequencePrintJob::new(value, meter, trailing_newline)?,
                )),
                Value::Dict(_) => {
                    return Err(Error::type_error("dict rendering is not implemented yet"));
                }
                Value::Vm(_) => {
                    meter.work(1)?;
                    ValuePrintPhase::Scalar {
                        bytes: b"<VM>",
                        position: 0,
                    }
                }
            };
        Ok(Self {
            phase,
            trailing_newline,
            repr_strings,
            finished: false,
        })
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            ValuePrintPhase::Scalar { .. } | ValuePrintPhase::String { .. } => Ok(()),
            ValuePrintPhase::Decimal(job) => job.abort(meter),
            ValuePrintPhase::Float(job) => job.abort(meter),
            ValuePrintPhase::Sequence(job) => job.abort(meter),
        }
    }

    pub fn step(
        &mut self,
        stdout: &mut VirtualStdout,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("print job has already finished"));
        }
        match &mut self.phase {
            ValuePrintPhase::Scalar { bytes, position } => {
                if *position < bytes.len() {
                    meter.write_stdout(stdout, bytes[*position])?;
                    *position += 1;
                } else if *position == bytes.len() && self.trailing_newline {
                    meter.write_stdout(stdout, b'\n')?;
                    *position += 1;
                } else {
                    self.finished = true;
                    return Ok(Progress::Done(()));
                }
                Ok(Progress::Continue)
            }
            ValuePrintPhase::String {
                handle,
                position,
                opened,
                closed,
                escape,
            } => {
                if let Some(escaped) = escape.take() {
                    meter.write_stdout(stdout, escaped)?;
                    return Ok(Progress::Continue);
                }
                if self.repr_strings && !*opened {
                    meter.write_stdout(stdout, b'\'')?;
                    *opened = true;
                    return Ok(Progress::Continue);
                }
                let string = meter.string(*handle)?;
                if *position < string.bytes.len() {
                    let byte = string.bytes[*position];
                    *position += 1;
                    if self.repr_strings && matches!(byte, b'\n' | b'\r' | b'\t' | b'\\' | b'\'') {
                        meter.write_stdout(stdout, b'\\')?;
                        *escape = Some(match byte {
                            b'\n' => b'n',
                            b'\r' => b'r',
                            b'\t' => b't',
                            b'\\' => b'\\',
                            b'\'' => b'\'',
                            _ => unreachable!(),
                        });
                    } else {
                        meter.write_stdout(stdout, byte)?;
                    }
                } else if self.repr_strings && !*closed {
                    meter.write_stdout(stdout, b'\'')?;
                    *closed = true;
                } else if self.trailing_newline {
                    meter.write_stdout(stdout, b'\n')?;
                    self.trailing_newline = false;
                } else {
                    self.finished = true;
                    return Ok(Progress::Done(()));
                }
                Ok(Progress::Continue)
            }
            ValuePrintPhase::Decimal(job) => match job.step(stdout, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(()) => {
                    self.finished = true;
                    Ok(Progress::Done(()))
                }
            },
            ValuePrintPhase::Float(job) => match job.step(stdout, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(()) => {
                    self.finished = true;
                    Ok(Progress::Done(()))
                }
            },
            ValuePrintPhase::Sequence(job) => match job.step(stdout, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(()) => {
                    self.finished = true;
                    Ok(Progress::Done(()))
                }
            },
        }
    }
}

impl Kernel {
    pub fn print_decimal(
        &mut self,
        account: AccountId,
        input: Handle,
        stdout: &mut VirtualStdout,
    ) -> Result<(), Error> {
        let route = self.route(&[account])?;
        let mut meter = self.meter(route);
        let mut job = DecimalPrintJob::new(input, &mut meter)?;
        loop {
            match job.step(stdout, &mut meter) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(())) => return Ok(()),
                Err(error) => {
                    job.abort(&mut meter)?;
                    return Err(error);
                }
            }
        }
    }
}

impl crate::trace::Trace for DecimalPrintJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match &self.phase {
            PrintPhase::Render(job) => job.trace_handles(visitor),
            PrintPhase::Write(_) => {}
        }
    }
}

impl crate::trace::Trace for FloatPrintJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if let FloatPrintPhase::Render(job) = &self.phase {
            job.trace_handles(visitor);
        }
    }
}

impl crate::trace::Trace for SequencePrintJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for frame in &self.frames {
            frame.handle.trace_handles(visitor);
        }
        self.next_value.trace_handles(visitor);
        self.pending.trace_handles(visitor);
    }
}

impl crate::trace::Trace for PrintJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match &self.phase {
            ValuePrintPhase::Scalar { .. } => {}
            ValuePrintPhase::String { handle, .. } => handle.trace_handles(visitor),
            ValuePrintPhase::Decimal(job) => job.trace_handles(visitor),
            ValuePrintPhase::Float(job) => job.trace_handles(visitor),
            ValuePrintPhase::Sequence(job) => job.trace_handles(visitor),
        }
    }
}
