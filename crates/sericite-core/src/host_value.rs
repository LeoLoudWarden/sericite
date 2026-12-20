#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented
)]

use crate::accounting::Meter;
use crate::dict::DictAccessJob;
use crate::error::{Error, ErrorKind};
use crate::heap::Handle;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::{SequenceKind, Value};

pub const MAGIC: &[u8] = b"SCV1";
const MAX_DEPTH: u32 = 64;
const MAX_NODES: u64 = 100_000;

fn addon_error(message: &'static str) -> Error {
    Error::new(ErrorKind::AddonError, message)
}

fn write_u32(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn write_u64(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

pub fn write_text(output: &mut Vec<u8>, value: &str) {
    write_u32(output, value.len() as u32);
    output.extend_from_slice(value.as_bytes());
}

#[derive(Debug)]
enum EncodeTask {
    Value(Value, u32),
    Envelope(Value),
    String(Handle, usize),
    BigInt(Handle, usize),
    Sequence(Handle, usize, u32),
    Dict(Handle, usize, u32),
}

#[derive(Debug)]
pub struct ValueEncoder {
    tasks: Vec<EncodeTask>,
    pub output: Vec<u8>,
    nodes: u64,
}

impl ValueEncoder {
    pub fn new(values: &[Value]) -> Self {
        let mut tasks = Vec::new();
        for &value in values.iter().rev() {
            tasks.push(EncodeTask::Value(value, 0));
        }
        Self {
            tasks,
            output: MAGIC.to_vec(),
            nodes: 0,
        }
    }

    pub fn new_host_call(
        call_id: u64,
        callback_id: u64,
        name: &str,
        positionals: Handle,
        keywords: Handle,
    ) -> Self {
        let mut output = MAGIC.to_vec();
        output.push(1);
        output.extend_from_slice(&call_id.to_le_bytes());
        output.extend_from_slice(&callback_id.to_le_bytes());
        write_text(&mut output, name);
        Self {
            tasks: vec![
                EncodeTask::Envelope(Value::Dict(keywords)),
                EncodeTask::Envelope(Value::List(positionals)),
            ],
            output,
            nodes: 0,
        }
    }

    fn check_nodes(&mut self) -> Result<(), Error> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(addon_error("host value exceeds its node budget"));
        }
        Ok(())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        let Some(task) = self.tasks.pop() else {
            return Ok(true);
        };
        match task {
            EncodeTask::Value(value, depth) => {
                meter.work(1)?;
                self.check_nodes()?;
                if depth > MAX_DEPTH
                    || (depth == MAX_DEPTH
                        && matches!(value, Value::List(_) | Value::Tuple(_) | Value::Dict(_)))
                {
                    return Err(addon_error("host value nesting is too deep"));
                }
                match value {
                    Value::None => self.output.push(0),
                    Value::Bool(value) => self.output.push(if value { 2 } else { 1 }),
                    Value::Float(bits) => {
                        self.output.push(4);
                        write_u64(&mut self.output, bits);
                    }
                    Value::BigInt(handle) => {
                        let value = meter.bigint(handle)?;
                        self.output.push(3);
                        self.output.push(value.negative as u8);
                        write_u32(&mut self.output, (value.limbs.len() * 4) as u32);
                        if !value.limbs.is_empty() {
                            self.tasks.push(EncodeTask::BigInt(handle, 0));
                        }
                    }
                    Value::String(handle) => {
                        let value = meter.string(handle)?;
                        self.output.push(5);
                        write_u32(&mut self.output, value.bytes.len() as u32);
                        if !value.bytes.is_empty() {
                            self.tasks.push(EncodeTask::String(handle, 0));
                        }
                    }
                    Value::List(handle) | Value::Tuple(handle) => {
                        let (kind, length) = {
                            let sequence = meter.sequence(handle)?;
                            (sequence.kind, sequence.elements.len())
                        };
                        self.output
                            .push(if kind == SequenceKind::List { 6 } else { 7 });
                        write_u32(&mut self.output, length as u32);
                        self.tasks.push(EncodeTask::Sequence(handle, 0, depth + 1));
                    }
                    Value::Dict(handle) => {
                        let length = meter.dict(handle)?.entries.len();
                        self.output.push(8);
                        write_u32(&mut self.output, length as u32);
                        self.tasks.push(EncodeTask::Dict(handle, 0, depth + 1));
                    }
                    _ => return Err(addon_error("host value type is not transferable")),
                }
            }
            EncodeTask::Envelope(value) => {
                meter.work(1)?;
                self.check_nodes()?;
                match value {
                    Value::List(handle) => {
                        let length = meter.sequence(handle)?.elements.len();
                        self.output.push(6);
                        write_u32(&mut self.output, length as u32);
                        self.tasks.push(EncodeTask::Sequence(handle, 0, 0));
                    }
                    Value::Dict(handle) => {
                        let length = meter.dict(handle)?.entries.len();
                        self.output.push(8);
                        write_u32(&mut self.output, length as u32);
                        self.tasks.push(EncodeTask::Dict(handle, 0, 0));
                    }
                    _ => {
                        return Err(Error::internal("host call envelope has an invalid shape"));
                    }
                }
            }
            EncodeTask::String(handle, position) => {
                let bytes = &meter.string(handle)?.bytes;
                let end = (position + 64).min(bytes.len());
                let chunk = bytes[position..end].to_vec();
                let length = bytes.len();
                meter.work(1)?;
                self.output.extend_from_slice(&chunk);
                if end < length {
                    self.tasks.push(EncodeTask::String(handle, end));
                }
            }
            EncodeTask::BigInt(handle, index) => {
                let limbs = &meter.bigint(handle)?.limbs;
                let limb = limbs[index];
                let count = limbs.len();
                meter.work(1)?;
                self.output.extend_from_slice(&limb.to_le_bytes());
                if index + 1 < count {
                    self.tasks.push(EncodeTask::BigInt(handle, index + 1));
                }
            }
            EncodeTask::Sequence(handle, index, depth) => {
                let value = meter.sequence(handle)?.elements.get(index).copied();
                if let Some(value) = value {
                    meter.work(1)?;
                    self.tasks
                        .push(EncodeTask::Sequence(handle, index + 1, depth));
                    self.tasks.push(EncodeTask::Value(value, depth));
                }
            }
            EncodeTask::Dict(handle, index, depth) => {
                let length = meter.dict(handle)?.entries.len() * 2;
                if index < length {
                    let entry = &meter.dict(handle)?.entries[index / 2];
                    let value = if index % 2 == 0 {
                        entry.key
                    } else {
                        entry.value
                    };
                    meter.work(1)?;
                    self.tasks.push(EncodeTask::Dict(handle, index + 1, depth));
                    self.tasks.push(EncodeTask::Value(value, depth));
                }
            }
        }
        Ok(self.tasks.is_empty())
    }

    pub fn finish(self) -> Vec<u8> {
        self.output
    }
}

