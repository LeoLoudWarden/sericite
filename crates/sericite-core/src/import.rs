use crate::accounting::Meter;
use crate::compiler::CompileLimits;
use crate::error::{Error, ErrorKind};
use crate::function::Frame;
use crate::heap::Handle;
use crate::home::HomeReference;
use crate::isa::CallContinuation;
use crate::job::Progress;
use crate::module::{
    CodeIdentity, ModuleEnvironment, ModuleLoadState, ModuleMetadata, ModuleReference,
};
use crate::program::ProgramId;
use crate::trace::Trace;
use crate::value::Value;
use crate::vfs::{WorkspaceQueryJob, WorkspaceQueryKind};

#[derive(Debug, Clone, Copy)]
enum ImportPhase {
    Read,
    Compile,
    Frame,
    Running,
    Done,
}

#[derive(Debug)]
pub(crate) enum ModuleImportProgress {
    Continue,
    Running,
    Frame(Box<Frame>),
    Done(Value),
}

#[derive(Debug)]
pub(crate) struct ModuleImportJob {
    name: String,
    continuation: CallContinuation,
    phase: ImportPhase,
    home: Handle,
    workspace: Handle,
    query: Option<WorkspaceQueryJob>,
    path: Option<Handle>,
    source: Option<Handle>,
    program: Option<ProgramId>,
    module: Option<ModuleReference>,
    frame: Option<Frame>,
    retired: Vec<(Option<Handle>, Option<ProgramId>)>,
}

impl ModuleImportJob {
    pub(crate) fn new(
        name: String,
        home: Handle,
        workspace: Handle,
        continuation: CallContinuation,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let cached = meter.heap.home(home)?.state().borrow().module_named(&name);
        if let Some(cached) = cached {
            return match cached.state.borrow().state() {
                ModuleLoadState::Loaded => Ok(Self {
                    name,
                    continuation,
                    phase: ImportPhase::Done,
                    home,
                    workspace,
                    query: None,
                    path: None,
                    source: None,
                    program: None,
                    module: Some(cached.clone()),
                    frame: None,
                    retired: Vec::new(),
                }),
                ModuleLoadState::Loading => {
                    Err(Error::new(ErrorKind::ImportError, "circular module import")
                        .with_diagnostic(format!("circular import: {name}")))
                }
            };
        }
        let path = meter.allocate_string(name.len() + 11)?;
        meter.write_render_byte(path, b'/')?;
        for &byte in name.as_bytes() {
            meter.write_render_byte(path, byte)?;
        }
        for &byte in b".sericite" {
            meter.write_render_byte(path, byte)?;
        }
        let query = WorkspaceQueryJob::new(WorkspaceQueryKind::ReadFile, path, meter)?;
        Ok(Self {
            name,
            continuation,
            phase: ImportPhase::Read,
            home,
            workspace,
            query: Some(query),
            path: Some(path),
            source: None,
            program: None,
            module: None,
            frame: None,
            retired: Vec::new(),
        })
    }

    pub(crate) fn code(&self) -> Option<CodeIdentity> {
        self.module
            .as_ref()
            .map(|module| module.state.borrow().code())
    }

    pub(crate) fn continuation(&self) -> CallContinuation {
        self.continuation
    }

    fn compile(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let source = self
            .source
            .take()
            .ok_or_else(|| Error::internal("module source is missing"))?;
        let text = std::str::from_utf8(&meter.string(source)?.bytes)
            .map_err(|_| Error::new(ErrorKind::SyntaxError, "module source is not valid UTF-8"))?
            .to_owned();
        let metadata = ModuleMetadata::new(
            format!("/{}.sericite", self.name),
            self.name.clone(),
            String::new(),
        );
        let text_receipt = meter.allocate_scratch(text.capacity() as u64)?;
        let program = meter.compile_module(&text, metadata, CompileLimits::default());
        meter.release_scratch(text_receipt);
        meter.release(source)?;
        let program = program?;
        let environment = ModuleEnvironment::prepare_exec(None, &program, meter)?;
        let program_id = meter.insert_program(program);
        let module = meter.allocate_module(
            ModuleMetadata::new(
                format!("/{}.sericite", self.name),
                self.name.clone(),
                String::new(),
            ),
            program_id,
            Some(program_id),
            None,
            ModuleLoadState::Loading,
        )?;
        *module.state.borrow_mut().environment_mut() = environment;
        meter.register_module(self.home, module.clone())?;
        self.program = Some(program_id);
        self.module = Some(module);
        Ok(())
    }

