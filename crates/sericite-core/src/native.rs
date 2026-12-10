use crate::accounting::{AccountRoute, Meter};
use crate::compiler::{CompileLimits, CompiledProgram};
use crate::conversion::{ConversionJob, ConversionKind};
use crate::dict::DictBuildJob;
use crate::error::{Error, ErrorKind};
use crate::heap::{Handle, StringValue, VmState};
use crate::input::{FeedInputJob, InputJob, VirtualInput};
use crate::isa::{NativeFunction, NativeMethod};
use crate::job::Progress;
use crate::output::{PrintJob, StdoutReader, TextRenderSink};
use crate::record::{UnwrapJob, WrapJob};
use crate::trace::Trace;
use crate::value::{ReturnPayload, Value};
use crate::vfs::directory::{ListDirJob, MakeDirJob};
use crate::vfs::mutation::{WorkspaceMutationJob, WorkspaceMutationKind};
use crate::vfs::transfer::{FileTransferJob, FileTransferKind};
use crate::vfs::tree::{TreeOperationJob, TreeOperationKind};
use crate::vfs::{WorkspaceQueryJob, WorkspaceQueryKind};
use crate::vm::RegisterVm;

#[derive(Debug)]
struct VmRunJob {
    target: Handle,
    route: AccountRoute,
    program: Option<Box<CompiledProgram>>,
    execution: Option<Box<RegisterVm>>,
    workspace: Handle,
    reader: Option<StdoutReader>,
    output: Option<Handle>,
    settle_state: VmState,
}

impl VmRunJob {
    fn new(target: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let parts = meter.begin_vm_run(target)?;
        let program = parts.program;
        let execution = parts.execution;
        let input = parts.input;
        let workspace = parts.workspace;
        let mut route = parts.route;
        let execution = match execution {
            Some(mut execution) => {
                execution.restore_input(input);
                Some(execution)
            }
            None => {
                meter.swap_route(&mut route);
                let created = RegisterVm::with_workspace(&program, workspace, meter);
                meter.swap_route(&mut route);
                match created {
                    Ok(mut execution) => {
                        execution.restore_input(input);
                        Some(Box::new(execution))
                    }
                    Err(error) => {
                        let state = if error.kind == ErrorKind::ResourceExhausted {
                            VmState::ResourceExhausted
                        } else {
                            VmState::Error
                        };
                        meter.restore_vm_input(target, input)?;
                        meter.finish_vm_run(target, program, None, workspace, state)?;
                        return Err(error);
                    }
                }
            }
        };
        Ok(Self {
            target,
            route,
            program: Some(program),
            execution,
            workspace,
            reader: None,
            output: None,
            settle_state: VmState::Done,
        })
    }

    fn settle(&mut self, meter: &mut Meter<'_>, state: VmState) -> Result<(), Error> {
        if let Some(reader) = self.reader.take() {
            self.execution
                .as_mut()
                .ok_or_else(|| Error::internal("VM execution is missing"))?
                .restore_stdout(reader.restore());
        }
        let program = self
            .program
            .take()
            .ok_or_else(|| Error::internal("VM run program is missing"))?;
        meter.finish_vm_run(
            self.target,
            program,
            self.execution.take(),
            self.workspace,
            state,
        )
    }

