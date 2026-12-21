use crate::accounting::{Meter, PrimitiveContext};
use crate::error::Error;
use crate::heap::Handle;
use crate::job::{Job, Progress};

pub(crate) fn is_whitespace(codepoint: u32) -> bool {
    matches!(
        codepoint,
        0x0009..=0x000d
            | 0x001c..=0x0020
            | 0x0085
            | 0x00a0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
    )
}

#[derive(Debug, Clone, Copy)]
enum ConcatPhase {
    Left { position: usize },
    Right { position: usize },
    Done,
}

#[derive(Debug)]
pub struct StringConcatJob {
    left: Handle,
    right: Handle,
    output: Handle,
    phase: ConcatPhase,
    finished: bool,
}

impl StringConcatJob {
    pub fn new<C: PrimitiveContext>(
        left: Handle,
        right: Handle,
        context: &mut C,
    ) -> Result<Self, Error> {
        context.work(1)?;
        let left_value = context.string(left)?;
        let right_value = context.string(right)?;
        let codepoints = left_value
            .codepoints
            .checked_add(right_value.codepoints)
            .ok_or_else(|| Error::internal("text length overflow"))?;
        context.check_text_codepoints(codepoints)?;
        let capacity = left_value
            .bytes
            .len()
            .checked_add(right_value.bytes.len())
            .ok_or_else(|| Error::internal("text byte length overflow"))?;
        let output = context.allocate_string(capacity)?;
        context.string_mut(output)?.codepoints = codepoints;
        Ok(Self {
            left,
            right,
            output,
            phase: ConcatPhase::Left { position: 0 },
            finished: false,
        })
    }

    pub fn handle(&self) -> Handle {
        self.output
    }

    pub fn abort<C: PrimitiveContext>(self, context: &mut C) -> Result<(), Error> {
        context.release(self.output)
    }

    pub fn step_with<C: PrimitiveContext>(
        &mut self,
        context: &mut C,
    ) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("string concat job has already finished"));
        }
        match self.phase {
            ConcatPhase::Left { position } => {
                let prepared = {
                    let source = context.string(self.left)?;
                    source.next_codepoint(position).map(|(_, width)| {
                        let mut chunk = [0_u8; 4];
                        chunk[..width].copy_from_slice(&source.bytes[position..position + width]);
                        (chunk, width)
                    })
                };
                let Some((chunk, width)) = prepared else {
                    self.phase = ConcatPhase::Right { position: 0 };
                    return Ok(Progress::Continue);
                };
                context.work(1)?;
                context
                    .string_mut(self.output)?
                    .bytes
                    .extend_from_slice(&chunk[..width]);
                self.phase = ConcatPhase::Left {
                    position: position + width,
                };
                Ok(Progress::Continue)
            }
            ConcatPhase::Right { position } => {
                let prepared = {
                    let source = context.string(self.right)?;
                    source.next_codepoint(position).map(|(_, width)| {
                        let mut chunk = [0_u8; 4];
                        chunk[..width].copy_from_slice(&source.bytes[position..position + width]);
                        (chunk, width)
                    })
                };
                let Some((chunk, width)) = prepared else {
                    self.phase = ConcatPhase::Done;
                    return Ok(Progress::Continue);
                };
                context.work(1)?;
                context
                    .string_mut(self.output)?
                    .bytes
                    .extend_from_slice(&chunk[..width]);
                self.phase = ConcatPhase::Right {
                    position: position + width,
                };
                Ok(Progress::Continue)
            }
            ConcatPhase::Done => {
                self.finished = true;
                Ok(Progress::Done(self.output))
            }
        }
    }
}

impl Job for StringConcatJob {
    type Output = Handle;

    fn step(&mut self, meter: &mut Meter<'_>) -> crate::error::CoreResult<Progress<Self::Output>> {
        Ok(self.step_with(meter)?)
    }
}

impl crate::trace::Trace for StringConcatJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.left.trace_handles(visitor);
        self.right.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}
