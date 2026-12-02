use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::Handle;
use crate::isa::{NativeFunction, NativeMethod};
use crate::job::Progress;
use crate::value::Value;

#[derive(Debug)]
enum NativePhase {
    CreateVm {
        source: Handle,
        output: Handle,
        position: usize,
    },
    DisposeVm {
        target: Handle,
    },
    Ready(Value),
}

#[derive(Debug)]
pub struct NativeCallJob {
    phase: NativePhase,
    finished: bool,
}

impl NativeCallJob {
    fn argument(
        arguments: &[u32],
        registers: &[Option<Value>],
        index: usize,
    ) -> Result<Value, Error> {
        let register = *arguments
            .get(index)
            .ok_or_else(|| Error::internal("native argument is missing"))?;
        registers
            .get(register as usize)
            .ok_or_else(|| Error::internal("native argument register is out of bounds"))?
            .ok_or_else(|| Error::name("undefined name at runtime"))
    }

    pub fn call(
        function: NativeFunction,
        arguments: &[u32],
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        match function {
            NativeFunction::Vm => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("VM requires one source argument"));
                }
                meter.work(1)?;
                let source = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("VM source must be a string"))?;
                let source_value = meter.string(source)?;
                let capacity = source_value.bytes.len();
                let codepoints = source_value.len();
                let output = meter.allocate_vm(capacity)?;
                meter.vm_source_mut(output)?.codepoints = codepoints;
                Ok(Self {
                    phase: NativePhase::CreateVm {
                        source,
                        output,
                        position: 0,
                    },
                    finished: false,
                })
            }
        }
    }

    pub fn method(
        method: NativeMethod,
        target: Value,
        arguments: &[u32],
        _registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        match method {
            NativeMethod::VmDispose => {
                if !arguments.is_empty() {
                    return Err(Error::type_error("dispose takes no arguments"));
                }
                let target = target
                    .as_vm()
                    .ok_or_else(|| Error::type_error("dispose requires a VM handle"))?;
                Ok(Self {
                    phase: NativePhase::DisposeVm { target },
                    finished: false,
                })
            }
        }
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            NativePhase::CreateVm { output, .. } => meter.release(output),
            NativePhase::Ready(Value::Vm(handle)) => meter.release(handle),
            NativePhase::DisposeVm { .. } | NativePhase::Ready(_) => Ok(()),
        }
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("native call job has already finished"));
        }
        match self.phase {
            NativePhase::CreateVm {
                source,
                output,
                position,
            } => {
                let prepared = {
                    let source = meter.string(source)?;
                    source.next_codepoint(position).map(|(_, width)| {
                        let mut chunk = [0_u8; 4];
                        chunk[..width].copy_from_slice(&source.bytes[position..position + width]);
                        (chunk, width)
                    })
                };
                let Some((chunk, width)) = prepared else {
                    self.phase = NativePhase::Ready(Value::Vm(output));
                    return Ok(Progress::Continue);
                };
                meter.work(1)?;
                meter
                    .vm_source_mut(output)?
                    .bytes
                    .extend_from_slice(&chunk[..width]);
                self.phase = NativePhase::CreateVm {
                    source,
                    output,
                    position: position + width,
                };
                Ok(Progress::Continue)
            }
            NativePhase::DisposeVm { target } => {
                meter.dispose_vm(target)?;
                self.finished = true;
                Ok(Progress::Done(Value::None))
            }
            NativePhase::Ready(value) => {
                self.finished = true;
                Ok(Progress::Done(value))
            }
        }
    }
}