impl Trace for ValueEncoder {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for task in &self.tasks {
            match task {
                EncodeTask::Value(value, _) | EncodeTask::Envelope(value) => {
                    value.trace_handles(visitor);
                }
                EncodeTask::String(handle, _)
                | EncodeTask::BigInt(handle, _)
                | EncodeTask::Sequence(handle, _, _)
                | EncodeTask::Dict(handle, _, _) => handle.trace_handles(visitor),
            }
        }
    }
}

#[derive(Debug)]
pub enum HostResponse {
    Value(ValueDecoder),
    ContractFailure { kind: String, message: String },
    HostFailure { exception_type: String },
}

fn response_text(response: &[u8], position: &mut usize) -> Result<String, Error> {
    let end = position
        .checked_add(4)
        .ok_or_else(|| addon_error("host error length overflow"))?;
    let length = response
        .get(*position..end)
        .ok_or_else(|| addon_error("host error is truncated"))?;
    let length = u32::from_le_bytes(
        length
            .try_into()
            .map_err(|_| Error::internal("host response length has an invalid width"))?,
    ) as usize;
    *position = end;
    let end = end
        .checked_add(length)
        .ok_or_else(|| addon_error("host error length overflow"))?;
    let text = response
        .get(*position..end)
        .ok_or_else(|| addon_error("host error is truncated"))?;
    *position = end;
    std::str::from_utf8(text)
        .map(str::to_owned)
        .map_err(|_| addon_error("host error text is not valid UTF-8"))
}

