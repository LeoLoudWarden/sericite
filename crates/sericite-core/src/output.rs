use crate::Kernel;
use crate::accounting::{AccountId, AllocationReceipt, Meter};
use crate::decimal::{DecimalRenderJob, DecimalText};
use crate::error::Error;
use crate::float_render::{FloatRenderJob, FloatText};
use crate::heap::{Handle, decode_codepoint};
use crate::isa::{CallArgumentKind, CallOperand};
use crate::iteration::NextJob;
use crate::job::{Job, Progress};
use crate::sequence::ListAppendJob;
use crate::value::{Contract, ReturnPayload, SequenceKind, Value};

const OUTPUT_CHUNK_BYTES: usize = 64;

#[derive(Debug)]
struct OutputChunk {
    bytes: [u8; OUTPUT_CHUNK_BYTES],
    len: usize,
    previous: Option<Box<OutputChunk>>,
}

impl Drop for OutputChunk {
    fn drop(&mut self) {
        let mut previous = self.previous.take();
        while let Some(mut chunk) = previous {
            previous = chunk.previous.take();
        }
    }
}

#[derive(Debug)]
pub struct VirtualStdout {
    newest: Option<Box<OutputChunk>>,
    len: usize,
    buffer_output: bool,
    output_event: Vec<u8>,
}

impl Default for VirtualStdout {
    fn default() -> Self {
        Self {
            newest: None,
            len: 0,
            buffer_output: true,
            output_event: Vec::new(),
        }
    }
}

impl VirtualStdout {
    pub fn with_buffering(buffer_output: bool) -> Self {
        Self {
            buffer_output,
            ..Self::default()
        }
    }

    pub fn buffer_output(&self) -> bool {
        self.buffer_output
    }

