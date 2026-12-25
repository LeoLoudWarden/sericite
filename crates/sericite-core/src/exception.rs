use crate::accounting::Meter;
use crate::error::{Error, ErrorKind};
use crate::heap::{Handle, SchemaField};
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::{Contract, ContractTag, SequenceKind, Value};

#[derive(Debug)]
pub(crate) struct RaiseJob {
    source: Handle,
    text: Vec<u8>,
    position: usize,
}

impl RaiseJob {
    pub(crate) fn new(source: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let source = source
            .as_string()
            .ok_or_else(|| Error::type_error("raise requires a string message"))?;
        let mut text = Vec::new();
        text.try_reserve_exact(meter.string(source)?.bytes.len())
            .map_err(|_| Error::internal("raise message allocation failed"))?;
        Ok(Self {
            source,
            text,
            position: 0,
        })
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Error>, Error> {
        let byte = meter.string(self.source)?.bytes.get(self.position).copied();
        if let Some(byte) = byte {
            meter.work(1)?;
            self.text.push(byte);
            self.position += 1;
            return Ok(Progress::Continue);
        }
        let text = String::from_utf8(std::mem::take(&mut self.text))
            .map_err(|_| Error::internal("raise message is not valid UTF-8"))?;
        Ok(Progress::Done(
            Error::new(ErrorKind::RaiseError, "script raised an error").with_diagnostic(text),
        ))
    }
}

impl Trace for RaiseJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub(crate) struct BareRaiseJob {
    scopes_start: usize,
    remaining: usize,
}

impl BareRaiseJob {
    pub(crate) fn new(
        scopes_start: u32,
        scopes_len: u32,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        Ok(Self {
            scopes_start: scopes_start as usize,
            remaining: scopes_len as usize,
        })
    }

    pub(crate) fn step(
        &mut self,
        errors: &[Option<Error>],
        operands: &[u32],
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Error>, Error> {
        if self.remaining == 0 {
            return Ok(Progress::Done(Error::new(
                ErrorKind::RaiseError,
                "no active exception to reraise",
            )));
        }
        meter.work(1)?;
        self.remaining -= 1;
        let slot = operands
            .get(self.scopes_start + self.remaining)
            .copied()
            .ok_or_else(|| Error::internal("exception scope operand is out of bounds"))?;
        if let Some(error) = errors.get(slot as usize).and_then(Option::as_ref).cloned() {
            return Ok(Progress::Done(error));
        }
        Ok(Progress::Continue)
    }
}

#[derive(Debug, Clone, Copy)]
enum TextSource {
    Static(&'static str),
    Kind,
    Message,
    Function(usize),
}

#[derive(Debug)]
struct TextCopy {
    output: Handle,
    source: TextSource,
    position: usize,
}

#[derive(Debug, Clone, Copy)]
enum RecordPhase {
    ErrorSchema,
    ErrorSchemaField(usize),
    Frames,
    FrameSchema(usize),
    FrameSchemaField(usize, usize),
    FrameRecord(usize),
    FrameFunction(usize),
    FrameLine(usize),
    FrameAppend(usize),
    Kind,
    Message,
    ErrorRecord,
    ErrorField(usize),
    Done,
}

#[derive(Debug)]
pub(crate) struct ExceptionRecordJob {
    error: Error,
    phase: RecordPhase,
    created: Vec<Handle>,
    copy: Option<TextCopy>,
    completed: Option<Handle>,
    error_schema: Option<Handle>,
    frame_schema: Option<Handle>,
    frame_record: Option<Handle>,
    frames: Option<Handle>,
    kind: Option<Handle>,
    message: Option<Handle>,
    output: Option<Handle>,
}

impl ExceptionRecordJob {
    pub(crate) fn new(error: Error) -> Self {
        Self {
            error,
            phase: RecordPhase::ErrorSchema,
            created: Vec::new(),
            copy: None,
            completed: None,
            error_schema: None,
            frame_schema: None,
            frame_record: None,
            frames: None,
            kind: None,
            message: None,
            output: None,
        }
    }

    fn allocate_string(
        &mut self,
        source: TextSource,
        capacity: usize,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let output = meter.allocate_string(capacity)?;
        self.created.push(output);
        self.copy = Some(TextCopy {
            output,
            source,
            position: 0,
        });
        Ok(())
    }