    fn prepare_frame(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let program_id = self
            .program
            .ok_or_else(|| Error::internal("module program is missing"))?;
        let home = HomeReference {
            handle: self.home,
            state: meter.heap.home(self.home)?.state(),
        };
        let program = meter.take_program(program_id)?;
        let allocated: Result<Frame, Error> = (|| {
            let mut frame = Frame::allocate(
                crate::function::FrameCode::Root(program_id),
                &program.code,
                Some(self.continuation),
                None,
                0,
                Some(home),
                meter,
            )?;
            loop {
                if frame.initialize_step(meter)? {
                    break;
                }
            }
            Ok(frame)
        })();
        meter.restore_program(program);
        self.frame = Some(allocated?);
        self.phase = ImportPhase::Frame;
        Ok(())
    }

    fn step_inner(&mut self, meter: &mut Meter<'_>) -> Result<ModuleImportProgress, Error> {
        match self.phase {
            ImportPhase::Read => {
                let query = self
                    .query
                    .as_mut()
                    .ok_or_else(|| Error::internal("module read job is missing"))?;
                match query.step(self.workspace, meter)? {
                    Progress::Continue => Ok(ModuleImportProgress::Continue),
                    Progress::Done(Value::String(source)) => {
                        self.query = None;
                        self.source = Some(source);
                        if let Some(path) = self.path.take() {
                            meter.release(path)?;
                        }
                        self.phase = ImportPhase::Compile;
                        Ok(ModuleImportProgress::Continue)
                    }
                    Progress::Done(_) => Err(Error::internal("module read returned a non-string")),
                }
            }
            ImportPhase::Compile => {
                self.compile(meter)?;
                self.prepare_frame(meter)?;
                Ok(ModuleImportProgress::Continue)
            }
            ImportPhase::Frame => {
                let frame = self
                    .frame
                    .take()
                    .ok_or_else(|| Error::internal("module frame is missing"))?;
                self.phase = ImportPhase::Running;
                Ok(ModuleImportProgress::Frame(Box::new(frame)))
            }
            ImportPhase::Running => Ok(ModuleImportProgress::Running),
            ImportPhase::Done => {
                let module = self
                    .module
                    .as_ref()
                    .ok_or_else(|| Error::internal("cached module is missing"))?;
                Ok(ModuleImportProgress::Done(Value::Module(module.handle)))
            }
        }
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<ModuleImportProgress, Error> {
        let result = self.step_inner(meter);
        if let Err(error) = result {
            let error = if matches!(
                error.kind,
                ErrorKind::FileNotFound | ErrorKind::IsDirectory | ErrorKind::NotDirectory
            ) {
                Error::new(ErrorKind::ImportError, "module not found")
                    .with_diagnostic(format!("module '{}' not found", self.name))
            } else {
                error
            };
            let _ = self.abort(meter);
            return Err(error);
        }
        result
    }

    pub(crate) fn complete(&mut self, _meter: &mut Meter<'_>) -> Result<Handle, Error> {
        let module = self
            .module
            .take()
            .ok_or_else(|| Error::internal("module completion is missing"))?;
        module.state.borrow_mut().mark_loaded();
        self.phase = ImportPhase::Done;
        Ok(module.handle)
    }

    pub(crate) fn abort(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(query) = self.query.take() {
            query.abort(meter)?;
        }
        if let Some(path) = self.path.take() {
            meter.release(path)?;
        }
        if let Some(source) = self.source.take() {
            meter.release(source)?;
        }
        if let Some(frame) = self.frame.take() {
            frame.abort(meter)?;
        }
        if let Some(module) = self.module.take() {
            let code = module.state.borrow().code();
            let mut parts = meter.unregister_module(self.home, code)?;
            parts.environment.release_unused(meter);
            self.retired
                .push((parts.parent.take(), parts.program.take()));
        } else if let Some(program) = self.program.take() {
            self.retired.push((None, Some(program)));
        }
        Ok(())
    }

    pub(crate) fn take_retired(&mut self) -> Vec<(Option<Handle>, Option<ProgramId>)> {
        std::mem::take(&mut self.retired)
    }
}

impl Trace for ModuleImportJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.home.trace_handles(visitor);
        self.workspace.trace_handles(visitor);
        self.query.trace_handles(visitor);
        self.path.trace_handles(visitor);
        self.source.trace_handles(visitor);
        self.module.trace_handles(visitor);
        self.frame.trace_handles(visitor);
    }
}

#[derive(Debug)]
pub(crate) struct ModuleAttributeJob {
    module: Handle,
    name: String,
}

impl ModuleAttributeJob {
    pub(crate) fn new(module: Handle, name: &str) -> Self {
        Self {
            module,
            name: name.to_owned(),
        }
    }

    pub(crate) fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let module = meter.module(self.module)?;
        let module = module.state.borrow();
        let value = module
            .environment()
            .named_binding_metered(&self.name, meter)?
            .ok_or_else(|| {
                Error::attribute_diagnostic(format!("module has no attribute '{}'", self.name))
            })?;
        Ok(Progress::Done(value))
    }
}

impl Trace for ModuleAttributeJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.module.trace_handles(visitor);
    }
}