pub fn parse_host_response(response: &[u8]) -> Result<HostResponse, Error> {
    if !response.starts_with(MAGIC) {
        return Err(addon_error("host response has an invalid header"));
    }
    let kind = *response
        .get(MAGIC.len())
        .ok_or_else(|| addon_error("host response kind is invalid"))?;
    let mut position = MAGIC.len() + 1;
    match kind {
        0 => Ok(HostResponse::Value(ValueDecoder::new_payload(
            &response[position..],
        ))),
        1 => {
            let kind = response_text(response, &mut position)?;
            let message = response_text(response, &mut position)?;
            if position != response.len() {
                return Err(addon_error("host error response has trailing data"));
            }
            Ok(HostResponse::ContractFailure { kind, message })
        }
        2 => {
            let exception_type = response_text(response, &mut position)?;
            if position != response.len() {
                return Err(addon_error("host error response has trailing data"));
            }
            Ok(HostResponse::HostFailure { exception_type })
        }
        _ => Err(addon_error("host call response kind is invalid")),
    }
}

#[derive(Debug)]
enum DecodeTask {
    Value(u32),
    BigInt {
        handle: Handle,
        negative: bool,
        count: usize,
        index: usize,
    },
    String {
        handle: Handle,
        end: usize,
    },
    Sequence {
        kind: SequenceKind,
        handle: Handle,
        count: usize,
        index: usize,
        depth: u32,
        waiting: bool,
    },
    Dict {
        handle: Handle,
        count: usize,
        index: usize,
        depth: u32,
        key: Option<Value>,
        waiting: bool,
        write: Option<DictAccessJob>,
    },
}

#[derive(Debug)]
pub struct ValueDecoder {
    input: Vec<u8>,
    position: usize,
    tasks: Vec<DecodeTask>,
    values: Vec<Value>,
    created: Vec<Handle>,
    nodes: u64,
}

impl ValueDecoder {
    pub fn new(input: &[u8]) -> Result<Self, Error> {
        if !input.starts_with(MAGIC) {
            return Err(addon_error("host value has an invalid header"));
        }
        Ok(Self::new_payload(&input[MAGIC.len()..]))
    }

    fn new_payload(input: &[u8]) -> Self {
        Self {
            input: input.to_vec(),
            position: 0,
            tasks: vec![DecodeTask::Value(0)],
            values: Vec::new(),
            created: Vec::new(),
            nodes: 0,
        }
    }

    fn checked_end(&self, length: usize) -> Result<usize, Error> {
        let end = self
            .position
            .checked_add(length)
            .ok_or_else(|| addon_error("host value length overflow"))?;
        if end > self.input.len() {
            return Err(addon_error("host value is truncated"));
        }
        Ok(end)
    }

    fn read(&mut self, length: usize) -> Result<&[u8], Error> {
        let end = self.checked_end(length)?;
        let result = self
            .input
            .get(self.position..end)
            .ok_or_else(|| Error::internal("checked host value bounds are invalid"))?;
        self.position = end;
        Ok(result)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        self.read(4)?
            .try_into()
            .map(u32::from_le_bytes)
            .map_err(|_| Error::internal("host value u32 has an invalid width"))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        self.read(8)?
            .try_into()
            .map(u64::from_le_bytes)
            .map_err(|_| Error::internal("host value u64 has an invalid width"))
    }

