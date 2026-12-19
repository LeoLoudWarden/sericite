use crate::accounting::Meter;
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

pub(crate) fn resolve_module_name(
    metadata: &ModuleMetadata,
    name: &str,
    level: u32,
    meter: &mut Meter<'_>,
) -> Result<String, Error> {
    if level == 0 {
        meter.work(name.len() as u64)?;
        return Ok(name.to_owned());
    }
    let mut base = metadata.package();
    if base.is_empty() {
        return Err(Error::new(
            ErrorKind::ImportError,
            "relative import outside a package",
        ));
    }
    for _ in 1..level {
        meter.work(base.len() as u64)?;
        base = base.rsplit_once('.').map_or("", |(parent, _)| parent);
        if base.is_empty() {
            return Err(Error::new(
                ErrorKind::ImportError,
                "relative import escapes the package root",
            ));
        }
    }
    let full_name = if name.is_empty() {
        base.to_owned()
    } else {
        format!("{base}.{name}")
    };
    meter.work(full_name.len() as u64)?;
    Ok(full_name)
}

fn workspace_query(
    kind: WorkspaceQueryKind,
    path: Handle,
    home: Handle,
    meter: &mut Meter<'_>,
) -> Result<WorkspaceQueryJob, Error> {
    let owner = meter.heap.home(home)?.state().borrow().account;
    Ok(WorkspaceQueryJob::new(kind, path, meter)?.with_owner(owner))
}

#[derive(Debug, Clone, Copy)]
enum ImportPhase {
    CheckFile,
    CheckPackage,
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
    file_path: Option<Handle>,
    package_path: Option<Handle>,
    path: Option<Handle>,
    file_logical_path: String,
    package_logical_path: String,
    logical_path: Option<String>,
    file_exists: bool,
    is_package: bool,
    parent: Option<Handle>,
    source: Option<Handle>,
    program: Option<ProgramId>,
    module: Option<ModuleReference>,
    owns_module: bool,
    registered: bool,
    frame: Option<Frame>,
    retired: Vec<(Option<Handle>, Option<ProgramId>)>,
}

impl ModuleImportJob {
    fn module_paths(root: &str, name: &str) -> (String, String) {
        let root = root.trim_end_matches('/');
        let stem = name.replace('.', "/");
        (
            format!("{root}/{stem}.sericite"),
            format!("{root}/{stem}/__init__.sericite"),
        )
    }

    fn allocate_path(text: &str, meter: &mut Meter<'_>) -> Result<Handle, Error> {
        let path = meter.allocate_string(text.len())?;
        for &byte in text.as_bytes() {
            if let Err(error) = meter.write_render_byte(path, byte) {
                meter.release(path)?;
                return Err(error);
            }
        }
        Ok(path)
    }