    pub fn set_buffer_output(&mut self, buffer_output: bool) {
        self.buffer_output = buffer_output;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn begin_output_event(&mut self) {
        self.output_event.clear();
    }

    pub fn take_output_event(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output_event)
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

    pub(crate) fn drop_newest_chunk(&mut self) -> bool {
        let Some(mut chunk) = self.newest.take() else {
            return false;
        };
        self.len -= chunk.len;
        self.newest = chunk.previous.take();
        true
    }

    pub(crate) fn write_byte(&mut self, byte: u8) {
        self.output_event.push(byte);
        if !self.buffer_output {
            return;
        }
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
    restore_len: usize,
    buffer_output: bool,
    output_event: Vec<u8>,
    skip: usize,
    chunk_position: usize,
}

impl StdoutReader {
    pub(crate) fn new(stdout: VirtualStdout, offset: usize) -> Self {
        debug_assert!(offset <= stdout.len);
        let buffer_output = stdout.buffer_output;
        Self {
            pending: stdout.newest,
            ordered: None,
            consumed: None,
            len: stdout.len - offset,
            restore_len: stdout.len,
            buffer_output,
            output_event: stdout.output_event,
            skip: offset,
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

    pub(crate) fn skip_step(&mut self) -> bool {
        if self.skip == 0 {
            return false;
        }
        let chunk = self
            .ordered
            .as_ref()
            .expect("stdout offset must leave a chunk to skip");
        if self.skip < chunk.len {
            self.chunk_position = self.skip;
            self.skip = 0;
            return true;
        }
        self.skip -= chunk.len;
        let mut chunk = self.ordered.take().unwrap();
        self.ordered = chunk.previous.take();
        chunk.previous = self.consumed.take();
        self.consumed = Some(chunk);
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
            len: self.restore_len,
            buffer_output: self.buffer_output,
            output_event: self.output_event,
        }
    }
}

pub trait RenderSink {
    fn write(&mut self, meter: &mut Meter<'_>, byte: u8) -> Result<(), Error>;
}

impl RenderSink for VirtualStdout {
    fn write(&mut self, meter: &mut Meter<'_>, byte: u8) -> Result<(), Error> {
        meter.write_stdout(self, byte)
    }
}

#[derive(Debug, Default)]
pub struct TextRenderSink {
    output: Option<Handle>,
}

impl TextRenderSink {
    pub fn new(meter: &mut Meter<'_>) -> Result<Self, Error> {
        Ok(Self {
            output: Some(meter.allocate_string(0)?),
        })
    }

    pub fn take_output(&mut self) -> Result<Handle, Error> {
        self.output
            .take()
            .ok_or_else(|| Error::internal("render output string is missing"))
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(output) = self.output.take() {
            meter.release(output)?;
        }
        Ok(())
    }
}

impl RenderSink for TextRenderSink {
    fn write(&mut self, meter: &mut Meter<'_>, byte: u8) -> Result<(), Error> {
        let output = self
            .output
            .ok_or_else(|| Error::internal("render output string is missing"))?;
        meter.write_render_byte(output, byte)
    }
}

impl crate::trace::Trace for TextRenderSink {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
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

    fn step<S: RenderSink>(
        &mut self,
        stdout: &mut S,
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
                    stdout.write(meter, b'-')?;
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
                stdout.write(meter, b'0' + digit)?;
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
                    stdout.write(meter, b'\n')?;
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

    pub fn step<S: RenderSink>(
        &mut self,
        stdout: &mut S,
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

    pub fn step<S: RenderSink>(
        &mut self,
        stdout: &mut S,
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
                    stdout.write(meter, byte)?;
                    *position += 1;
                } else if *position == length {
                    if self.newline {
                        stdout.write(meter, b'\n')?;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenderKind {
    List,
    Tuple,
    Dict,
    Record,
    Schema,
}

impl RenderKind {
    fn open(self) -> &'static [u8] {
        match self {
            Self::List => b"[",
            Self::Tuple => b"(",
            Self::Dict => b"{",
            Self::Record => b"record(",
            Self::Schema => b"schema(",
        }
    }

    fn close(self) -> &'static [u8] {
        match self {
            Self::List => b"]",
            Self::Tuple => b")",
            Self::Dict => b"}",
            Self::Record | Self::Schema => b")",
        }
    }

    fn cycle(self) -> &'static [u8] {
        match self {
            Self::List => b"[...]",
            Self::Tuple => b"(...)",
            Self::Dict => b"{...}",
            Self::Record => b"record(...)",
            Self::Schema => b"schema(...)",
        }
    }
}

fn ascii_escape_len(codepoint: u32) -> usize {
    if codepoint <= 0xff {
        4
    } else if codepoint <= 0xffff {
        6
    } else {
        10
    }
}

fn ascii_escape_byte(codepoint: u32, index: usize) -> u8 {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if index == 0 {
        return b'\\';
    }
    if index == 1 {
        return if codepoint <= 0xff {
            b'x'
        } else if codepoint <= 0xffff {
            b'u'
        } else {
            b'U'
        };
    }
    let shift = (ascii_escape_len(codepoint) - index - 1) * 4;
    HEX[((codepoint >> shift) & 0xf) as usize]
}

#[derive(Debug)]
struct SequenceFrame {
    handle: Handle,
    kind: RenderKind,
    index: usize,
    length: usize,
    part: u8,
    comma_done: bool,
}

#[derive(Debug)]
struct NameOutput {
    handle: Handle,
    position: usize,
    escape: Option<(u32, usize)>,
}

#[derive(Debug)]
pub struct SequencePrintJob {
    frames: Vec<SequenceFrame>,
    receipt: Option<AllocationReceipt>,
    punctuation: Option<(&'static [u8], usize)>,
    name_output: Option<NameOutput>,
    pending: Option<Box<PrintJob>>,
    next_value: Option<Value>,
    next_contract: Option<Contract>,
    ascii_only: bool,
    trailing_newline: bool,
    newline_done: bool,
    finished: bool,
}

impl SequencePrintJob {
    fn new(
        value: Value,
        meter: &mut Meter<'_>,
        trailing_newline: bool,
        ascii_only: bool,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let bytes = 64 * size_of::<SequenceFrame>() as u64;
        let receipt = meter.allocate_scratch(bytes)?;
        let mut frames = Vec::new();
        if frames.try_reserve_exact(64).is_err() {
            meter.release_scratch(receipt);
            return Err(Error::internal("sequence render stack allocation failed"));
        }
        let (handle, kind, length) = match value {
            Value::List(handle) => (
                handle,
                RenderKind::List,
                meter.sequence(handle)?.elements.len(),
            ),
            Value::Tuple(handle) => (
                handle,
                RenderKind::Tuple,
                meter.sequence(handle)?.elements.len(),
            ),
            Value::Dict(handle) => (handle, RenderKind::Dict, meter.dict(handle)?.len()),
            Value::Record(handle) => (
                handle,
                RenderKind::Record,
                meter.record(handle)?.fields.len(),
            ),
            Value::Schema(handle) => (
                handle,
                RenderKind::Schema,
                meter.schema(handle)?.fields.len(),
            ),
            _ => return Err(Error::internal("container render value is invalid")),
        };
        frames.push(SequenceFrame {
            handle,
            kind,
            index: 0,
            length,
            part: 0,
            comma_done: false,
        });
        Ok(Self {
            frames,
            receipt: Some(receipt),
            punctuation: Some((kind.open(), 0)),
            name_output: None,
            pending: None,
            next_value: None,
            next_contract: None,
            ascii_only,
            trailing_newline,
            newline_done: false,
            finished: false,
        })
    }

    pub(crate) fn disposal_hint(&self) -> usize {
        self.frames.len() + 8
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
        let container = match value {
            Value::List(handle) => Some((
                handle,
                RenderKind::List,
                meter.sequence(handle)?.elements.len(),
            )),
            Value::Tuple(handle) => Some((
                handle,
                RenderKind::Tuple,
                meter.sequence(handle)?.elements.len(),
            )),
            Value::Dict(handle) => Some((handle, RenderKind::Dict, meter.dict(handle)?.len())),
            Value::Record(handle) => Some((
                handle,
                RenderKind::Record,
                meter.record(handle)?.fields.len(),
            )),
            Value::Schema(handle) => Some((
                handle,
                RenderKind::Schema,
                meter.schema(handle)?.fields.len(),
            )),
            _ => None,
        };
        if let Some((handle, kind, length)) = container {
            if let Err(error) = meter.work(1) {
                self.next_value = Some(value);
                return Err(error);
            }
            let active = self.frames.iter().any(|frame| frame.handle == handle);
            if active || self.frames.len() == 64 {
                let text = if active { kind.cycle() } else { b"<max depth>" };
                self.punctuation = Some((text, 0));
            } else {
                self.frames.push(SequenceFrame {
                    handle,
                    kind,
                    index: 0,
                    length,
                    part: 0,
                    comma_done: false,
                });
                self.punctuation = Some((kind.open(), 0));
            }
        } else {
            match PrintJob::nested_with_ascii(value, meter, self.ascii_only) {
                Ok(job) => self.pending = Some(Box::new(job)),
                Err(error) => {
                    self.next_value = Some(value);
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn step<S: RenderSink>(
        &mut self,
        stdout: &mut S,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("sequence print job has already finished"));
        }
        if let Some((bytes, position)) = &mut self.punctuation {
            if *position < bytes.len() {
                stdout.write(meter, bytes[*position])?;
                *position += 1;
                return Ok(Progress::Continue);
            }
            self.punctuation = None;
        }
        if let Some(output) = &mut self.name_output {
            if let Some((codepoint, index)) = output.escape {
                stdout.write(meter, ascii_escape_byte(codepoint, index))?;
                let next = index + 1;
                output.escape = (next < ascii_escape_len(codepoint)).then_some((codepoint, next));
                return Ok(Progress::Continue);
            }
            let bytes = meter.string(output.handle)?.as_bytes();
            if output.position < bytes.len() {
                let byte = bytes[output.position];
                if self.ascii_only && byte >= 0x80 {
                    let (codepoint, width) = decode_codepoint(bytes, output.position)
                        .ok_or_else(|| Error::internal("invalid UTF-8 in rendered field name"))?;
                    stdout.write(meter, b'\\')?;
                    output.position += width;
                    output.escape = Some((codepoint, 1));
                } else {
                    stdout.write(meter, byte)?;
                    output.position += 1;
                }
                return Ok(Progress::Continue);
            }
            self.name_output = None;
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
        if let Some(contract) = self.next_contract.take() {
            match contract {
                Contract::Tag(tag) => self.punctuation = Some((tag.name().as_bytes(), 0)),
                Contract::Schema(handle) => self.start_value(Value::Schema(handle), meter)?,
            }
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
        if frame.kind == RenderKind::Dict && frame.index < frame.length {
            let index = frame.index;
            match frame.part {
                0 => {
                    let key = meter.dict(frame.handle)?.entries[index].key;
                    frame.part = 1;
                    self.next_value = Some(key);
                    if index != 0 {
                        self.punctuation = Some((b", ", 0));
                    }
                }
                1 => {
                    let value = meter.dict(frame.handle)?.entries[index].value;
                    frame.part = 2;
                    self.next_value = Some(value);
                    self.punctuation = Some((b": ", 0));
                }
                _ => {
                    frame.index += 1;
                    frame.part = 0;
                }
            }
            return Ok(Progress::Continue);
        }
        if matches!(frame.kind, RenderKind::Record | RenderKind::Schema)
            && frame.index < frame.length
        {
            let index = frame.index;
            let schema = if frame.kind == RenderKind::Record {
                meter.record(frame.handle)?.schema
            } else {
                frame.handle
            };
            let field = meter.schema(schema)?.fields[index];
            match frame.part {
                0 => {
                    frame.part = 1;
                    self.name_output = Some(NameOutput {
                        handle: field.name,
                        position: 0,
                        escape: None,
                    });
                    if index != 0 {
                        self.punctuation = Some((b", ", 0));
                    }
                }
                1 => {
                    frame.part = 2;
                    if frame.kind == RenderKind::Record {
                        self.next_value = Some(meter.record(frame.handle)?.fields[index]);
                        self.punctuation = Some((b"=", 0));
                    } else {
                        self.next_contract = Some(field.contract);
                        self.punctuation = Some((b": ", 0));
                    }
                }
                _ => {
                    frame.index += 1;
                    frame.part = 0;
                }
            }
            return Ok(Progress::Continue);
        }
        if !matches!(
            frame.kind,
            RenderKind::Dict | RenderKind::Record | RenderKind::Schema
        ) && frame.index < frame.length
        {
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
        if frame.kind == RenderKind::Tuple && frame.length == 1 && !frame.comma_done {
            frame.comma_done = true;
            self.punctuation = Some((b",", 0));
            return Ok(Progress::Continue);
        }
        let kind = frame.kind;
        self.frames.pop();
        self.punctuation = Some((kind.close(), 0));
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
        ascii_escape: Option<(u32, usize)>,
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
    ascii_only: bool,
    finished: bool,
}

impl PrintJob {
    pub fn new(value: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Self::with_mode(value, meter, true, false, false)
    }

    pub fn nested_with_ascii(
        value: Value,
        meter: &mut Meter<'_>,
        ascii_only: bool,
    ) -> Result<Self, Error> {
        Self::with_mode(value, meter, false, true, ascii_only)
    }

    pub fn render(value: Value, meter: &mut Meter<'_>, repr: bool) -> Result<Self, Error> {
        Self::render_mode(value, meter, repr, false)
    }

    pub fn render_mode(
        value: Value,
        meter: &mut Meter<'_>,
        repr: bool,
        ascii_only: bool,
    ) -> Result<Self, Error> {
        Self::with_mode(value, meter, false, repr, ascii_only)
    }

    fn with_mode(
        value: Value,
        meter: &mut Meter<'_>,
        trailing_newline: bool,
        repr_strings: bool,
        ascii_only: bool,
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
                        ascii_escape: None,
                    }
                }
                Value::List(_)
                | Value::Tuple(_)
                | Value::Dict(_)
                | Value::Record(_)
                | Value::Schema(_) => ValuePrintPhase::Sequence(Box::new(SequencePrintJob::new(
                    value,
                    meter,
                    trailing_newline,
                    ascii_only,
                )?)),
                Value::Function(_) | Value::Vm(_) | Value::Vfs(_) | Value::Module(_) => {
                    meter.work(1)?;
                    ValuePrintPhase::Scalar {
                        bytes: match value {
                            Value::Function(_) => b"<function>",
                            Value::Vm(_) => b"<VM>",
                            Value::Vfs(_) => b"<VFS>",
                            Value::Module(_) => b"<module>",
                            _ => unreachable!(),
                        },
                        position: 0,
                    }
                }
            };
        Ok(Self {
            phase,
            trailing_newline,
            repr_strings,
            ascii_only,
            finished: false,
        })
    }

    pub(crate) fn disposal_hint(&self) -> usize {
        match &self.phase {
            ValuePrintPhase::Sequence(job) => job.disposal_hint() + 4,
            _ => 8,
        }
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            ValuePrintPhase::Scalar { .. } | ValuePrintPhase::String { .. } => Ok(()),
            ValuePrintPhase::Decimal(job) => job.abort(meter),
            ValuePrintPhase::Float(job) => job.abort(meter),
            ValuePrintPhase::Sequence(job) => job.abort(meter),
        }
    }

    pub fn step<S: RenderSink>(
        &mut self,
        stdout: &mut S,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<()>, Error> {
        if self.finished {
            return Err(Error::internal("print job has already finished"));
        }
        match &mut self.phase {
            ValuePrintPhase::Scalar { bytes, position } => {
                if *position < bytes.len() {
                    stdout.write(meter, bytes[*position])?;
                    *position += 1;
                } else if *position == bytes.len() && self.trailing_newline {
                    stdout.write(meter, b'\n')?;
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
                ascii_escape,
            } => {
                if let Some(escaped) = *escape {
                    stdout.write(meter, escaped)?;
                    *escape = None;
                    return Ok(Progress::Continue);
                }
                if let Some((codepoint, index)) = *ascii_escape {
                    stdout.write(meter, ascii_escape_byte(codepoint, index))?;
                    let next = index + 1;
                    *ascii_escape =
                        (next < ascii_escape_len(codepoint)).then_some((codepoint, next));
                    return Ok(Progress::Continue);
                }
                if self.repr_strings && !*opened {
                    stdout.write(meter, b'\'')?;
                    *opened = true;
                    return Ok(Progress::Continue);
                }
                let string = meter.string(*handle)?;
                if *position < string.bytes.len() {
                    let byte = string.bytes[*position];
                    if self.ascii_only && byte >= 0x80 {
                        let (codepoint, width) = decode_codepoint(&string.bytes, *position)
                            .ok_or_else(|| Error::internal("invalid UTF-8 in ASCII rendering"))?;
                        stdout.write(meter, b'\\')?;
                        *position += width;
                        *ascii_escape = Some((codepoint, 1));
                    } else if self.repr_strings
                        && matches!(byte, b'\n' | b'\r' | b'\t' | b'\\' | b'\'')
                    {
                        let escaped = match byte {
                            b'\n' => b'n',
                            b'\r' => b'r',
                            b'\t' => b't',
                            b'\\' => b'\\',
                            b'\'' => b'\'',
                            _ => unreachable!(),
                        };
                        stdout.write(meter, b'\\')?;
                        *position += 1;
                        *escape = Some(escaped);
                    } else {
                        stdout.write(meter, byte)?;
                        *position += 1;
                    }
                } else if self.repr_strings && !*closed {
                    stdout.write(meter, b'\'')?;
                    *closed = true;
                } else if self.trailing_newline {
                    stdout.write(meter, b'\n')?;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallPrintPhase {
    Collect,
    Value,
    Separator,
    End,
    Commit,
    Done,
}

#[derive(Debug)]
struct CallPrintText {
    handle: Option<Handle>,
    static_bytes: &'static [u8],
    position: usize,
}

impl CallPrintText {
    fn new(handle: Option<Handle>, static_bytes: &'static [u8]) -> Self {
        Self {
            handle,
            static_bytes,
            position: 0,
        }
    }
}

enum CallPrintSink<'a> {
    Stdout(&'a mut VirtualStdout),
    Capture(&'a mut TextRenderSink),
}

impl RenderSink for CallPrintSink<'_> {
    fn write(&mut self, meter: &mut Meter<'_>, byte: u8) -> Result<(), Error> {
        match self {
            Self::Stdout(stdout) => stdout.write(meter, byte),
            Self::Capture(capture) => capture.write(meter, byte),
        }
    }
}

#[derive(Debug)]
pub struct PrintCallJob {
    operands_start: u32,
    operands_len: u32,
    positionals: Handle,
    positionals_released: bool,
    separator: Option<Handle>,
    ending: Option<Handle>,
    separator_seen: bool,
    ending_seen: bool,
    operand_index: u32,
    mapping_index: usize,
    expansion: Option<NextJob>,
    pending_expanded: Option<Value>,
    append: Option<ListAppendJob>,
    append_expanded: bool,
    created: Vec<Handle>,
    index: u32,
    phase: CallPrintPhase,
    pending: Option<PrintJob>,
    text: Option<CallPrintText>,
    capture: Option<TextRenderSink>,
    callback_text: Option<Handle>,
    commit_position: usize,
    finished: bool,
}

impl PrintCallJob {
    pub fn new(
        operands_start: u32,
        operands_len: u32,
        capture_output: bool,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let positionals = meter.allocate_sequence(SequenceKind::List, operands_len as usize)?;
        let capture = if capture_output {
            match TextRenderSink::new(meter) {
                Ok(sink) => Some(sink),
                Err(error) => {
                    meter.release(positionals)?;
                    return Err(error);
                }
            }
        } else {
            None
        };
        let mut created = Vec::new();
        if created
            .try_reserve_exact(operands_len as usize + 4)
            .is_err()
        {
            if let Some(capture) = capture {
                capture.abort(meter)?;
            }
            meter.release(positionals)?;
            return Err(Error::internal("print ownership allocation failed"));
        }
        Ok(Self {
            operands_start,
            operands_len,
            positionals,
            positionals_released: false,
            separator: None,
            ending: None,
            separator_seen: false,
            ending_seen: false,
            operand_index: 0,
            mapping_index: 0,
            expansion: None,
            pending_expanded: None,
            append: None,
            append_expanded: false,
            created,
            index: 0,
            phase: CallPrintPhase::Collect,
            pending: None,
            text: None,
            capture,
            callback_text: None,
            commit_position: 0,
            finished: false,
        })
    }

    pub(crate) fn disposal_hint(&self) -> usize {
        self.created.len() + 16 + self.pending.as_ref().map_or(0, |job| job.disposal_hint())
    }

    fn set_keyword(
        &mut self,
        key: Value,
        value: Value,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        meter.work(1)?;
        let key = key
            .as_string()
            .ok_or_else(|| Error::type_error("keyword keys must be strings"))?;
        let bytes = &meter.string(key)?.bytes;
        let separator = bytes.as_slice() == b"sep";
        let ending = bytes.as_slice() == b"end";
        if !separator && !ending {
            return Err(Error::type_error("invalid arguments for print"));
        }
        let seen = if separator {
            &mut self.separator_seen
        } else {
            &mut self.ending_seen
        };
        if *seen {
            return Err(Error::arity(
                "print keyword argument was provided more than once",
            ));
        }
        *seen = true;
        let value = value.as_string().ok_or_else(|| {
            Error::type_error(if separator {
                "print() sep must be str"
            } else {
                "print() end must be str"
            })
        })?;
        if separator {
            self.separator = Some(value);
        } else {
            self.ending = Some(value);
        }
        Ok(())
    }

    fn operand(
        &self,
        registers: &[Option<Value>],
        operands: &[CallOperand],
    ) -> Result<(CallArgumentKind, Value, Option<u32>), Error> {
        let operand = operands
            .get((self.operands_start + self.operand_index) as usize)
            .copied()
            .ok_or_else(|| Error::internal("print operand is out of bounds"))?;
        let value = registers
            .get(operand.register as usize)
            .copied()
            .flatten()
            .ok_or_else(|| Error::name("undefined print argument at runtime"))?;
        let key = match operand.kind {
            CallArgumentKind::Keyword { key, .. } => Some(key),
            _ => None,
        };
        Ok((operand.kind, value, key))
    }

    fn collect_step(
        &mut self,
        registers: &[Option<Value>],
        operands: &[CallOperand],
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if let Some(job) = &mut self.append {
            if job.step(meter)? == Progress::Done(()) {
                self.append = None;
                if !self.append_expanded {
                    self.operand_index += 1;
                }
            }
            return Ok(());
        }
        if self.operand_index == self.operands_len {
            self.phase = CallPrintPhase::Value;
            return Ok(());
        }
        let (kind, value, keyword) = self.operand(registers, operands)?;
        match kind {
            CallArgumentKind::Positional => {
                self.append_expanded = false;
                self.append = Some(ListAppendJob::new(self.positionals, value, meter)?);
            }
            CallArgumentKind::Keyword { .. } => {
                let register =
                    keyword.ok_or_else(|| Error::internal("print keyword is missing"))?;
                let key = registers
                    .get(register as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| Error::name("undefined keyword name at runtime"))?;
                self.set_keyword(key, value, meter)?;
                self.operand_index += 1;
            }
            CallArgumentKind::ExpandSequence => {
                if self.expansion.is_none() {
                    self.expansion = Some(NextJob::new(value, meter)?);
                    return Ok(());
                }
                if let Some(item) = self.pending_expanded.take() {
                    self.append_expanded = true;
                    self.append = Some(ListAppendJob::new(self.positionals, item, meter)?);
                    return Ok(());
                }
                match self.expansion.as_mut().unwrap().step(meter)? {
                    Progress::Continue => {}
                    Progress::Done(ReturnPayload::Vacuum) => {
                        let job = self.expansion.take().unwrap();
                        job.abort(meter)?;
                        self.operand_index += 1;
                    }
                    Progress::Done(ReturnPayload::Value(item)) => {
                        if let Some(created) = self.expansion.as_mut().unwrap().take_created() {
                            self.created.push(created);
                        }
                        self.pending_expanded = Some(item);
                    }
                }
            }
            CallArgumentKind::ExpandMapping => {
                let source = value
                    .as_dict()
                    .ok_or_else(|| Error::type_error("** expansion requires a dict"))?;
                let entry = meter
                    .dict(source)?
                    .entries
                    .get(self.mapping_index)
                    .map(|entry| (entry.key, entry.value));
                if let Some((key, item)) = entry {
                    self.mapping_index += 1;
                    self.set_keyword(key, item, meter)?;
                } else {
                    self.operand_index += 1;
                    self.mapping_index = 0;
                }
            }
        }
        Ok(())
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.pending.take() {
            job.abort(meter)?;
        }
        if let Some(job) = self.append.take() {
            job.abort(meter)?;
        }
        if let Some(job) = self.expansion.take() {
            job.abort(meter)?;
        }
        for handle in self.created.drain(..) {
            meter.release(handle)?;
        }
        if let Some(capture) = self.capture.take() {
            capture.abort(meter)?;
        }
        if let Some(text) = self.callback_text.take() {
            meter.release(text)?;
        }
        if self.positionals_released {
            Ok(())
        } else {
            meter.release(self.positionals)
        }
    }

    pub fn step_with(
        &mut self,
        stdout: &mut VirtualStdout,
        registers: &[Option<Value>],
        operands: &[CallOperand],
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Option<Handle>>, Error> {
        if self.finished {
            return Err(Error::internal("print call job has already finished"));
        }
        if self.phase == CallPrintPhase::Collect {
            self.collect_step(registers, operands, meter)?;
            return Ok(Progress::Continue);
        }
        if let Some(job) = &mut self.pending {
            let mut sink = match &mut self.capture {
                Some(capture) => CallPrintSink::Capture(capture),
                None => CallPrintSink::Stdout(stdout),
            };
            if let Progress::Done(()) = job.step(&mut sink, meter)? {
                self.pending = None;
                self.phase =
                    if (self.index as usize) < meter.sequence(self.positionals)?.elements.len() {
                        CallPrintPhase::Separator
                    } else {
                        CallPrintPhase::End
                    };
            }
            return Ok(Progress::Continue);
        }
        if let Some(text) = &mut self.text {
            let length = if let Some(handle) = text.handle {
                meter.string(handle)?.bytes.len()
            } else {
                text.static_bytes.len()
            };
            if text.position == length {
                self.text = None;
                return Ok(Progress::Continue);
            }
            let (byte, done) = if let Some(handle) = text.handle {
                let bytes = &meter.string(handle)?.bytes;
                (bytes[text.position], text.position + 1 == length)
            } else {
                (
                    text.static_bytes[text.position],
                    text.position + 1 == length,
                )
            };
            let mut sink = match &mut self.capture {
                Some(capture) => CallPrintSink::Capture(capture),
                None => CallPrintSink::Stdout(stdout),
            };
            sink.write(meter, byte)?;
            text.position += 1;
            if done {
                self.text = None;
            }
            return Ok(Progress::Continue);
        }
        match self.phase {
            CallPrintPhase::Collect => unreachable!(),
            CallPrintPhase::Value
                if (self.index as usize) < meter.sequence(self.positionals)?.elements.len() =>
            {
                let value = meter.sequence(self.positionals)?.elements[self.index as usize];
                self.index += 1;
                self.pending = Some(PrintJob::render(value, meter, false)?);
                Ok(Progress::Continue)
            }
            CallPrintPhase::Value => {
                self.phase = CallPrintPhase::End;
                Ok(Progress::Continue)
            }
            CallPrintPhase::Separator => {
                self.text = Some(CallPrintText::new(self.separator, b" "));
                self.phase = CallPrintPhase::Value;
                Ok(Progress::Continue)
            }
            CallPrintPhase::End => {
                self.text = Some(CallPrintText::new(self.ending, b"\n"));
                self.phase = CallPrintPhase::Done;
                Ok(Progress::Continue)
            }
            CallPrintPhase::Commit => {
                let text = self
                    .callback_text
                    .ok_or_else(|| Error::internal("output writer text is missing"))?;
                let bytes = &meter.string(text)?.bytes;
                if self.commit_position < bytes.len() {
                    let byte = bytes[self.commit_position];
                    stdout.write(meter, byte)?;
                    self.commit_position += 1;
                    return Ok(Progress::Continue);
                }
                self.finished = true;
                Ok(Progress::Done(self.callback_text))
            }
            CallPrintPhase::Done => {
                if let Some(handle) = self.created.pop() {
                    meter.release(handle)?;
                    return Ok(Progress::Continue);
                }
                if !self.positionals_released {
                    meter.release(self.positionals)?;
                    self.positionals_released = true;
                    return Ok(Progress::Continue);
                }
                if let Some(capture) = &mut self.capture {
                    self.callback_text = Some(capture.take_output()?);
                    self.phase = CallPrintPhase::Commit;
                    return Ok(Progress::Continue);
                }
                self.finished = true;
                Ok(Progress::Done(None))
            }
        }
    }
}

impl crate::trace::Trace for PrintCallJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if !self.positionals_released {
            self.positionals.trace_handles(visitor);
        }
        self.separator.trace_handles(visitor);
        self.ending.trace_handles(visitor);
        self.expansion.trace_handles(visitor);
        self.pending_expanded.trace_handles(visitor);
        self.append.trace_handles(visitor);
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
        self.pending.trace_handles(visitor);
        if let Some(handle) = self.text.as_ref().and_then(|text| text.handle) {
            handle.trace_handles(visitor);
        }
        self.capture.trace_handles(visitor);
        self.callback_text.trace_handles(visitor);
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
        if let Some(ref output) = self.name_output {
            output.handle.trace_handles(visitor);
        }
        if let Some(contract) = self.next_contract {
            contract.trace_handles(visitor);
        }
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

#[cfg(test)]
mod tests {
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::error::ResourceKind;
    use crate::job::Progress;
    use crate::output::{PrintJob, TextRenderSink};
    use crate::vm::RegisterVm;

    #[test]
    fn denied_repr_bytes_resume_without_losing_escape_positions() {
        let unlimited = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        let mut kernel = Kernel::new(unlimited);
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "value = 'abc\\n\\\\' * 30\n",
                CompileLimits::default(),
            )
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let value = vm.register(&program, "value").unwrap();
        let input = meter
            .string(value.as_string().unwrap())
            .unwrap()
            .bytes
            .clone();
        let mut expected = vec![b'\''];
        for byte in input {
            match byte {
                b'\n' => expected.extend_from_slice(b"\\n"),
                b'\\' => expected.extend_from_slice(b"\\\\"),
                byte => expected.push(byte),
            }
        }
        expected.push(b'\'');
        let mut sink = TextRenderSink::new(&mut meter).unwrap();
        let mut job = PrintJob::render(value, &mut meter, true).unwrap();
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
            match job.step(&mut sink, &mut meter) {
                Ok(Progress::Done(())) => {
                    meter.ledger.set_limits_for_test(root, unlimited);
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
        let output = sink.take_output().unwrap();
        assert_eq!(meter.string(output).unwrap().bytes, expected);
        assert_eq!(meter.account_output_octets(root).unwrap(), 0);
        meter.release(output).unwrap();
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