    fn check_nodes(&mut self) -> Result<(), Error> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(addon_error("host value exceeds its node budget"));
        }
        Ok(())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        let Some(task) = self.tasks.pop() else {
            return Ok(true);
        };
        match task {
            DecodeTask::Value(depth) => {
                meter.work(1)?;
                self.check_nodes()?;
                let tag = self.read(1)?[0];
                if depth > MAX_DEPTH || (depth == MAX_DEPTH && matches!(tag, 6..=8)) {
                    return Err(addon_error("host value nesting is too deep"));
                }
                match tag {
                    0 => self.values.push(Value::None),
                    1 => self.values.push(Value::Bool(false)),
                    2 => self.values.push(Value::Bool(true)),
                    3 => {
                        let negative = match self.read(1)?[0] {
                            0 => false,
                            1 => true,
                            _ => return Err(addon_error("host integer sign is invalid")),
                        };
                        let length = self.u32()? as usize;
                        if !length.is_multiple_of(4) {
                            return Err(addon_error("host integer limb data is invalid"));
                        }
                        let count = length / 4;
                        let handle = meter.allocate_bigint(count.max(1))?;
                        self.created.push(handle);
                        if count == 0 {
                            self.values.push(Value::BigInt(handle));
                        } else {
                            self.tasks.push(DecodeTask::BigInt {
                                handle,
                                negative,
                                count,
                                index: 0,
                            });
                        }
                    }
                    4 => {
                        let bits = self.u64()?;
                        self.values.push(Value::Float(bits));
                    }
                    5 => {
                        let length = self.u32()? as usize;
                        let end = self.checked_end(length)?;
                        let handle = meter.allocate_string(length)?;
                        self.created.push(handle);
                        if length == 0 {
                            self.values.push(Value::String(handle));
                        } else {
                            self.tasks.push(DecodeTask::String { handle, end });
                        }
                    }
                    kind @ (6 | 7) => {
                        let count = self.u32()? as usize;
                        let kind = if kind == 6 {
                            SequenceKind::List
                        } else {
                            SequenceKind::Tuple
                        };
                        let handle = meter.allocate_sequence(kind, count)?;
                        self.created.push(handle);
                        self.tasks.push(DecodeTask::Sequence {
                            kind,
                            handle,
                            count,
                            index: 0,
                            depth,
                            waiting: false,
                        });
                    }
                    8 => {
                        let count = self.u32()? as usize;
                        let table_capacity = count
                            .max(1)
                            .checked_next_power_of_two()
                            .ok_or_else(|| addon_error("host dict size overflow"))?;
                        let handle = meter.allocate_dict(count, table_capacity)?;
                        self.created.push(handle);
                        self.tasks.push(DecodeTask::Dict {
                            handle,
                            count,
                            index: 0,
                            depth,
                            key: None,
                            waiting: false,
                            write: None,
                        });
                    }
                    _ => return Err(addon_error("unknown host value tag")),
                }
            }
            DecodeTask::BigInt {
                handle,
                negative,
                count,
                index,
            } => {
                let limb = self.u32()?;
                meter.work(1)?;
                meter.bigint_mut(handle)?.limbs.push(limb);
                if index + 1 == count {
                    let bits = {
                        let value = meter.bigint_mut(handle)?;
                        value.negative = negative;
                        value.normalize();
                        value.bit_length()
                    };
                    meter.check_integer_bits(bits)?;
                    self.values.push(Value::BigInt(handle));
                } else {
                    self.tasks.push(DecodeTask::BigInt {
                        handle,
                        negative,
                        count,
                        index: index + 1,
                    });
                }
            }
            DecodeTask::String { handle, end } => {
                let next = self.position.saturating_add(64).min(end);
                let chunk = self
                    .input
                    .get(self.position..next)
                    .ok_or_else(|| addon_error("host value is truncated"))?;
                for &byte in chunk {
                    meter.write_render_byte(handle, byte)?;
                }
                self.position = next;
                if next == end {
                    if std::str::from_utf8(&meter.string(handle)?.bytes).is_err() {
                        return Err(addon_error("host text is not valid UTF-8"));
                    }
                    self.values.push(Value::String(handle));
                } else {
                    self.tasks.push(DecodeTask::String { handle, end });
                }
            }
            DecodeTask::Sequence {
                kind,
                handle,
                count,
                index,
                depth,
                waiting,
            } => {
                if waiting {
                    let value = self
                        .values
                        .pop()
                        .ok_or_else(|| Error::internal("host sequence element is missing"))?;
                    meter.sequence_mut(handle)?.elements.push(value);
                }
                if index == count {
                    let value = match kind {
                        SequenceKind::List => Value::List(handle),
                        SequenceKind::Tuple => Value::Tuple(handle),
                    };
                    self.values.push(value);
                } else {
                    self.tasks.push(DecodeTask::Sequence {
                        kind,
                        handle,
                        count,
                        index: index + 1,
                        depth,
                        waiting: true,
                    });
                    self.tasks.push(DecodeTask::Value(depth + 1));
                }
            }
            DecodeTask::Dict {
                handle,
                count,
                index,
                depth,
                key,
                waiting,
                mut write,
            } => {
                let table_ready =
                    meter.dict(handle)?.table.len() == meter.dict(handle)?.table.capacity();
                if !table_ready {
                    meter.work(1)?;
                    meter.dict_mut(handle)?.table.push(None);
                    self.tasks.push(DecodeTask::Dict {
                        handle,
                        count,
                        index,
                        depth,
                        key,
                        waiting,
                        write,
                    });
                    return Ok(self.tasks.is_empty());
                }
                if let Some(job) = &mut write {
                    let progress = match job.step(meter) {
                        Ok(progress) => progress,
                        Err(error) => {
                            if let Some(job) = write.take() {
                                let _ = job.abort(meter);
                            }
                            return Err(error);
                        }
                    };
                    if progress == Progress::Done(Value::None) {
                        self.tasks.push(DecodeTask::Dict {
                            handle,
                            count,
                            index: index + 1,
                            depth,
                            key: None,
                            waiting: false,
                            write: None,
                        });
                    } else {
                        self.tasks.push(DecodeTask::Dict {
                            handle,
                            count,
                            index,
                            depth,
                            key,
                            waiting,
                            write,
                        });
                    }
                } else if waiting {
                    if let Some(key) = key {
                        let value = self
                            .values
                            .pop()
                            .ok_or_else(|| Error::internal("host dict value is missing"))?;
                        if matches!(key, Value::Float(bits) if f64::from_bits(bits).is_nan()) {
                            return Err(addon_error("NaN dict keys are not allowed"));
                        }
                        if !matches!(
                            key,
                            Value::None
                                | Value::Bool(_)
                                | Value::Float(_)
                                | Value::BigInt(_)
                                | Value::String(_)
                        ) {
                            return Err(addon_error("host dict key type is invalid"));
                        }
                        let job = DictAccessJob::set(handle, key, value, meter)?;
                        self.tasks.push(DecodeTask::Dict {
                            handle,
                            count,
                            index,
                            depth,
                            key: Some(key),
                            waiting: false,
                            write: Some(job),
                        });
                    } else {
                        let key = self
                            .values
                            .pop()
                            .ok_or_else(|| Error::internal("host dict key is missing"))?;
                        self.tasks.push(DecodeTask::Dict {
                            handle,
                            count,
                            index,
                            depth,
                            key: Some(key),
                            waiting: false,
                            write: None,
                        });
                    }
                } else if index == count {
                    self.values.push(Value::Dict(handle));
                } else {
                    self.tasks.push(DecodeTask::Dict {
                        handle,
                        count,
                        index,
                        depth,
                        key,
                        waiting: true,
                        write: None,
                    });
                    self.tasks.push(DecodeTask::Value(depth + 1));
                }
            }
        }
        Ok(self.tasks.is_empty())
    }

    pub fn finish(mut self, _meter: &mut Meter<'_>) -> Result<(Value, Vec<Handle>), Error> {
        if !self.tasks.is_empty() || self.values.len() != 1 {
            return Err(addon_error("host value is incomplete"));
        }
        if self.position != self.input.len() {
            return Err(addon_error("host value has trailing data"));
        }
        let value = self
            .values
            .pop()
            .ok_or_else(|| Error::internal("host value result is missing"))?;
        Ok((value, std::mem::take(&mut self.created)))
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for task in self.tasks.drain(..) {
            if let DecodeTask::Dict {
                write: Some(job), ..
            } = task
            {
                job.abort(meter)?;
            }
        }
        for handle in self.created.drain(..) {
            meter.release(handle)?;
        }
        Ok(())
    }
}

impl Trace for ValueDecoder {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for task in &self.tasks {
            match task {
                DecodeTask::Value(_) => {}
                DecodeTask::BigInt { handle, .. }
                | DecodeTask::String { handle, .. }
                | DecodeTask::Sequence { handle, .. }
                | DecodeTask::Dict { handle, .. } => handle.trace_handles(visitor),
            }
        }
        for value in &self.values {
            value.trace_handles(visitor);
        }
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
    }
}
