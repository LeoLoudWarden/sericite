use crate::Kernel;
use crate::accounting::{AccountId, Meter};
use crate::decimal::{DecimalRenderJob, DecimalText};
use crate::error::Error;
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
    finished: bool,
}

impl DecimalOutputJob {
    fn new(text: DecimalText) -> Self {
        Self {
            text: Some(text),
            phase: OutputPhase::Start,
            chunk: 0,
            value: 0,
            divisor: 1,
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
                meter.write_stdout(stdout, b'\n')?;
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
    finished: bool,
}

impl DecimalPrintJob {
    pub fn new(input: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Ok(Self {
            phase: PrintPhase::Render(DecimalRenderJob::new(input, meter)?),
            finished: false,
        })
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
                    self.phase = PrintPhase::Write(DecimalOutputJob::new(text));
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
enum ValuePrintPhase {
    Scalar {
        bytes: &'static [u8],
        position: usize,
    },
    String {
        handle: Handle,
        position: usize,
    },
    Decimal(DecimalPrintJob),
}

#[derive(Debug)]
pub struct PrintJob {
    phase: ValuePrintPhase,
    finished: bool,
}

impl PrintJob {
    pub fn new(value: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let phase = match value {
            Value::BigInt(handle) => ValuePrintPhase::Decimal(DecimalPrintJob::new(handle, meter)?),
            Value::None => {
                meter.work(1)?;
                ValuePrintPhase::Scalar {
                    bytes: b"None\n",
                    position: 0,
                }
            }
            Value::Bool(value) => {
                meter.work(1)?;
                ValuePrintPhase::Scalar {
                    bytes: if value { b"True\n" } else { b"False\n" },
                    position: 0,
                }
            }
            Value::String(handle) => {
                meter.work(1)?;
                ValuePrintPhase::String {
                    handle,
                    position: 0,
                }
            }
            Value::Vm(_) => {
                meter.work(1)?;
                ValuePrintPhase::Scalar {
                    bytes: b"<VM>\n",
                    position: 0,
                }
            }
        };
        Ok(Self {
            phase,
            finished: false,
        })
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            ValuePrintPhase::Scalar { .. } | ValuePrintPhase::String { .. } => Ok(()),
            ValuePrintPhase::Decimal(job) => job.abort(meter),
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
                if *position == bytes.len() {
                    self.finished = true;
                    return Ok(Progress::Done(()));
                }
                meter.write_stdout(stdout, bytes[*position])?;
                *position += 1;
                Ok(Progress::Continue)
            }
            ValuePrintPhase::String { handle, position } => {
                let string = meter.string(*handle)?;
                if *position < string.bytes.len() {
                    meter.write_stdout(stdout, string.bytes[*position])?;
                    *position += 1;
                } else if *position == string.bytes.len() {
                    meter.write_stdout(stdout, b'\n')?;
                    *position += 1;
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