    fn begin_output(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let stdout = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("VM execution is missing"))?
            .take_stdout();
        let reader = StdoutReader::new(stdout);
        let length = reader.len();
        match meter.allocate_string(length) {
            Ok(output) => {
                self.reader = Some(reader);
                self.output = Some(output);
                Ok(())
            }
            Err(error) => {
                self.execution
                    .as_mut()
                    .ok_or_else(|| Error::internal("VM execution is missing"))?
                    .restore_stdout(reader.restore());
                self.settle(meter, self.settle_state)?;
                Err(error)
            }
        }
    }

    fn step_output(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let result = (|| {
            let output = self
                .output
                .ok_or_else(|| Error::internal("VM output string is missing"))?;
            let reader = self
                .reader
                .as_mut()
                .ok_or_else(|| Error::internal("VM stdout reader is missing"))?;
            if reader.reverse_step() {
                meter.work(1)?;
                return Ok(Progress::Continue);
            }
            if let Some(byte) = reader.read_byte() {
                meter.work(1)?;
                let codepoints = if byte & 0xc0 == 0x80 {
                    None
                } else {
                    Some(
                        meter
                            .string(output)?
                            .len()
                            .checked_add(1)
                            .ok_or_else(|| Error::internal("VM output length overflow"))?,
                    )
                };
                if let Some(codepoints) = codepoints {
                    meter.check_text_codepoints(codepoints)?;
                }
                let string = meter.string_mut(output)?;
                if let Some(codepoints) = codepoints {
                    string.codepoints = codepoints;
                }
                string.bytes.push(byte);
                return Ok(Progress::Continue);
            }
            self.settle(meter, self.settle_state)?;
            let output = self
                .output
                .take()
                .ok_or_else(|| Error::internal("VM output string is missing"))?;
            Ok(Progress::Done(Value::String(output)))
        })();
        if let Err(error) = result {
            if let Some(output) = self.output.take() {
                meter.release(output)?;
            }
            self.settle(meter, self.settle_state)?;
            return Err(error);
        }
        result
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.reader.is_some() {
            return self.step_output(meter);
        }
        meter.swap_route(&mut self.route);
        let progress = {
            let program = self
                .program
                .as_ref()
                .ok_or_else(|| Error::internal("VM run program is missing"))?;
            let execution = self
                .execution
                .as_mut()
                .ok_or_else(|| Error::internal("VM execution is missing"))?;
            execution.step(program, meter)
        };
        meter.swap_route(&mut self.route);
        match progress {
            Ok(Progress::Continue) => {
                if self
                    .execution
                    .as_ref()
                    .is_some_and(|execution| execution.waiting_input())
                {
                    self.settle_state = VmState::WaitingInput;
                    self.begin_output(meter)?;
                }
                Ok(Progress::Continue)
            }
            Ok(Progress::Done(())) => {
                self.begin_output(meter)?;
                Ok(Progress::Continue)
            }
            Err(mut error) => {
                let state = if error.kind == ErrorKind::ResourceExhausted {
                    VmState::ResourceExhausted
                } else {
                    VmState::Error
                };
                self.settle(meter, state)?;
                error.frames = std::rc::Rc::new(Vec::new());
                error.trace_captured = false;
                if matches!(
                    error.kind,
                    ErrorKind::ContractError | ErrorKind::AttributeError
                ) {
                    error.diagnostic = None;
                }
                Err(error)
            }
        }
    }

    fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let state = if self.reader.is_some() {
            self.settle_state
        } else {
            VmState::Ready
        };
        if let Some(output) = self.output.take() {
            meter.release(output)?;
        }
        self.settle(meter, state)
    }
}

#[derive(Debug)]
struct ValueRenderJob {
    job: PrintJob,
    sink: TextRenderSink,
    finished: bool,
}

impl ValueRenderJob {
    fn new(value: Value, repr: bool, meter: &mut Meter<'_>) -> Result<Self, Error> {
        let sink = TextRenderSink::new(meter)?;
        match PrintJob::render(value, meter, repr) {
            Ok(job) => Ok(Self {
                job,
                sink,
                finished: false,
            }),
            Err(error) => {
                sink.abort(meter)?;
                Err(error)
            }
        }
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("value render job has already finished"));
        }
        if let Progress::Done(()) = self.job.step(&mut self.sink, meter)? {
            self.finished = true;
            return Ok(Progress::Done(Value::String(self.sink.take_output()?)));
        }
        Ok(Progress::Continue)
    }

    fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let result = self.job.abort(meter);
        let released = self.sink.abort(meter);
        result.and(released)
    }
}

impl Trace for ValueRenderJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.job.trace_handles(visitor);
        self.sink.trace_handles(visitor);
    }
}

