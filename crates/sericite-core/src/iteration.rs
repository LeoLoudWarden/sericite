use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::Handle;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::{ReturnPayload, SequenceKind, Value};

#[derive(Debug)]
enum NextPhase {
    CopyDict { next_entry: usize },
    Ready,
}

#[derive(Debug)]
pub struct NextJob {
    source: Value,
    phase: NextPhase,
    position: usize,
    byte_position: usize,
    snapshot: Option<Handle>,
    created: Option<Handle>,
}

impl NextJob {
    pub fn new(source: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let (phase, snapshot) = match source {
            Value::Dict(handle) => {
                let length = meter.dict(handle)?.len();
                let snapshot = meter.allocate_sequence(SequenceKind::List, length)?;
                (NextPhase::CopyDict { next_entry: 0 }, Some(snapshot))
            }
            Value::List(_) | Value::Tuple(_) | Value::String(_) => (NextPhase::Ready, None),
            _ => return Err(Error::type_error("value is not iterable")),
        };
        Ok(Self {
            source,
            phase,
            position: 0,
            byte_position: 0,
            snapshot,
            created: None,
        })
    }

    pub fn take_created(&mut self) -> Option<Handle> {
        self.created.take()
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(snapshot) = self.snapshot {
            meter.release(snapshot)?;
        }
        Ok(())
    }

    fn sequence_item(
        handle: Handle,
        position: usize,
        meter: &Meter<'_>,
    ) -> Result<Option<Value>, Error> {
        Ok(meter.sequence(handle)?.elements.get(position).copied())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<ReturnPayload>, Error> {
        self.created = None;
        if let NextPhase::CopyDict { next_entry } = self.phase {
            let source = self
                .source
                .as_dict()
                .ok_or_else(|| Error::internal("dictionary iterator source is missing"))?;
            let length = meter.dict(source)?.entries.len();
            if next_entry < length {
                meter.work(1)?;
                let key = meter.dict(source)?.entries[next_entry].key;
                let snapshot = self
                    .snapshot
                    .ok_or_else(|| Error::internal("dictionary iterator snapshot is missing"))?;
                meter.sequence_mut(snapshot)?.elements.push(key);
                self.phase = NextPhase::CopyDict {
                    next_entry: next_entry + 1,
                };
                return Ok(Progress::Continue);
            }
            self.phase = NextPhase::Ready;
            return Ok(Progress::Continue);
        }
        match self.source {
            Value::List(handle) | Value::Tuple(handle) => {
                let item = Self::sequence_item(handle, self.position, meter)?;
                let Some(item) = item else {
                    return Ok(Progress::Done(ReturnPayload::Vacuum));
                };
                meter.work(1)?;
                self.position += 1;
                Ok(Progress::Done(ReturnPayload::Value(item)))
            }
            Value::Dict(_) => {
                let snapshot = self
                    .snapshot
                    .ok_or_else(|| Error::internal("dictionary iterator snapshot is missing"))?;
                let item = Self::sequence_item(snapshot, self.position, meter)?;
                let Some(item) = item else {
                    return Ok(Progress::Done(ReturnPayload::Vacuum));
                };
                meter.work(1)?;
                self.position += 1;
                Ok(Progress::Done(ReturnPayload::Value(item)))
            }
            Value::String(handle) => {
                let Some((_, width)) = meter.string(handle)?.next_codepoint(self.byte_position)
                else {
                    return Ok(Progress::Done(ReturnPayload::Vacuum));
                };
                let mut chunk = [0_u8; 4];
                chunk[..width].copy_from_slice(
                    &meter.string(handle)?.bytes[self.byte_position..self.byte_position + width],
                );
                meter.work(1)?;
                let output = meter.allocate_string(width)?;
                let initialized = (|| {
                    meter
                        .string_mut(output)?
                        .bytes
                        .extend_from_slice(&chunk[..width]);
                    meter.string_mut(output)?.codepoints = 1;
                    Ok::<(), Error>(())
                })();
                if let Err(error) = initialized {
                    meter.release(output)?;
                    return Err(error);
                }
                self.position += 1;
                self.byte_position += width;
                self.created = Some(output);
                Ok(Progress::Done(ReturnPayload::Value(Value::String(output))))
            }
            _ => Err(Error::internal("iteration source is invalid")),
        }
    }
}

impl Trace for NextJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.snapshot.trace_handles(visitor);
        self.created.trace_handles(visitor);
    }
}
