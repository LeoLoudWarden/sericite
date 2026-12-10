use std::collections::VecDeque;

use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::Handle;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

#[derive(Debug, Default)]
pub struct VirtualInput {
    lines: VecDeque<Vec<u8>>,
}

impl VirtualInput {
    pub fn feed(&mut self, value: &str) {
        self.lines.push_back(value.as_bytes().to_vec());
    }

    fn pop(&mut self) -> Option<Vec<u8>> {
        let mut line = self.lines.pop_front()?;
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
        }
        Some(line)
    }
}

#[derive(Debug, Default)]
pub struct InputJob {
    line: Option<Vec<u8>>,
    output: Option<Handle>,
    position: usize,
    created: Option<Handle>,
}

impl InputJob {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_waiting(&self) -> bool {
        self.line.is_none() && self.output.is_none() && self.created.is_none()
    }

    pub fn step(
        &mut self,
        input: &mut VirtualInput,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.output.is_none() {
            let Some(line) = self.line.take().or_else(|| input.pop()) else {
                return Ok(Progress::Continue);
            };
            match meter.allocate_string(line.len()) {
                Ok(output) => self.output = Some(output),
                Err(error) => {
                    self.line = Some(line);
                    return Err(error);
                }
            }
            self.line = Some(line);
        }
        let output = self
            .output
            .ok_or_else(|| Error::internal("input output string is missing"))?;
        let position = self.position;
        let byte = self
            .line
            .as_ref()
            .and_then(|line| line.get(position))
            .copied();
        if let Some(byte) = byte {
            meter.write_render_byte(output, byte)?;
            self.position += 1;
            return Ok(Progress::Continue);
        }
        self.line = None;
        self.output = None;
        self.created = Some(output);
        Ok(Progress::Done(Value::String(output)))
    }

    pub(crate) fn created_len(&self) -> usize {
        usize::from(self.created.is_some())
    }

    pub fn take_created(&mut self) -> Option<Handle> {
        self.created.take()
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(output) = self.output.take().or_else(|| self.created.take()) {
            meter.release(output)?;
        }
        Ok(())
    }
}

impl Trace for InputJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
        self.created.trace_handles(visitor);
    }
}