#[derive(Debug)]
enum NativePhase {
    Input(InputJob),
    CreateVm {
        source: Handle,
        output: Handle,
        position: usize,
    },
    CompileVm {
        source: StringValue,
        output: Handle,
    },
    RunVm(VmRunJob),
    WorkspaceQuery(WorkspaceQueryJob),
    WorkspaceMutation(WorkspaceMutationJob),
    MakeDir(MakeDirJob),
    ListDir(ListDirJob),
    FileTransfer(FileTransferJob),
    TreeOperation(Box<TreeOperationJob>),
    FeedVmInput(FeedInputJob),
    Dict(DictBuildJob),
    Render(ValueRenderJob),
    Conversion(Box<ConversionJob>),
    Wrap(WrapJob),
    Unwrap(UnwrapJob),
    TerminateVm {
        target: Handle,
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
    waiting_input: bool,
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
        diagnostic_label: Option<u32>,
        arguments: &[u32],
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        match function {
            NativeFunction::Input => {
                if !arguments.is_empty() {
                    return Err(Error::type_error("input takes no arguments"));
                }
                Ok(Self {
                    phase: NativePhase::Input(InputJob::new()),
                    finished: false,
                    waiting_input: false,
                })
            }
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
                    waiting_input: false,
                })
            }
            NativeFunction::DeleteDir => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("delete_dir requires one path argument"));
                }
                meter.work(1)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                Ok(Self {
                    phase: NativePhase::TreeOperation(Box::new(TreeOperationJob::new(
                        TreeOperationKind::Delete,
                        path,
                        None,
                        meter,
                    )?)),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::RenameDir | NativeFunction::CopyDir => {
                if arguments.len() != 2 {
                    return Err(Error::type_error(
                        "rename_dir/copy_dir requires source and destination arguments",
                    ));
                }
                meter.work(2)?;
                let old_path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let new_path = Self::argument(arguments, registers, 1)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let kind = if function == NativeFunction::RenameDir {
                    TreeOperationKind::Rename
                } else {
                    TreeOperationKind::Copy
                };
                Ok(Self {
                    phase: NativePhase::TreeOperation(Box::new(TreeOperationJob::new(
                        kind,
                        old_path,
                        Some(new_path),
                        meter,
                    )?)),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::MakeDir | NativeFunction::ListDir => {
                if arguments.len() != 1 {
                    return Err(Error::type_error(
                        "make_dir/list_dir requires one path argument",
                    ));
                }
                meter.work(1)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let phase = if function == NativeFunction::MakeDir {
                    NativePhase::MakeDir(MakeDirJob::new(path, meter)?)
                } else {
                    NativePhase::ListDir(ListDirJob::new(path, meter)?)
                };
                Ok(Self {
                    phase,
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::RenameFile | NativeFunction::CopyFile => {
                if arguments.len() != 2 {
                    return Err(Error::type_error(
                        "rename_file/copy_file requires source and destination arguments",
                    ));
                }
                meter.work(2)?;
                let old_path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let new_path = Self::argument(arguments, registers, 1)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let kind = if function == NativeFunction::RenameFile {
                    FileTransferKind::Rename
                } else {
                    FileTransferKind::Copy
                };
                Ok(Self {
                    phase: NativePhase::FileTransfer(FileTransferJob::new(
                        kind, old_path, new_path, meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::WriteFile => {
                if arguments.len() != 2 {
                    return Err(Error::type_error(
                        "write_file requires path and text arguments",
                    ));
                }
                meter.work(2)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let text = Self::argument(arguments, registers, 1)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("file content must be a string"))?;
                Ok(Self {
                    phase: NativePhase::WorkspaceMutation(WorkspaceMutationJob::new(
                        WorkspaceMutationKind::WriteFile,
                        path,
                        Some(text),
                        meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::DeleteFile => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("delete_file requires one path argument"));
                }
                meter.work(1)?;
                let path = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                Ok(Self {
                    phase: NativePhase::WorkspaceMutation(WorkspaceMutationJob::new(
                        WorkspaceMutationKind::DeleteFile,
                        path,
                        None,
                        meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::ReadFile | NativeFunction::PathExists => {
                if arguments.len() != 1 {
                    return Err(Error::type_error(
                        "read_file/path_exists requires one path argument",
                    ));
                }
                meter.work(1)?;
                let source = Self::argument(arguments, registers, 0)?
                    .as_string()
                    .ok_or_else(|| Error::type_error("path must be a string"))?;
                let kind = if function == NativeFunction::ReadFile {
                    WorkspaceQueryKind::ReadFile
                } else {
                    WorkspaceQueryKind::PathExists
                };
                Ok(Self {
                    phase: NativePhase::WorkspaceQuery(WorkspaceQueryJob::new(
                        kind, source, meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::Str | NativeFunction::Repr => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("str/repr requires one argument"));
                }
                meter.work(1)?;
                let value = Self::argument(arguments, registers, 0)?;
                Ok(Self {
                    phase: NativePhase::Render(ValueRenderJob::new(
                        value,
                        function == NativeFunction::Repr,
                        meter,
                    )?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::Dict => {
                if !arguments.is_empty() {
                    return Err(Error::type_error("dict currently accepts no arguments"));
                }
                Ok(Self {
                    phase: NativePhase::Dict(DictBuildJob::new(0, 0, meter)?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::Wrap => {
                if arguments.len() != 2 {
                    return Err(Error::type_error("wrap requires schema and dict arguments"));
                }
                meter.work(2)?;
                let schema = Self::argument(arguments, registers, 0)?;
                let data = Self::argument(arguments, registers, 1)?;
                Ok(Self {
                    phase: NativePhase::Wrap(WrapJob::new(schema, data, diagnostic_label, meter)?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::Unwrap => {
                if arguments.len() != 1 {
                    return Err(Error::type_error("unwrap requires one record argument"));
                }
                meter.work(1)?;
                let record = Self::argument(arguments, registers, 0)?;
                Ok(Self {
                    phase: NativePhase::Unwrap(UnwrapJob::new(record, meter)?),
                    finished: false,
                    waiting_input: false,
                })
            }
            NativeFunction::Int
            | NativeFunction::Float
            | NativeFunction::Bool
            | NativeFunction::List
            | NativeFunction::Tuple => {
                if arguments.len() > 1 {
                    return Err(Error::type_error("conversion accepts zero or one argument"));
                }
                let value = if arguments.is_empty() {
                    None
                } else {
                    meter.work(1)?;
                    Some(Self::argument(arguments, registers, 0)?)
                };
                let kind = match function {
                    NativeFunction::Int => ConversionKind::Int,
                    NativeFunction::Float => ConversionKind::Float,
                    NativeFunction::Bool => ConversionKind::Bool,
                    NativeFunction::List => ConversionKind::List,
                    NativeFunction::Tuple => ConversionKind::Tuple,
                    NativeFunction::Dict => unreachable!(),
                    NativeFunction::Str | NativeFunction::Repr => unreachable!(),
                    NativeFunction::Input
                    | NativeFunction::Vm
                    | NativeFunction::ReadFile
                    | NativeFunction::PathExists
                    | NativeFunction::WriteFile
                    | NativeFunction::DeleteFile
                    | NativeFunction::MakeDir
                    | NativeFunction::ListDir
                    | NativeFunction::RenameFile
                    | NativeFunction::CopyFile
                    | NativeFunction::DeleteDir
                    | NativeFunction::RenameDir
                    | NativeFunction::CopyDir
                    | NativeFunction::Wrap
                    | NativeFunction::Unwrap => unreachable!(),
                };
                Ok(Self {
                    phase: NativePhase::Conversion(Box::new(ConversionJob::new(
                        kind, value, meter,
                    )?)),
                    finished: false,
                    waiting_input: false,
                })
            }
        }
    }

    pub fn method(
        method: NativeMethod,
        target: Value,
        arguments: &[u32],
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        if method == NativeMethod::VmFeedInput {
            if arguments.len() != 1 {
                return Err(Error::type_error("feed_input requires one string argument"));
            }
            let target = target
                .as_vm()
                .ok_or_else(|| Error::type_error("native method requires a VM handle"))?;
            let source = Self::argument(arguments, registers, 0)?
                .as_string()
                .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM input must be a string"))?;
            return Ok(Self {
                phase: NativePhase::FeedVmInput(FeedInputJob::new(target, source, meter)?),
                finished: false,
                waiting_input: false,
            });
        }
        meter.work(1)?;
        if !arguments.is_empty() {
            return Err(Error::type_error("native method takes no arguments"));
        }
        let target = target
            .as_vm()
            .ok_or_else(|| Error::type_error("native method requires a VM handle"))?;
        let phase = match method {
            NativeMethod::VmRun if meter.vm(target)?.state() == VmState::Terminated => {
                let output = meter.allocate_string(0)?;
                NativePhase::Ready(Value::String(output))
            }
            NativeMethod::VmRun => NativePhase::RunVm(VmRunJob::new(target, meter)?),
            NativeMethod::VmFeedInput => unreachable!(),
            NativeMethod::VmTerminate => NativePhase::TerminateVm { target },
            NativeMethod::VmDispose => NativePhase::DisposeVm { target },
        };
        Ok(Self {
            phase,
            finished: false,
            waiting_input: false,
        })
    }

    pub fn waiting_input(&self) -> bool {
        self.waiting_input
    }

    pub(crate) fn created_len(&self) -> usize {
        match &self.phase {
            NativePhase::Input(job) => job.created_len(),
            NativePhase::Conversion(job) => job.created_len(),
            NativePhase::Render(job) => job.job.disposal_hint() + 8,
            NativePhase::WorkspaceQuery(job) => job.created_len(),
            NativePhase::ListDir(job) => job.created_len(),
            NativePhase::Wrap(_) | NativePhase::Unwrap(_) => 1,
            _ => 0,
        }
    }

    pub fn take_created(
        &mut self,
    ) -> Option<(Vec<Handle>, Option<crate::accounting::AllocationReceipt>)> {
        match &mut self.phase {
            NativePhase::Input(job) => job.take_created().map(|handle| (vec![handle], None)),
            NativePhase::Conversion(job) => job.take_created(),
            NativePhase::Wrap(job) => job.take_created().map(|handle| (vec![handle], None)),
            NativePhase::Unwrap(job) => job.take_created().map(|handle| (vec![handle], None)),
            NativePhase::WorkspaceQuery(job) => {
                job.take_created().map(|handle| (vec![handle], None))
            }
            NativePhase::ListDir(job) => job.take_created(),
            _ => None,
        }
    }

    pub(crate) fn trace_for_disposal(&self, visitor: &mut dyn FnMut(Handle)) {
        match &self.phase {
            NativePhase::Input(job) => job.trace_handles(visitor),
            NativePhase::CreateVm { source, output, .. } => {
                source.trace_handles(visitor);
                output.trace_handles(visitor);
            }
            NativePhase::CompileVm { output, .. } => output.trace_handles(visitor),
            NativePhase::RunVm(job) => job.target.trace_handles(visitor),
            NativePhase::WorkspaceQuery(job) => job.trace_handles(visitor),
            NativePhase::WorkspaceMutation(job) => job.trace_handles(visitor),
            NativePhase::MakeDir(job) => job.trace_handles(visitor),
            NativePhase::ListDir(job) => job.trace_handles(visitor),
            NativePhase::FileTransfer(job) => job.trace_handles(visitor),
            NativePhase::TreeOperation(job) => job.trace_handles(visitor),
            NativePhase::FeedVmInput(job) => job.trace_handles(visitor),
            NativePhase::Dict(job) => job.trace_handles(visitor),
            NativePhase::Render(job) => job.trace_handles(visitor),
            NativePhase::Conversion(job) => job.trace_handles(visitor),
            NativePhase::Wrap(job) => job.trace_handles(visitor),
            NativePhase::Unwrap(job) => job.trace_handles(visitor),
            NativePhase::TerminateVm { target } | NativePhase::DisposeVm { target } => {
                target.trace_handles(visitor);
            }
            NativePhase::Ready(value) => value.trace_handles(visitor),
        }
    }

    pub fn abort(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        match self.phase {
            NativePhase::Input(job) => job.abort(meter),
            NativePhase::CreateVm { output, .. } | NativePhase::CompileVm { output, .. } => {
                meter.release(output)
            }
            NativePhase::RunVm(job) => job.abort(meter),
            NativePhase::WorkspaceQuery(job) => job.abort(meter),
            NativePhase::WorkspaceMutation(job) => job.abort(meter),
            NativePhase::MakeDir(job) => job.abort(meter),
            NativePhase::ListDir(job) => job.abort(meter),
            NativePhase::FileTransfer(job) => job.abort(meter),
            NativePhase::TreeOperation(job) => job.abort(meter),
            NativePhase::FeedVmInput(job) => job.abort(meter),
            NativePhase::Dict(job) => job.abort(meter),
            NativePhase::Render(job) => job.abort(meter),
            NativePhase::Conversion(job) => job.abort(meter),
            NativePhase::Wrap(job) => job.abort(meter),
            NativePhase::Unwrap(job) => job.abort(meter),
            NativePhase::Ready(Value::Vm(handle))
            | NativePhase::Ready(Value::Dict(handle))
            | NativePhase::Ready(Value::Record(handle))
            | NativePhase::Ready(Value::String(handle))
            | NativePhase::Ready(Value::BigInt(handle)) => meter.release(handle),
            NativePhase::DisposeVm { .. }
            | NativePhase::TerminateVm { .. }
            | NativePhase::Ready(_) => Ok(()),
        }
    }

    pub fn step_with(
        &mut self,
        program: &CompiledProgram,
        input: &mut VirtualInput,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<ReturnPayload>, Error> {
        if self.finished {
            return Err(Error::internal("native call job has already finished"));
        }
        match self.phase {
            NativePhase::Input(ref mut job) => {
                let progress = job.step(input, meter);
                self.waiting_input = matches!(progress, Ok(Progress::Continue)) && job.is_waiting();
                match progress {
                    Ok(Progress::Continue) => Ok(Progress::Continue),
                    Ok(Progress::Done(value)) => {
                        self.finished = true;
                        Ok(Progress::Done(ReturnPayload::Value(value)))
                    }
                    Err(error) => Err(error),
                }
            }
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
                    let source = meter.take_vm_source(output)?;
                    self.phase = NativePhase::CompileVm { source, output };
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
            NativePhase::CompileVm {
                ref mut source,
                output,
            } => {
                let text = std::str::from_utf8(&source.bytes)
                    .map_err(|_| Error::internal("VM source is not valid UTF-8"))?;
                let (child, program) = meter.compile_nested(text, CompileLimits::default())?;
                let source = std::mem::take(source);
                meter.complete_vm_create(output, source, child, Box::new(program))?;
                self.phase = NativePhase::Ready(Value::Vm(output));
                Ok(Progress::Continue)
            }
            NativePhase::RunVm(ref mut job) => match job.step(meter) {
                Ok(Progress::Continue) => Ok(Progress::Continue),
                Ok(Progress::Done(value)) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
                Err(error) => {
                    self.phase = NativePhase::Ready(Value::None);
                    Err(error)
                }
            },
            NativePhase::WorkspaceQuery(ref mut job) => match job.step(workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::WorkspaceMutation(ref mut job) => match job.step(workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::MakeDir(ref mut job) => match job.step(workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::ListDir(ref mut job) => match job.step(workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::FileTransfer(ref mut job) => match job.step(workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::TreeOperation(ref mut job) => match job.step(workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::FeedVmInput(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Dict(ref mut job) => match job.step_with(&[], &[], meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Render(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Conversion(ref mut job) => match job.step(meter) {
                Ok(Progress::Continue) => Ok(Progress::Continue),
                Ok(Progress::Done(value)) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
                Err(error) => Err(error),
            },
            NativePhase::Wrap(ref mut job) => match job.step_with(program, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::Unwrap(ref mut job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.finished = true;
                    Ok(Progress::Done(ReturnPayload::Value(value)))
                }
            },
            NativePhase::TerminateVm { target } => {
                meter.terminate_vm(target)?;
                self.finished = true;
                Ok(Progress::Done(ReturnPayload::Value(Value::None)))
            }
            NativePhase::DisposeVm { target } => {
                meter.dispose_vm(target)?;
                self.finished = true;
                Ok(Progress::Done(ReturnPayload::Value(Value::None)))
            }
            NativePhase::Ready(value) => {
                self.finished = true;
                Ok(Progress::Done(ReturnPayload::Value(value)))
            }
        }
    }
}

impl Trace for VmRunJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.program.trace_handles(visitor);
        if let (Some(program), Some(execution)) = (&self.program, &self.execution) {
            execution.trace_for_program(program, visitor);
        } else {
            self.execution.trace_handles(visitor);
        }
        self.output.trace_handles(visitor);
    }
}

impl Trace for NativeCallJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match &self.phase {
            NativePhase::Input(job) => job.trace_handles(visitor),
            NativePhase::CreateVm { source, output, .. } => {
                source.trace_handles(visitor);
                output.trace_handles(visitor);
            }
            NativePhase::CompileVm { output, .. } => output.trace_handles(visitor),
            NativePhase::RunVm(job) => job.trace_handles(visitor),
            NativePhase::WorkspaceQuery(job) => job.trace_handles(visitor),
            NativePhase::WorkspaceMutation(job) => job.trace_handles(visitor),
            NativePhase::MakeDir(job) => job.trace_handles(visitor),
            NativePhase::ListDir(job) => job.trace_handles(visitor),
            NativePhase::FileTransfer(job) => job.trace_handles(visitor),
            NativePhase::TreeOperation(job) => job.trace_handles(visitor),
            NativePhase::FeedVmInput(job) => job.trace_handles(visitor),
            NativePhase::Dict(job) => job.trace_handles(visitor),
            NativePhase::Render(job) => job.trace_handles(visitor),
            NativePhase::Conversion(job) => job.trace_handles(visitor),
            NativePhase::Wrap(job) => job.trace_handles(visitor),
            NativePhase::Unwrap(job) => job.trace_handles(visitor),
            NativePhase::TerminateVm { target } | NativePhase::DisposeVm { target } => {
                target.trace_handles(visitor);
            }
            NativePhase::Ready(value) => value.trace_handles(visitor),
        }
    }
}