    fn copy_step(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let copy = self
            .copy
            .as_ref()
            .ok_or_else(|| Error::internal("exception text copy is missing"))?;
        let bytes = match copy.source {
            TextSource::Static(text) => text.as_bytes(),
            TextSource::Kind => self.error.kind.as_str().as_bytes(),
            TextSource::Message => self.error.text().as_bytes(),
            TextSource::Function(index) => self.error.frames[index].function.as_bytes(),
        };
        let Some(byte) = bytes.get(copy.position).copied() else {
            self.completed = Some(copy.output);
            self.copy = None;
            return Ok(());
        };
        let output = copy.output;
        if byte & 0xc0 != 0x80 {
            let codepoints = meter.string(output)?.len() + 1;
            meter.check_text_codepoints(codepoints)?;
        }
        meter.work(1)?;
        let string = meter.string_mut(output)?;
        if byte & 0xc0 != 0x80 {
            string.codepoints += 1;
        }
        string.bytes.push(byte);
        self.copy
            .as_mut()
            .ok_or_else(|| Error::internal("exception text copy is missing"))?
            .position += 1;
        Ok(())
    }

    fn add_schema_field(
        &mut self,
        schema: Handle,
        contract: Contract,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let name = self
            .completed
            .take()
            .ok_or_else(|| Error::internal("completed exception text is missing"))?;
        meter.work(1)?;
        meter
            .schema_mut(schema)?
            .fields
            .push(SchemaField { name, contract });
        Ok(())
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Handle>, Error> {
        if self.copy.is_some() {
            self.copy_step(meter)?;
            return Ok(Progress::Continue);
        }
        match self.phase {
            RecordPhase::ErrorSchema => {
                let schema = meter.allocate_schema(3)?;
                self.created.push(schema);
                self.error_schema = Some(schema);
                self.phase = RecordPhase::ErrorSchemaField(0);
            }
            RecordPhase::ErrorSchemaField(index) => {
                if index == 3 {
                    self.phase = RecordPhase::Frames;
                    return Ok(Progress::Continue);
                }
                let name = ["kind", "message", "frames"][index];
                let contract = [ContractTag::Str, ContractTag::Str, ContractTag::List][index];
                if self.completed.is_some() {
                    self.add_schema_field(
                        self.error_schema
                            .ok_or_else(|| Error::internal("exception error schema is missing"))?,
                        Contract::Atom(contract),
                        meter,
                    )?;
                    self.phase = RecordPhase::ErrorSchemaField(index + 1);
                } else {
                    self.allocate_string(TextSource::Static(name), name.len(), meter)?;
                }
            }
            RecordPhase::Frames => {
                let frames =
                    meter.allocate_sequence(SequenceKind::List, self.error.frames.len())?;
                self.created.push(frames);
                self.frames = Some(frames);
                self.phase = if self.error.frames.is_empty() {
                    RecordPhase::Kind
                } else {
                    RecordPhase::FrameSchema(0)
                };
            }
            RecordPhase::FrameSchema(index) => {
                let schema = meter.allocate_schema(2)?;
                self.created.push(schema);
                self.frame_schema = Some(schema);
                self.phase = RecordPhase::FrameSchemaField(index, 0);
            }
            RecordPhase::FrameSchemaField(index, field) => {
                if field == 2 {
                    self.phase = RecordPhase::FrameRecord(index);
                    return Ok(Progress::Continue);
                }
                let name = ["function", "line"][field];
                let contract = [ContractTag::Str, ContractTag::Any][field];
                if self.completed.is_some() {
                    self.add_schema_field(
                        self.frame_schema
                            .ok_or_else(|| Error::internal("exception frame schema is missing"))?,
                        Contract::Atom(contract),
                        meter,
                    )?;
                    self.phase = RecordPhase::FrameSchemaField(index, field + 1);
                } else {
                    self.allocate_string(TextSource::Static(name), name.len(), meter)?;
                }
            }
            RecordPhase::FrameRecord(index) => {
                let record = meter.allocate_record(
                    self.frame_schema
                        .ok_or_else(|| Error::internal("exception frame schema is missing"))?,
                    2,
                )?;
                self.created.push(record);
                self.frame_record = Some(record);
                self.phase = RecordPhase::FrameFunction(index);
            }
            RecordPhase::FrameFunction(index) => {
                if self.completed.is_none() {
                    let length = self.error.frames[index].function.len();
                    self.allocate_string(TextSource::Function(index), length, meter)?;
                } else {
                    let function = self
                        .completed
                        .take()
                        .ok_or_else(|| Error::internal("completed exception text is missing"))?;
                    meter.work(1)?;
                    meter
                        .record_mut(
                            self.frame_record.ok_or_else(|| {
                                Error::internal("exception frame record is missing")
                            })?,
                        )?
                        .fields
                        .push(Value::String(function));
                    self.phase = RecordPhase::FrameLine(index);
                }
            }
            RecordPhase::FrameLine(index) => {
                meter.work(1)?;
                let line = self.error.frames[index].line;
                if let Some(line) = line {
                    let value = meter.allocate_bigint(1)?;
                    self.created.push(value);
                    meter.bigint_mut(value)?.limbs.push(line);
                    meter
                        .record_mut(
                            self.frame_record.ok_or_else(|| {
                                Error::internal("exception frame record is missing")
                            })?,
                        )?
                        .fields
                        .push(Value::BigInt(value));
                } else {
                    meter
                        .record_mut(
                            self.frame_record.ok_or_else(|| {
                                Error::internal("exception frame record is missing")
                            })?,
                        )?
                        .fields
                        .push(Value::None);
                }
                self.phase = RecordPhase::FrameAppend(index);
            }
            RecordPhase::FrameAppend(index) => {
                meter.work(1)?;
                let record = self
                    .frame_record
                    .take()
                    .ok_or_else(|| Error::internal("exception frame record is missing"))?;
                meter
                    .sequence_mut(
                        self.frames
                            .ok_or_else(|| Error::internal("exception frame list is missing"))?,
                    )?
                    .elements
                    .push(Value::Record(record));
                self.frame_schema = None;
                let next = index + 1;
                self.phase = if next == self.error.frames.len() {
                    RecordPhase::Kind
                } else {
                    RecordPhase::FrameSchema(next)
                };
            }
            RecordPhase::Kind => {
                if self.completed.is_none() {
                    self.allocate_string(TextSource::Kind, self.error.kind.as_str().len(), meter)?;
                } else {
                    self.kind = self.completed.take();
                    self.phase = RecordPhase::Message;
                }
            }
            RecordPhase::Message => {
                if self.completed.is_none() {
                    self.allocate_string(TextSource::Message, self.error.text().len(), meter)?;
                } else {
                    self.message = self.completed.take();
                    self.phase = RecordPhase::ErrorRecord;
                }
            }
            RecordPhase::ErrorRecord => {
                let record = meter.allocate_record(
                    self.error_schema
                        .ok_or_else(|| Error::internal("exception error schema is missing"))?,
                    3,
                )?;
                self.created.push(record);
                self.output = Some(record);
                self.phase = RecordPhase::ErrorField(0);
            }
            RecordPhase::ErrorField(index) => {
                let output = self
                    .output
                    .ok_or_else(|| Error::internal("exception output record is missing"))?;
                if index == 3 {
                    self.phase = RecordPhase::Done;
                    return Ok(Progress::Done(output));
                }
                meter.work(1)?;
                let value = [
                    Value::String(
                        self.kind
                            .ok_or_else(|| Error::internal("exception kind text is missing"))?,
                    ),
                    Value::String(
                        self.message
                            .ok_or_else(|| Error::internal("exception message text is missing"))?,
                    ),
                    Value::List(
                        self.frames
                            .ok_or_else(|| Error::internal("exception frame list is missing"))?,
                    ),
                ][index];
                meter.record_mut(output)?.fields.push(value);
                self.phase = RecordPhase::ErrorField(index + 1);
            }
            RecordPhase::Done => {
                return Err(Error::internal("exception record job has already finished"));
            }
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn created_len(&self) -> usize {
        self.created.len()
    }

    pub(crate) fn take_created(&mut self) -> Vec<Handle> {
        std::mem::take(&mut self.created)
    }

    pub(crate) fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for handle in self.created {
            if meter.is_live(handle) {
                meter.release(handle)?;
            }
        }
        Ok(())
    }
}

impl Trace for ExceptionRecordJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
    }
}