    pub(crate) fn new(
        name: String,
        home: Handle,
        workspace: Handle,
        continuation: CallContinuation,
        allow_loading: bool,
        circular_chain: Option<String>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let (cached, parent, root) = {
            let home = meter.heap.home(home)?.state();
            let home = home.borrow();
            let cached = home.module_named(&name);
            let parent = name
                .rsplit_once('.')
                .map(|(parent_name, _)| home.module_named(parent_name));
            (cached, parent, home.module_root().to_owned())
        };
        if let Some(cached) = cached {
            if cached.state.borrow().state() == ModuleLoadState::Loading && !allow_loading {
                let chain = circular_chain.unwrap_or(name);
                return Err(Error::new(ErrorKind::ImportError, "circular module import")
                    .with_diagnostic(format!("circular import: {chain}")));
            }
            let cached_parent = parent.flatten().map(|module| module.handle);
            if let Some(parent_handle) = cached_parent {
                let parent = meter.module(parent_handle)?;
                let attached = parent
                    .state
                    .borrow_mut()
                    .environment_mut()
                    .attach_named_binding(
                        name.rsplit('.').next().unwrap_or(&name),
                        Value::Module(cached.handle),
                        meter,
                    )?;
                if !attached {
                    return Err(Error::internal("parent package environment is unavailable"));
                }
                cached.state.borrow_mut().parent = Some(parent_handle);
            }
            return Ok(Self {
                name,
                continuation,
                phase: ImportPhase::Done,
                home,
                workspace,
                query: None,
                file_path: None,
                package_path: None,
                path: None,
                file_logical_path: String::new(),
                package_logical_path: String::new(),
                logical_path: None,
                file_exists: false,
                is_package: false,
                parent: cached_parent,
                source: None,
                program: None,
                module: Some(cached.clone()),
                owns_module: false,
                registered: false,
                frame: None,
                retired: Vec::new(),
            });
        }
        let parent = match parent {
            Some(Some(parent)) => {
                if !parent.state.borrow().is_package() {
                    let parent_name = self_parent_name(&name);
                    return Err(Error::new(
                        ErrorKind::ImportError,
                        "module parent is not a package",
                    )
                    .with_diagnostic(format!("module '{parent_name}' is not a package")));
                }
                Some(parent.handle)
            }
            Some(None) => {
                return Err(
                    Error::new(ErrorKind::ImportError, "parent package is not loaded")
                        .with_diagnostic(format!("module '{}' not found", self_parent_name(&name))),
                );
            }
            None => None,
        };
        let (file_logical_path, package_logical_path) = Self::module_paths(&root, &name);
        let file_path = Self::allocate_path(&file_logical_path, meter)?;
        let package_path = match Self::allocate_path(&package_logical_path, meter) {
            Ok(path) => path,
            Err(error) => {
                meter.release(file_path)?;
                return Err(error);
            }
        };
        let query = match workspace_query(WorkspaceQueryKind::PathExists, file_path, home, meter) {
            Ok(query) => query,
            Err(error) => {
                meter.release(file_path)?;
                meter.release(package_path)?;
                return Err(error);
            }
        };
        Ok(Self {
            name,
            continuation,
            phase: ImportPhase::CheckFile,
            home,
            workspace,
            query: Some(query),
            file_path: Some(file_path),
            package_path: Some(package_path),
            path: None,
            file_logical_path,
            package_logical_path,
            logical_path: None,
            file_exists: false,
            is_package: false,
            parent,
            source: None,
            program: None,
            module: None,
            owns_module: false,
            registered: false,
            frame: None,
            retired: Vec::new(),
        })
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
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
            .ok_or_else(|| Error::internal("module source is missing"))?;
        let text = std::str::from_utf8(&meter.string(source)?.bytes)
            .map_err(|_| Error::new(ErrorKind::SyntaxError, "module source is not valid UTF-8"))?
            .to_owned();
        let logical_path = self
            .logical_path
            .clone()
            .ok_or_else(|| Error::internal("module logical path is missing"))?;
        let package = if self.is_package {
            self.name.clone()
        } else {
            self_parent_name(&self.name).to_owned()
        };
        let metadata = ModuleMetadata::new(logical_path, self.name.clone(), package);
        let text_receipt = meter.allocate_scratch(text.capacity() as u64)?;
        let compile_limits = meter.effective_compile_limits()?;
        let program = meter.compile_module(&text, metadata.clone(), compile_limits);
        meter.release_scratch(text_receipt);
        meter.release(source)?;
        self.source = None;
        let program = program?;
        let program_id = meter.insert_program(program);
        self.program = Some(program_id);
        let program = meter.take_program(program_id)?;
        let environment = ModuleEnvironment::prepare_exec(None, &program, meter);
        meter.restore_program(program);
        let environment = environment?;
        let module = meter.allocate_module(
            metadata,
            program_id,
            Some(program_id),
            self.parent,
            ModuleLoadState::Loading,
        )?;
        *module.state.borrow_mut().environment_mut() = environment;
        self.module = Some(module.clone());
        self.owns_module = true;
        meter.register_module(self.home, module)?;
        self.registered = true;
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

    fn begin_package_check(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let path = self
            .package_path
            .ok_or_else(|| Error::internal("module package path is missing"))?;
        self.query = Some(workspace_query(
            WorkspaceQueryKind::PathExists,
            path,
            self.home,
            meter,
        )?);
        self.phase = ImportPhase::CheckPackage;
        Ok(())
    }

    fn begin_read(&mut self, package_exists: bool, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.file_exists && package_exists {
            return Err(
                Error::new(ErrorKind::ImportError, "module is a file and a package")
                    .with_diagnostic(format!(
                        "module '{}' is both a file and a package",
                        self.name
                    )),
            );
        }
        if !self.file_exists && !package_exists {
            return Err(Error::new(ErrorKind::ImportError, "module not found")
                .with_diagnostic(format!("module '{}' not found", self.name)));
        }
        self.is_package = package_exists;
        let (selected, other, logical_path) = if package_exists {
            (
                self.package_path.take(),
                self.file_path.take(),
                self.package_logical_path.clone(),
            )
        } else {
            (
                self.file_path.take(),
                self.package_path.take(),
                self.file_logical_path.clone(),
            )
        };
        let path = selected.ok_or_else(|| Error::internal("selected module path is missing"))?;
        if let Some(other) = other {
            meter.release(other)?;
        }
        self.logical_path = Some(logical_path);
        self.path = Some(path);
        self.query = Some(workspace_query(
            WorkspaceQueryKind::ReadFile,
            path,
            self.home,
            meter,
        )?);
        self.phase = ImportPhase::Read;
        Ok(())
    }

    fn step_inner(&mut self, meter: &mut Meter<'_>) -> Result<ModuleImportProgress, Error> {
        match self.phase {
            ImportPhase::CheckFile | ImportPhase::CheckPackage | ImportPhase::Read => {
                let phase = self.phase;
                let query = self
                    .query
                    .as_mut()
                    .ok_or_else(|| Error::internal("module workspace query is missing"))?;
                match query.step(self.workspace, meter)? {
                    Progress::Continue => Ok(ModuleImportProgress::Continue),
                    Progress::Done(Value::Bool(exists))
                        if matches!(phase, ImportPhase::CheckFile) =>
                    {
                        self.query = None;
                        self.file_exists = exists;
                        self.begin_package_check(meter)?;
                        Ok(ModuleImportProgress::Continue)
                    }
                    Progress::Done(Value::Bool(package_exists))
                        if matches!(phase, ImportPhase::CheckPackage) =>
                    {
                        self.query = None;
                        self.begin_read(package_exists, meter)?;
                        Ok(ModuleImportProgress::Continue)
                    }
                    Progress::Done(Value::String(source)) if matches!(phase, ImportPhase::Read) => {
                        self.query = None;
                        self.source = Some(source);
                        if let Some(path) = self.path.take() {
                            meter.release(path)?;
                        }
                        self.phase = ImportPhase::Compile;
                        Ok(ModuleImportProgress::Continue)
                    }
                    Progress::Done(_) => {
                        Err(Error::internal("module query returned the wrong type"))
                    }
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

    pub(crate) fn complete(&mut self, meter: &mut Meter<'_>) -> Result<Handle, Error> {
        let result = (|| {
            let module = self
                .module
                .as_ref()
                .cloned()
                .ok_or_else(|| Error::internal("module completion is missing"))?;
            if let Some(parent) = self.parent {
                let parent = meter.module(parent)?;
                let attached = parent
                    .state
                    .borrow_mut()
                    .environment_mut()
                    .attach_named_binding(
                        self.name.rsplit('.').next().unwrap_or(&self.name),
                        Value::Module(module.handle),
                        meter,
                    )?;
                if !attached {
                    return Err(Error::internal("parent package environment is unavailable"));
                }
            }
            module.state.borrow_mut().mark_loaded();
            self.module.take();
            self.program = None;
            self.owns_module = false;
            self.registered = false;
            self.phase = ImportPhase::Done;
            Ok(module.handle)
        })();
        if result.is_err() {
            let _ = self.abort(meter);
        }
        result
    }

    pub(crate) fn abort(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(query) = self.query.take() {
            query.abort(meter)?;
        }
        if let Some(path) = self.file_path.take() {
            meter.release(path)?;
        }
        if let Some(path) = self.package_path.take() {
            meter.release(path)?;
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
            if self.owns_module {
                if self.registered {
                    let home = meter.heap.home(self.home)?.state();
                    let module_count = home.borrow().modules.len();
                    for index in 0..module_count {
                        let candidate = home.borrow().modules.get(index).cloned();
                        if let Some(candidate) = candidate {
                            let is_child = candidate.state.borrow().parent() == Some(module.handle);
                            if is_child {
                                candidate.state.borrow_mut().parent = None;
                            }
                        }
                    }
                }
                let mut parts = if self.registered {
                    let code = module.state.borrow().code();
                    meter.unregister_module(self.home, code)?
                } else {
                    meter.detach_module(module.handle)?
                };
                parts.environment.release_unused(meter);
                parts.parent.take();
                self.retired.push((None, parts.program.take()));
                self.program = None;
                self.owns_module = false;
                self.registered = false;
            }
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
        self.file_path.trace_handles(visitor);
        self.package_path.trace_handles(visitor);
        self.path.trace_handles(visitor);
        self.parent.trace_handles(visitor);
        self.source.trace_handles(visitor);
        self.module.trace_handles(visitor);
        self.frame.trace_handles(visitor);
    }
}

fn self_parent_name(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(parent, _)| parent)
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
