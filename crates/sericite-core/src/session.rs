use crate::Kernel;
use crate::accounting::{AccountId, Meter, ResourceLimits};
use crate::compiler::CompileLimits;
use crate::debug::DebugPosition;
use crate::engine::EngineRoots;
use crate::error::{Error, ErrorKind, with_cleanup};
use crate::function::HostCallView;
use crate::heap::Handle;
use crate::home::HomeReference;
use crate::job::Progress;
use crate::module::ModuleMetadata;
use crate::observation::{HostEvent, HostEventData, StateReason};
use crate::program::ProgramId;
use crate::snapshot::{ErrorSnapshot, SnapshotInput, SnapshotState};
use crate::unicode_identifiers::is_identifier_text;
use crate::value::{SequenceKind, Value};
use crate::vfs::directory::{ListDirJob, MakeDirJob};
use crate::vfs::mutation::{WorkspaceMutationJob, WorkspaceMutationKind};
use crate::vfs::transfer::{FileTransferJob, FileTransferKind};
use crate::vfs::tree::{TreeOperationJob, TreeOperationKind};
use crate::vfs::{PathNormalizeJob, WorkspaceQueryJob, WorkspaceQueryKind};
use crate::vm::RegisterVm;

#[derive(Debug)]
pub struct HostSessionOptions<'a> {
    pub source: Option<&'a str>,
    pub entry_file: Option<&'a str>,
    pub files: &'a [(&'a str, &'a str)],
    pub limits: ResourceLimits,
    pub compile_limits: CompileLimits,
    pub debug_result: bool,
}

#[derive(Debug)]
pub struct HostSession {
    kernel: Kernel,
    account: AccountId,
    program: Option<ProgramId>,
    execution: Option<RegisterVm>,
    compile_work: u64,
    debug_result: bool,
    opening_error: Option<Error>,
    terminal_error: Option<Error>,
    failed: bool,
    pending_host_call: Option<HostCallView>,
    creation_pending: bool,
    observed_state: crate::heap::VmState,
    terminated: bool,
    disposed: bool,
    stop_requested: bool,
    vfs_override: Option<Handle>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionView {
    pub stdout: Vec<u8>,
    pub source: Option<ProgramId>,
    pub work: u64,
    pub compile_work: u64,
    pub output_octets: u64,
    pub live_heap_bytes: u64,
    pub retired: u64,
    pub frame_depth: u32,
    pub events: Vec<crate::observation::HostEvent>,
    pub done: bool,
    pub waiting_input: bool,
    pub paused: bool,
    pub failed: bool,
    pub failure_kind: Option<ErrorKind>,
    pub terminated: bool,
    pub host_call: Option<HostCallView>,
}

fn host_string(text: &str, meter: &mut Meter<'_>) -> Result<Handle, Error> {
    let output = meter.allocate_string(text.len())?;
    for &byte in text.as_bytes() {
        if let Err(error) = meter.write_render_byte(output, byte) {
            meter.release(output)?;
            return Err(error);
        }
    }
    Ok(output)
}

fn normalize_debug_path(
    path: Option<&str>,
    meter: &mut Meter<'_>,
) -> Result<Option<String>, Error> {
    let Some(path) = path else {
        return Ok(None);
    };
    let handle = host_string(path, meter)?;
    let mut job = PathNormalizeJob::new(handle, meter)?;
    let result = (|| {
        loop {
            match job.step(meter)? {
                Progress::Continue => {}
                Progress::Done(normalized) => return Ok(Some(normalized.into_string(meter)?)),
            }
        }
    })();
    if result.is_err() {
        job.abort(meter);
    }
    let released = meter.release(handle);
    with_cleanup(result, released)
}

fn seed_file(
    workspace: Handle,
    path: &str,
    text: &str,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    let path = host_string(path, meter)?;
    let text = match host_string(text, meter) {
        Ok(text) => text,
        Err(error) => {
            meter.release(path)?;
            return Err(error);
        }
    };
    let mut job = match WorkspaceMutationJob::new(
        WorkspaceMutationKind::WriteFile,
        path,
        Some(text),
        meter,
    ) {
        Ok(job) => job,
        Err(error) => {
            let path_result = meter.release(path);
            let text_result = meter.release(text);
            let _ = path_result.and(text_result);
            return Err(error);
        }
    };
    job.set_workspace_limits(false);
    let result = (|| {
        loop {
            match job.step(workspace, meter)? {
                Progress::Continue => {}
                Progress::Done(Value::None) => return Ok(()),
                Progress::Done(_) => {
                    return Err(Error::internal("workspace seed returned a value"));
                }
            }
        }
    })();
    let aborted = if result.is_err() {
        job.abort(meter)
    } else {
        Ok(())
    };
    let path_result = meter.release(path);
    let text_result = meter.release(text);
    result.and(aborted).and(path_result).and(text_result)
}

fn read_entry_file(
    workspace: Handle,
    path: &str,
    meter: &mut Meter<'_>,
) -> Result<(String, ModuleMetadata), Error> {
    let path = host_string(path, meter)?;
    let mut normalizer = match PathNormalizeJob::new(path, meter) {
        Ok(job) => job,
        Err(error) => {
            meter.release(path)?;
            return Err(error);
        }
    };
    let normalized = loop {
        match normalizer.step(meter) {
            Ok(Progress::Continue) => {}
            Ok(Progress::Done(normalized)) => match normalized.into_string(meter) {
                Ok(normalized) => break normalized,
                Err(mut error) => {
                    if let Err(cleanup) = meter.release(path) {
                        error = error.after_cleanup(cleanup);
                    }
                    return Err(error);
                }
            },
            Err(error) => {
                normalizer.abort(meter);
                meter.release(path)?;
                return Err(error);
            }
        }
    };
    let mut job = match WorkspaceQueryJob::new(WorkspaceQueryKind::ReadFile, path, meter) {
        Ok(job) => job,
        Err(error) => {
            meter.release(path)?;
            return Err(error);
        }
    };
    let result = (|| {
        loop {
            match job.step(workspace, meter)? {
                Progress::Continue => {}
                Progress::Done(Value::String(output)) => return Ok(output),
                Progress::Done(_) => {
                    return Err(Error::internal(
                        "workspace entry read returned a non-string",
                    ));
                }
            }
        }
    })();
    let aborted = if result.is_err() {
        job.abort(meter)
    } else {
        Ok(())
    };
    let path_result = meter.release(path);
    let output = match result {
        Ok(output) => match aborted.and(path_result) {
            Ok(()) => output,
            Err(error) => {
                let _ = meter.release(output);
                return Err(error);
            }
        },
        Err(error) => {
            let _ = aborted.and(path_result);
            return Err(error);
        }
    };
    let text = meter.string(output).and_then(|text| {
        std::str::from_utf8(&text.bytes)
            .map(str::to_owned)
            .map_err(|_| Error::internal("workspace entry is not valid UTF-8"))
    });
    let released = meter.release(output);
    match text {
        Ok(text) => {
            released?;
            Ok((text, ModuleMetadata::entry_file(normalized)))
        }
        Err(error) => {
            let _ = released;
            Err(error)
        }
    }
}

fn release_unused_workspace(kernel: &mut Kernel, account: AccountId, workspace: Handle) {
    if let Ok(route) = kernel.route(&[account]) {
        let _ = kernel.meter(route).release(workspace);
    }
}

impl HostSession {
    fn failure_state(error: &Error) -> crate::heap::VmState {
        if error.kind == ErrorKind::ResourceExhausted {
            crate::heap::VmState::ResourceExhausted
        } else {
            crate::heap::VmState::Error
        }
    }

    fn initial_state(
        execution: Option<&RegisterVm>,
        opening_error: Option<&Error>,
    ) -> crate::heap::VmState {
        if execution.is_some_and(RegisterVm::is_done) {
            crate::heap::VmState::Done
        } else if let Some(error) = opening_error {
            Self::failure_state(error)
        } else {
            crate::heap::VmState::Ready
        }
    }

    fn set_opening_error(&mut self, error: &Error) {
        self.observed_state = Self::failure_state(error);
        self.terminal_error = Some(error.clone());
        self.opening_error = Some(error.clone());
    }

    fn terminal_error(&self) -> Option<&Error> {
        self.execution
            .as_ref()
            .and_then(RegisterVm::terminal_error)
            .or(self.terminal_error.as_ref())
    }

    pub fn new(
        source: &str,
        limits: ResourceLimits,
        compile_limits: CompileLimits,
        debug_result: bool,
    ) -> Result<Self, Error> {
        let mut kernel = Kernel::new(limits);
        kernel.enable_rooted_disposal();
        let account = kernel.root();
        kernel.ledger.set_compile_limits(account, compile_limits);
        let program = kernel.compile_root(account, source, compile_limits)?;
        let compile_work = program.compile_work();
        let route = kernel.route(&[account])?;
        let mut meter = kernel.meter(route);
        let (execution, opening_error) = match RegisterVm::new(&program, &mut meter) {
            Ok(execution) => (Some(execution), None),
            Err(error) => (None, Some(error)),
        };
        let program = meter.insert_program(program);
        let creation_pending = execution.is_some();
        let observed_state = Self::initial_state(execution.as_ref(), opening_error.as_ref());
        Ok(Self {
            kernel,
            account,
            program: Some(program),
            execution,
            compile_work,
            debug_result,
            opening_error: opening_error.clone(),
            terminal_error: opening_error,
            failed: false,
            pending_host_call: None,
            creation_pending,
            observed_state,
            terminated: false,
            disposed: false,
            stop_requested: false,
            vfs_override: None,
        })
    }

    pub fn new_with_files(
        source: Option<&str>,
        entry_file: Option<&str>,
        files: &[(&str, &str)],
        limits: ResourceLimits,
        compile_limits: CompileLimits,
        debug_result: bool,
    ) -> Result<Self, Error> {
        if source.is_some() == entry_file.is_some() {
            return Err(Error::type_error(
                "exactly one of source and entry_file is required",
            ));
        }
        let mut kernel = Kernel::new(limits);
        kernel.enable_rooted_disposal();
        let account = kernel.root();
        kernel.ledger.set_compile_limits(account, compile_limits);
        let workspace = {
            let route = kernel.route(&[account])?;
            kernel.meter(route).allocate_workspace(account)?
        };
        let prepared = {
            let route = kernel.route(&[account])?;
            let mut meter = kernel.meter(route);
            let prepared = (|| {
                for &(path, text) in files {
                    seed_file(workspace, path, text, &mut meter)?;
                }
                match entry_file {
                    Some(path) => read_entry_file(workspace, path, &mut meter),
                    None => Ok((
                        source
                            .ok_or_else(|| Error::internal("session source is missing"))?
                            .to_owned(),
                        ModuleMetadata::default(),
                    )),
                }
            })();
            if prepared.is_err() {
                let _ = meter.release(workspace);
            }
            prepared
        };
        let (source, metadata) = prepared?;
        let program =
            match kernel.compile_root_with_metadata(account, &source, metadata, compile_limits) {
                Ok(program) => program,
                Err(error) => {
                    release_unused_workspace(&mut kernel, account, workspace);
                    return Err(error);
                }
            };
        let compile_work = program.compile_work();
        let route = kernel.route(&[account])?;
        let mut meter = kernel.meter(route);
        let (execution, opening_error) =
            match RegisterVm::with_workspace(&program, workspace, &mut meter) {
                Ok(execution) => (Some(execution), None),
                Err(error) => {
                    meter.release(workspace)?;
                    (None, Some(error))
                }
            };
        let program = meter.insert_program(program);
        let creation_pending = execution.is_some();
        let observed_state = Self::initial_state(execution.as_ref(), opening_error.as_ref());
        Ok(Self {
            kernel,
            account,
            program: Some(program),
            execution,
            compile_work,
            debug_result,
            opening_error: opening_error.clone(),
            terminal_error: opening_error,
            failed: false,
            pending_host_call: None,
            creation_pending,
            observed_state,
            terminated: false,
            disposed: false,
            stop_requested: false,
            vfs_override: None,
        })
    }

    pub fn new_with_workspace(
        source: Option<&str>,
        entry_file: Option<&str>,
        files: &[(&str, &str)],
        workspace: Handle,
        limits: ResourceLimits,
        compile_limits: CompileLimits,
        debug_result: bool,
    ) -> Result<Self, Error> {
        if source.is_some() == entry_file.is_some() {
            return Err(Error::type_error(
                "exactly one of source and entry_file is required",
            ));
        }
        let mut kernel = Kernel::new(limits);
        kernel.enable_rooted_disposal();
        let account = kernel.root();
        kernel.ledger.set_compile_limits(account, compile_limits);
        {
            let route = kernel.route(&[account])?;
            kernel.meter(route).require_detached_workspace(workspace)?;
        }
        let prepared = {
            let route = kernel.route(&[account])?;
            let mut meter = kernel.meter(route);
            (|| {
                for &(path, text) in files {
                    seed_file(workspace, path, text, &mut meter)?;
                }
                match entry_file {
                    Some(path) => read_entry_file(workspace, path, &mut meter),
                    None => Ok((
                        source
                            .ok_or_else(|| Error::internal("session source is missing"))?
                            .to_owned(),
                        ModuleMetadata::default(),
                    )),
                }
            })()
        };
        let (source, metadata) = prepared?;
        let program =
            match kernel.compile_root_with_metadata(account, &source, metadata, compile_limits) {
                Ok(program) => program,
                Err(error) => {
                    return Err(error);
                }
            };
        let compile_work = program.compile_work();
        let route = kernel.route(&[account])?;
        let mut meter = kernel.meter(route);
        let (execution, opening_error) =
            match RegisterVm::with_workspace(&program, workspace, &mut meter) {
                Ok(execution) => (Some(execution), None),
                Err(error) => {
                    meter.release(workspace)?;
                    (None, Some(error))
                }
            };
        let program = meter.insert_program(program);
        let creation_pending = execution.is_some();
        let observed_state = Self::initial_state(execution.as_ref(), opening_error.as_ref());
        Ok(Self {
            kernel,
            account,
            program: Some(program),
            execution,
            compile_work,
            debug_result,
            opening_error: opening_error.clone(),
            terminal_error: opening_error,
            failed: false,
            pending_host_call: None,
            creation_pending,
            observed_state,
            terminated: false,
            disposed: false,
            stop_requested: false,
            vfs_override: None,
        })
    }

    pub fn reopen_with_workspace(
        &mut self,
        options: HostSessionOptions<'_>,
        mut workspace: Handle,
    ) -> Result<(), Error> {
        let HostSessionOptions {
            source,
            entry_file,
            files,
            limits,
            compile_limits,
            debug_result,
        } = options;
        if source.is_some() == entry_file.is_some() {
            return Err(Error::type_error(
                "exactly one of source and entry_file is required",
            ));
        }
        self.kernel.ledger.set_limits(self.account, limits);
        self.kernel
            .ledger
            .set_compile_limits(self.account, compile_limits);
        let original = workspace;
        workspace = {
            let route = self.kernel.route(&[self.account])?;
            self.kernel
                .meter(route)
                .stage_detached_workspace(workspace)?
        };
        self.vfs_override = Some(original);
        let previous_execution = self.execution.take();
        let previous_program = self.program.take();
        {
            let route = self.kernel.route(&[self.account])?;
            let mut meter = self.kernel.meter(route);
            if let Some(execution) = previous_execution {
                meter.dispose_debug_target(execution.debug_target_handle());
                execution.dispose(&mut meter)?;
            }
            if let Some(program) = previous_program {
                meter.dispose_program(program)?;
            }
        }
        let _ = self.kernel.take_events()?;
        self.pending_host_call = None;
        self.creation_pending = false;
        self.opening_error = None;
        self.terminal_error = None;
        self.failed = false;
        self.terminated = false;
        self.stop_requested = false;
        self.compile_work = 0;
        self.debug_result = debug_result;
        let prepared = {
            let route = self.kernel.route(&[self.account])?;
            let mut meter = self.kernel.meter(route);
            (|| {
                meter.require_detached_workspace(workspace)?;
                for &(path, text) in files {
                    seed_file(workspace, path, text, &mut meter)?;
                }
                match entry_file {
                    Some(path) => read_entry_file(workspace, path, &mut meter),
                    None => Ok((
                        source
                            .ok_or_else(|| Error::internal("session source is missing"))?
                            .to_owned(),
                        ModuleMetadata::default(),
                    )),
                }
            })()
        };
        let (source, metadata) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.set_opening_error(&error);
                return Err(error);
            }
        };
        let program = match self.kernel.compile_root_with_metadata(
            self.account,
            &source,
            metadata,
            compile_limits,
        ) {
            Ok(program) => program,
            Err(error) => {
                self.set_opening_error(&error);
                return Err(error);
            }
        };
        self.compile_work = program.compile_work();
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let execution = match RegisterVm::with_workspace(&program, workspace, &mut meter) {
            Ok(execution) => execution,
            Err(error) => {
                self.set_opening_error(&error);
                return Err(error);
            }
        };
        self.observed_state = if execution.is_done() {
            crate::heap::VmState::Done
        } else {
            crate::heap::VmState::Ready
        };
        self.program = Some(meter.insert_program(program));
        self.execution = Some(execution);
        self.creation_pending = true;
        self.vfs_override = None;
        Ok(())
    }

    pub fn set_buffer_output(&mut self, value: bool) {
        if let Some(execution) = self.execution.as_mut() {
            execution.set_buffer_output(value);
        }
    }

    pub fn install_host_addon(&mut self, name: &str, callback_id: u64) -> Result<(), Error> {
        if name.starts_with("__") || !is_identifier_text(name.as_bytes()) {
            return Err(Error::type_error("invalid host addon name"));
        }
        let account = self.account;
        let route = self.kernel.route(&[account])?;
        let mut meter = self.kernel.meter(route);
        let execution = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        let home_handle = execution.session_home_handle();
        let home_state = meter.heap.home(home_handle)?.state();
        for (existing, _) in home_state.borrow().addons.iter() {
            if meter.string(*existing)?.bytes == name.as_bytes() {
                return Err(Error::type_error("duplicate host addon name"));
            }
        }
        let home = HomeReference {
            handle: home_handle,
            state: home_state,
        };
        let name_handle = host_string(name, &mut meter)?;
        let function = match meter.allocate_host_function(home.clone(), callback_id) {
            Ok(function) => function,
            Err(error) => {
                meter.release(name_handle)?;
                return Err(error);
            }
        };
        meter.function_mut(function)?.granted_name = Some(name_handle);
        let result = home
            .state
            .borrow_mut()
            .addons
            .push((name_handle, Value::Function(function)), &mut meter);
        if let Err(error) = result {
            let _ = meter.release(name_handle);
            let _ = meter.release(function);
            return Err(error);
        }
        Ok(())
    }

    pub fn install_host_output_writer(&mut self, callback_id: u64) -> Result<(), Error> {
        let account = self.account;
        let route = self.kernel.route(&[account])?;
        let mut meter = self.kernel.meter(route);
        let execution = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        let home_handle = execution.session_home_handle();
        let home_state = meter.heap.home(home_handle)?.state();
        let home = HomeReference {
            handle: home_handle,
            state: home_state,
        };
        let name = host_string("output_writer", &mut meter)?;
        let function = match meter.allocate_host_function(home, callback_id) {
            Ok(function) => function,
            Err(error) => {
                meter.release(name)?;
                return Err(error);
            }
        };
        meter.function_mut(function)?.granted_name = Some(name);
        execution.install_output_writer(Some(crate::home::OutputWriter {
            function,
            name,
            host_io: true,
        }));
        Ok(())
    }

    fn emit_created(&mut self) -> Result<(), Error> {
        let Some(execution) = &self.execution else {
            return Ok(());
        };
        let handle = execution.session_home_handle();
        let Ok(route) = self.kernel.route(&[self.account]) else {
            return Ok(());
        };
        let meter = self.kernel.meter(route);
        let Ok(home) = meter.heap.home(handle) else {
            return Ok(());
        };
        let state = home.state();
        let home = state.borrow();
        let limits = meter.ledger.account(home.account)?.limits();
        let filename = home
            .program
            .and_then(|id| meter.programs.get(id).ok())
            .map(|program| program.metadata().logical_path().to_owned())
            .unwrap_or_else(|| "<sericite>".to_owned());
        let mut addons: Vec<String> = home
            .addons
            .iter()
            .filter_map(|(name, _)| String::from_utf8(meter.string(*name).ok()?.bytes.clone()).ok())
            .collect();
        addons.sort();
        let state = if execution.is_done() {
            crate::heap::VmState::Done
        } else {
            crate::heap::VmState::Ready
        };
        meter.heap.observation.push(crate::observation::HostEvent {
            sequence: 0,
            account_id: home.account,
            parent_id: None,
            depth: 0,
            handle,
            data: crate::observation::HostEventData::Created {
                filename,
                limits,
                addons,
                state,
            },
        })?;
        Ok(())
    }

    fn emit_root_state(
        &mut self,
        new_state: crate::heap::VmState,
        reason: StateReason,
        error_kind: Option<ErrorKind>,
    ) -> Result<(), Error> {
        let old_state = self.observed_state;
        if old_state == new_state {
            return Ok(());
        }
        let execution = self
            .execution
            .as_ref()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        let handle = execution.session_home_handle();
        let breakpoint = if new_state == crate::heap::VmState::Paused {
            execution.paused_position().cloned()
        } else {
            None
        };
        let route = self.kernel.route(&[self.account])?;
        let meter = self.kernel.meter(route);
        meter.heap.observation.push(HostEvent {
            sequence: 0,
            account_id: self.account,
            parent_id: None,
            depth: 0,
            handle,
            data: HostEventData::StateChanged {
                old_state,
                new_state,
                reason,
                error_kind,
                breakpoint,
            },
        })?;
        self.observed_state = new_state;
        Ok(())
    }

    fn sync_root_execution(&mut self, error: Option<ErrorKind>) -> Result<(), Error> {
        let execution = self
            .execution
            .as_ref()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        let (new_state, reason) = if let Some(kind) = error {
            (
                if kind == ErrorKind::ResourceExhausted {
                    crate::heap::VmState::ResourceExhausted
                } else {
                    crate::heap::VmState::Error
                },
                StateReason::Error,
            )
        } else if execution.paused() {
            (crate::heap::VmState::Paused, StateReason::Breakpoint)
        } else if execution.waiting_input() {
            (crate::heap::VmState::WaitingInput, StateReason::Input)
        } else if execution.is_done() {
            (crate::heap::VmState::Done, StateReason::Return)
        } else {
            return Ok(());
        };
        self.emit_root_state(new_state, reason, error)
    }

    fn resume_root_pause(&mut self) -> Result<(), Error> {
        if self.observed_state == crate::heap::VmState::Paused {
            self.emit_root_state(crate::heap::VmState::Ready, StateReason::Resume, None)?;
        }
        if let Some(execution) = self.execution.as_mut()
            && execution.paused()
        {
            execution.resume_from_pause();
        }
        Ok(())
    }

    pub fn view(&mut self) -> Result<SessionView, Error> {
        if self.creation_pending {
            self.emit_created()?;
            self.creation_pending = false;
        }
        let stdout = self
            .execution
            .as_ref()
            .map(|execution| execution.stdout().bytes())
            .unwrap_or_default();
        let work = self.kernel.account(self.account)?.work_used();
        let output_octets = self.kernel.account(self.account)?.output_octets_used();
        let live_heap_bytes = self.kernel.account(self.account)?.live_heap_bytes();
        let execution = self.execution.as_ref();
        Ok(SessionView {
            stdout,
            source: self.program,
            work,
            compile_work: self.compile_work,
            output_octets,
            live_heap_bytes,
            retired: execution.map_or(0, RegisterVm::instructions_retired),
            frame_depth: execution.map_or(0, RegisterVm::frame_depth),
            events: self.kernel.take_events()?,
            done: execution.is_some_and(RegisterVm::is_done),
            waiting_input: execution.is_some_and(RegisterVm::waiting_input),
            paused: execution.is_some_and(RegisterVm::paused),
            failed: self.failed || self.opening_error.is_some(),
            failure_kind: self.terminal_error().map(|error| error.kind),
            terminated: self.terminated,
            host_call: self.pending_host_call.clone(),
        })
    }

    pub fn snapshot(&mut self) -> Result<SnapshotInput, Error> {
        self.snapshot_using(false)
    }

    pub fn observation_snapshot(&mut self) -> Result<SnapshotInput, Error> {
        self.snapshot_using(true)
    }

    fn snapshot_using(&mut self, observation: bool) -> Result<SnapshotInput, Error> {
        if let Some(execution) = &self.execution {
            let id = self
                .program
                .ok_or_else(|| Error::internal("host session program is missing"))?;
            let route = self.kernel.route(&[self.account])?;
            let mut meter = self.kernel.meter(route);
            if observation {
                meter.ledger.begin_observation()?;
            }
            let result = (|| {
                let program = meter.take_program(id)?;
                let result = execution.snapshot(&program, &mut meter);
                meter.restore_program(program);
                result
            })();
            if observation {
                meter.ledger.end_observation();
            }
            return result;
        }
        let error = self.terminal_error.as_ref().map(|error| ErrorSnapshot {
            kind: error.kind,
            message: error.text().to_owned(),
            line: error.frames.last().and_then(|frame| frame.line),
            column: None,
            frames: error.frames.as_ref().clone(),
        });
        Ok(SnapshotInput {
            state: if self.observed_state == crate::heap::VmState::ResourceExhausted {
                SnapshotState::ResourceExhausted
            } else {
                SnapshotState::Error
            },
            last_line: None,
            next_line: None,
            locals: Vec::new(),
            stdout: String::new(),
            error,
            breakpoint: None,
            work: self.kernel.account(self.account)?.work_used(),
        })
    }

    pub fn snapshot_vm(&mut self, handle: Handle) -> Result<SnapshotInput, Error> {
        self.snapshot_vm_using(handle, false)
    }

    pub fn observation_snapshot_vm(&mut self, handle: Handle) -> Result<SnapshotInput, Error> {
        self.snapshot_vm_using(handle, true)
    }

    fn snapshot_vm_using(
        &mut self,
        handle: Handle,
        observation: bool,
    ) -> Result<SnapshotInput, Error> {
        let route = {
            let route = self.kernel.route(&[self.account])?;
            let meter = self.kernel.meter(route);
            meter.vm_operation_route(handle)?
        };
        let mut meter = self.kernel.meter(route);
        if observation {
            meter.ledger.begin_observation()?;
        }
        let result = crate::native::vm_snapshot_input(handle, None, &mut meter);
        if observation {
            meter.ledger.end_observation();
        }
        result
    }

    pub fn finish_snapshot(
        &mut self,
        input: SnapshotInput,
    ) -> Result<crate::snapshot::Snapshot, Error> {
        self.finish_snapshot_using(input, false)
    }

    pub fn finish_observation_snapshot(
        &mut self,
        input: SnapshotInput,
    ) -> Result<crate::snapshot::Snapshot, Error> {
        self.finish_snapshot_using(input, true)
    }

    fn finish_snapshot_using(
        &mut self,
        input: SnapshotInput,
        observation: bool,
    ) -> Result<crate::snapshot::Snapshot, Error> {
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        if observation {
            meter.ledger.begin_observation()?;
        }
        let result = (|| {
            let mut job = crate::snapshot::SnapshotJob::new(input);
            loop {
                match job.step(&mut meter)? {
                    crate::job::Progress::Continue => {}
                    crate::job::Progress::Done(snapshot) => return Ok(snapshot),
                }
            }
        })();
        if observation {
            meter.ledger.end_observation();
        }
        result
    }

    fn take_opening_error(&mut self) -> Result<(), Error> {
        if let Some(error) = self.opening_error.take() {
            self.failed = true;
            return Err(error);
        }
        if self.failed {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "host session has failed",
            ));
        }
        Ok(())
    }

    fn collect_requested(&mut self) -> Result<(), Error> {
        if !self.kernel.should_collect() {
            return Ok(());
        }
        let mut program = None;
        if let Some(id) = self.program {
            let route = self.kernel.route(&[self.account])?;
            let mut meter = self.kernel.meter(route);
            program = Some(meter.take_program(id)?);
        }
        let result = {
            let mut roots = EngineRoots::default();
            if let (Some(program), Some(execution)) = (program.as_deref(), self.execution.as_ref())
            {
                roots.add_session(program, execution);
            }
            for workspace in self.kernel.heap.detached_workspaces() {
                roots.add_value(Value::Vfs(workspace));
            }
            self.kernel
                .maybe_collect(&roots)
                .map(|_| ())
                .map_err(Error::from)
        };
        if let Some(program) = program {
            let route = self.kernel.route(&[self.account])?;
            self.kernel.meter(route).restore_program(program);
        }
        result
    }

    pub fn waiting_host_call(&self) -> bool {
        self.pending_host_call.is_some()
    }

    pub fn step(&mut self) -> Result<Progress<()>, Error> {
        self.take_opening_error()?;
        if self.terminated {
            return Ok(Progress::Done(()));
        }
        if self.pending_host_call.is_some() {
            return Ok(Progress::Continue);
        }
        let retired_before = self
            .execution
            .as_ref()
            .map_or(0, |execution| execution.instructions_retired());
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let result = {
            let id = self
                .program
                .ok_or_else(|| Error::internal("host session program is missing"))?;
            let execution = self
                .execution
                .as_mut()
                .ok_or_else(|| Error::internal("host session execution is missing"))?;
            let program = meter.take_program(id)?;
            let result = execution.step(&program, &mut meter);
            meter.restore_program(program);
            if let Some(call) = execution.host_call() {
                self.pending_host_call = Some(call);
            }
            result
        };
        let stopped = self.stop_requested
            && self.execution.as_mut().is_some_and(|execution| {
                let safe = !execution.has_pending()
                    && execution.frame_depth() <= 1
                    && (execution.is_done() || execution.instructions_retired() > retired_before);
                if safe {
                    execution.terminate();
                }
                safe
            });
        let stop_result = if stopped {
            self.terminated = true;
            self.emit_root_state(crate::heap::VmState::Terminated, StateReason::Dispose, None)
        } else {
            Ok(())
        };
        let mut result = with_cleanup(result, stop_result);
        result = if stopped && result.is_ok() {
            Ok(Progress::Done(()))
        } else {
            result
        };
        let sync = self.sync_root_execution(result.as_ref().err().map(|error| error.kind));
        let result = with_cleanup(result, sync);
        let collection = self.collect_requested();
        let result = with_cleanup(result, collection);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub fn resume(&mut self) -> Result<(), Error> {
        self.take_opening_error()?;
        self.resume_root_pause()?;
        while self.pending_host_call.is_none()
            && self.execution.as_ref().is_some_and(|execution| {
                !execution.is_done() && !execution.waiting_input() && !execution.paused()
            })
        {
            match self.step()? {
                Progress::Continue => {}
                Progress::Done(()) => break,
            }
        }
        Ok(())
    }

    pub fn debug_result(&self) -> Result<Option<(String, u32)>, Error> {
        if !self.debug_result {
            return Ok(None);
        }
        let program = self
            .program
            .ok_or_else(|| Error::internal("host session program is missing"))?;
        let program = self.kernel.programs.get(program)?;
        let execution = self
            .execution
            .as_ref()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        let Some(result) = execution
            .register(program, "result")
            .and_then(Value::as_bigint)
        else {
            return Err(Error::name("result variable is not defined"));
        };
        let value = self.kernel.bigint(result)?;
        Ok(Some((value.to_hex(), value.bit_length())))
    }

    pub fn step_instruction_debug(&mut self) -> Result<SnapshotInput, Error> {
        self.debug_step(false)
    }

    pub fn step_statement_debug(&mut self) -> Result<SnapshotInput, Error> {
        self.debug_step(true)
    }

    fn debug_step(&mut self, statement: bool) -> Result<SnapshotInput, Error> {
        if self.failed || self.opening_error.is_some() {
            return self.snapshot();
        }
        self.take_opening_error()?;
        if self.terminated {
            return self.snapshot();
        }
        if self.pending_host_call.is_none() {
            self.resume_root_pause()?;
            let result = {
                let execution = self
                    .execution
                    .as_mut()
                    .ok_or_else(|| Error::internal("host session execution is missing"))?;
                let route = self.kernel.route(&[self.account])?;
                let mut meter = self.kernel.meter(route);
                let id = self
                    .program
                    .ok_or_else(|| Error::internal("host session program is missing"))?;
                let program = meter.take_program(id)?;
                let result = if statement {
                    execution.step_statement_debug_with_context(&program, None, &mut meter)
                } else {
                    execution.step_instruction_debug_with_context(&program, None, &mut meter)
                };
                meter.restore_program(program);
                if let Some(call) = execution.host_call() {
                    self.pending_host_call = Some(call);
                }
                result
            };
            let sync = self.sync_root_execution(result.as_ref().err().map(|error| error.kind));
            let result = with_cleanup(result, sync);
            let result = with_cleanup(result, self.collect_requested());
            if let Err(error) = result {
                self.failed = true;
                return Err(error);
            }
        }
        self.snapshot()
    }

    pub fn complete_host_call(&mut self, call_id: u64, response: &[u8]) -> Result<(), Error> {
        let pending = self
            .pending_host_call
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "no host call is pending"))?;
        if pending.call_id != call_id {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "host call response does not match the pending call",
            ));
        }
        let execution = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        execution.complete_host_call(call_id, response)?;
        self.pending_host_call = None;
        Ok(())
    }

    pub fn feed_input(&mut self, value: &str) -> Result<(), Error> {
        if self.failed || self.opening_error.is_some() {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "host session has failed",
            ));
        }
        let execution = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        execution.feed_input(value);
        self.emit_root_state(crate::heap::VmState::Ready, StateReason::Input, None)
    }

    pub fn add_breakpoint(&mut self, line: u32, path: Option<&str>) -> Result<(), Error> {
        if line == 0 {
            return Err(Error::type_error("breakpoint line must be a positive int"));
        }
        let target = self
            .execution
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no execution state"))?
            .debug_target_handle();
        let path = {
            let route = self.kernel.route(&[self.account])?;
            let mut meter = self.kernel.meter(route);
            normalize_debug_path(path, &mut meter)?
        };
        let route = self.kernel.route(&[self.account])?;
        self.kernel
            .meter(route)
            .add_breakpoint(target, DebugPosition::new(line, path))
    }

    pub fn remove_breakpoint(&mut self, line: u32, path: Option<&str>) -> Result<(), Error> {
        if line == 0 {
            return Err(Error::type_error("breakpoint line must be a positive int"));
        }
        let target = self
            .execution
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no execution state"))?
            .debug_target_handle();
        let position = {
            let route = self.kernel.route(&[self.account])?;
            let mut meter = self.kernel.meter(route);
            DebugPosition::new(line, normalize_debug_path(path, &mut meter)?)
        };
        let route = self.kernel.route(&[self.account])?;
        self.kernel
            .meter(route)
            .remove_breakpoint(target, &position)
    }

    pub fn breakpoints(&mut self) -> Result<Vec<DebugPosition>, Error> {
        let target = self
            .execution
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no execution state"))?
            .debug_target_handle();
        let route = self.kernel.route(&[self.account])?;
        self.kernel.meter(route).breakpoints(target)
    }

    pub fn install_argv(&mut self, values: &[String]) -> Result<(), Error> {
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let argv = meter.allocate_sequence(SequenceKind::List, values.len())?;
        for value in values {
            let text = host_string(value, &mut meter)?;
            meter.sequence_mut(argv)?.elements.push(Value::String(text));
        }
        let execution = self
            .execution
            .as_mut()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        execution.install_argv(argv, &mut meter)
    }

    pub fn close_input(&mut self) {
        if let Some(execution) = self.execution.as_mut() {
            execution.close_input();
        }
    }

    pub fn fail_input(&mut self, kind: &str, message: &str) -> Result<(), Error> {
        let kind = ErrorKind::from_host(kind)
            .ok_or_else(|| Error::internal("host virtual IO error kind is invalid"))?;
        let error = Error::new(kind, "host virtual IO failed").with_diagnostic(message.to_owned());
        self.execution
            .as_mut()
            .ok_or_else(|| Error::internal("host session execution is missing"))?
            .fail_input(error)
    }

    fn with_native_vm<R>(
        &mut self,
        operation: impl FnOnce(Handle, &mut Meter<'_>) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let handle = meter.allocate_vm(0)?;
        let mut execution = self
            .execution
            .take()
            .ok_or_else(|| Error::internal("host session execution is missing"))?;
        let (vm, _) = meter.heap.vm_with_receipt_mut(handle)?;
        let replaced_handle = execution.session_home_handle();
        vm.state = self.observed_state;
        vm.debug_target = Some(execution.debug_target_handle());
        vm.debug_owner = false;
        vm.child_account = Some(self.account);
        vm.program = self.program;
        vm.workspace = execution.workspace_handle();
        vm.buffer_output = execution.stdout().buffer_output();
        vm.input = execution.take_input();
        vm.execution = Some(Box::new(execution));
        let result = operation(handle, &mut meter);
        drop(meter);
        let events = self.kernel.take_events()?;
        for event in events {
            if matches!(event.data, HostEventData::Disposed { .. })
                && (event.handle == handle || event.handle == replaced_handle)
            {
                continue;
            }
            self.kernel.heap.observation.push(event)?;
        }
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let (vm, _) = meter.heap.vm_with_receipt_mut(handle)?;
        self.program = vm.program;
        self.execution = vm.execution.take().map(|execution| *execution);
        self.pending_host_call = self.execution.as_ref().and_then(RegisterVm::host_call);
        let released = meter.remove_detached(handle);
        drop(meter);
        let events = self.kernel.take_events()?;
        for event in events {
            if matches!(event.data, HostEventData::Disposed { .. })
                && (event.handle == handle || event.handle == replaced_handle)
            {
                continue;
            }
            self.kernel.heap.observation.push(event)?;
        }
        match (result, released) {
            (Ok(value), Ok(_)) => Ok(value),
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
        }
    }

    pub fn exec(&mut self, source: &str) -> Result<SessionView, Error> {
        if self.terminated {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM cannot accept exec in its current state",
            ));
        }
        let current_id = self
            .program
            .ok_or_else(|| Error::internal("host session program is missing"))?;
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let source_handle = host_string(source, &mut meter)?;
        drop(meter);
        let result = self.with_native_vm(|target, meter| {
            let current = meter.take_program(current_id)?;
            let result = crate::native::exec_host_vm(target, source_handle, &current, meter);
            meter.restore_program(current);
            result
        });
        let release = {
            let route = self.kernel.route(&[self.account])?;
            let mut meter = self.kernel.meter(route);
            meter.release(source_handle)
        };
        let (program, execution) = match result {
            Ok(parts) => parts,
            Err(error) => {
                let _ = release;
                if self.program != Some(current_id) {
                    self.failed = true;
                    self.set_opening_error(&error);
                }
                return Err(error);
            }
        };
        release?;
        self.failed = false;
        self.opening_error = None;
        self.terminal_error = None;
        self.program = Some(program);
        self.execution = Some(*execution);
        self.pending_host_call = self.execution.as_ref().and_then(RegisterVm::host_call);
        self.emit_root_state(crate::heap::VmState::Ready, StateReason::Exec, None)?;
        self.sync_root_execution(None)?;
        self.view()
    }

    pub fn request_dispose(&mut self) {
        self.stop_requested = true;
    }

    pub fn terminate(&mut self) -> Result<(), Error> {
        if !matches!(
            self.observed_state,
            crate::heap::VmState::Ready
                | crate::heap::VmState::WaitingInput
                | crate::heap::VmState::Paused
        ) {
            return Ok(());
        }
        if let Some(execution) = self.execution.as_mut() {
            execution.terminate();
        }
        self.terminated = true;
        self.emit_root_state(
            crate::heap::VmState::Terminated,
            StateReason::Terminate,
            None,
        )
    }

    pub fn take_fs(&mut self) -> Result<Handle, Error> {
        self.with_native_vm(|target, meter| meter.take_vm_workspace(target))
    }

    pub fn commit_detached_workspace(&mut self, workspace: Handle) -> Result<(), Error> {
        let route = self.kernel.route(&[self.account])?;
        self.kernel
            .meter(route)
            .commit_detached_workspace(workspace)
    }

    pub fn set_vfs_override(&mut self, handle: Option<Handle>) {
        self.vfs_override = handle;
    }

    fn active_vfs(&self) -> Result<Handle, Error> {
        if let Some(handle) = self.vfs_override {
            return Ok(handle);
        }
        self.execution
            .as_ref()
            .ok_or_else(|| Error::internal("host session execution is missing"))?
            .workspace_handle()
            .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "VM has no attached VFS"))
    }

    pub fn create_vfs(&mut self) -> Result<Handle, Error> {
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        meter.allocate_detached_workspace()
    }

    pub fn dispose_vfs(&mut self, handle: Handle) -> Result<(), Error> {
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        meter.require_detached_workspace(handle)?;
        meter.release(handle)
    }

    fn query_vfs(&mut self, kind: WorkspaceQueryKind, path: &str) -> Result<Value, Error> {
        let workspace = self.active_vfs()?;
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let source = host_string(path, &mut meter)?;
        let mut job = WorkspaceQueryJob::new(kind, source, &mut meter)?;
        let result = (|| {
            loop {
                match job.step(workspace, &mut meter)? {
                    Progress::Continue => {}
                    Progress::Done(value) => return Ok(value),
                }
            }
        })();
        if result.is_err() {
            let _ = job.abort(&mut meter);
        }
        result
    }

    pub fn read_file(&mut self, path: &str) -> Result<String, Error> {
        let output = self.query_vfs(WorkspaceQueryKind::ReadFile, path)?;
        let Value::String(output) = output else {
            return Err(Error::internal("workspace read returned a non-string"));
        };
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let text = std::str::from_utf8(&meter.string(output)?.bytes)
            .map(str::to_owned)
            .map_err(|_| Error::internal("workspace text is not valid UTF-8"))?;
        meter.release(output)?;
        Ok(text)
    }

    pub fn path_exists(&mut self, path: &str) -> Result<bool, Error> {
        match self.query_vfs(WorkspaceQueryKind::PathExists, path)? {
            Value::Bool(value) => Ok(value),
            _ => Err(Error::internal("workspace existence returned a non-bool")),
        }
    }

    pub fn list_dir(&mut self, path: &str) -> Result<Vec<String>, Error> {
        let workspace = self.active_vfs()?;
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let path = host_string(path, &mut meter)?;
        let mut job = ListDirJob::new(path, &mut meter)?;
        let output = loop {
            match job.step(workspace, &mut meter)? {
                Progress::Continue => {}
                Progress::Done(value) => break value,
            }
        };
        let Value::List(output) = output else {
            return Err(Error::internal("directory listing returned a non-sequence"));
        };
        let elements = meter.sequence(output)?.elements();
        let mut result = Vec::new();
        for value in elements {
            let Value::String(text) = value else {
                return Err(Error::internal("directory entry returned a non-string"));
            };
            result.push(
                std::str::from_utf8(&meter.string(*text)?.bytes)
                    .map(str::to_owned)
                    .map_err(|_| Error::internal("directory entry is not valid UTF-8"))?,
            );
        }
        meter.release(output)?;
        Ok(result)
    }

    fn mutate_vfs(
        &mut self,
        kind: WorkspaceMutationKind,
        path: &str,
        text: Option<&str>,
    ) -> Result<(), Error> {
        let workspace = self.active_vfs()?;
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let path = host_string(path, &mut meter)?;
        let text = match text {
            Some(text) => Some(host_string(text, &mut meter)?),
            None => None,
        };
        let mut job = WorkspaceMutationJob::new(kind, path, text, &mut meter)?;
        job.set_workspace_limits(false);
        loop {
            match job.step(workspace, &mut meter)? {
                Progress::Continue => {}
                Progress::Done(_) => return Ok(()),
            }
        }
    }

    pub fn write_file(&mut self, path: &str, text: &str) -> Result<(), Error> {
        self.mutate_vfs(WorkspaceMutationKind::WriteFile, path, Some(text))
    }

    pub fn delete_file(&mut self, path: &str) -> Result<(), Error> {
        self.mutate_vfs(WorkspaceMutationKind::DeleteFile, path, None)
    }

    fn transfer_file(
        &mut self,
        kind: FileTransferKind,
        source: &str,
        destination: &str,
    ) -> Result<(), Error> {
        let workspace = self.active_vfs()?;
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let source = host_string(source, &mut meter)?;
        let destination = host_string(destination, &mut meter)?;
        let mut job = FileTransferJob::new(kind, source, destination, &mut meter)?;
        job.set_workspace_limits(false);
        loop {
            match job.step(workspace, &mut meter)? {
                Progress::Continue => {}
                Progress::Done(_) => return Ok(()),
            }
        }
    }

    pub fn rename_file(&mut self, source: &str, destination: &str) -> Result<(), Error> {
        self.transfer_file(FileTransferKind::Rename, source, destination)
    }

    pub fn copy_file(&mut self, source: &str, destination: &str) -> Result<(), Error> {
        self.transfer_file(FileTransferKind::Copy, source, destination)
    }

    pub fn make_dir(&mut self, path: &str) -> Result<(), Error> {
        let workspace = self.active_vfs()?;
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let path = host_string(path, &mut meter)?;
        let mut job = MakeDirJob::new(path, &mut meter)?;
        job.set_workspace_limits(false);
        loop {
            match job.step(workspace, &mut meter)? {
                Progress::Continue => {}
                Progress::Done(_) => return Ok(()),
            }
        }
    }

    fn transfer_directory(
        &mut self,
        kind: TreeOperationKind,
        source: &str,
        destination: Option<&str>,
    ) -> Result<(), Error> {
        let workspace = self.active_vfs()?;
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        let source = host_string(source, &mut meter)?;
        let destination = match destination {
            Some(value) => Some(host_string(value, &mut meter)?),
            None => None,
        };
        let mut job = TreeOperationJob::new(kind, source, destination, &mut meter)?;
        job.set_workspace_limits(false);
        loop {
            match job.step(workspace, &mut meter)? {
                Progress::Continue => {}
                Progress::Done(_) => return Ok(()),
            }
        }
    }

    pub fn delete_dir(&mut self, path: &str) -> Result<(), Error> {
        self.transfer_directory(TreeOperationKind::Delete, path, None)
    }

    pub fn rename_dir(&mut self, source: &str, destination: &str) -> Result<(), Error> {
        self.transfer_directory(TreeOperationKind::Rename, source, Some(destination))
    }

    pub fn copy_dir(&mut self, source: &str, destination: &str) -> Result<(), Error> {
        self.transfer_directory(TreeOperationKind::Copy, source, Some(destination))
    }

    pub fn dispose(&mut self) -> Result<SessionView, Error> {
        self.dispose_with_reason(StateReason::Dispose)
    }

    pub fn collect(&mut self) -> Result<SessionView, Error> {
        self.dispose_with_reason(StateReason::Gc)
    }

    pub fn is_disposed(&self) -> bool {
        self.disposed
    }

    pub fn has_detached_workspaces(&self) -> bool {
        self.kernel.heap.has_detached_workspaces()
    }

    fn dispose_with_reason(&mut self, reason: StateReason) -> Result<SessionView, Error> {
        let handle = self.execution.as_ref().map(RegisterVm::session_home_handle);
        if reason == StateReason::Dispose
            && handle.is_some()
            && !matches!(
                self.observed_state,
                crate::heap::VmState::Done
                    | crate::heap::VmState::Error
                    | crate::heap::VmState::ResourceExhausted
                    | crate::heap::VmState::Terminated
            )
        {
            self.emit_root_state(crate::heap::VmState::Terminated, StateReason::Dispose, None)?;
        }
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        meter.set_disposal_reason(reason);
        if let Some(execution) = self.execution.take() {
            meter.dispose_debug_target(execution.debug_target_handle());
            execution.dispose(&mut meter)?;
        }
        if let Some(program) = self.program.take() {
            meter.dispose_program(program)?;
        }
        drop(meter);
        if let Some(handle) = handle {
            let route = self.kernel.route(&[self.account])?;
            let meter = self.kernel.meter(route);
            meter.heap.observation.push(HostEvent {
                sequence: 0,
                account_id: self.account,
                parent_id: None,
                depth: 0,
                handle,
                data: HostEventData::Disposed {
                    reason,
                    state: if reason == StateReason::Dispose {
                        crate::heap::VmState::Terminated
                    } else {
                        self.observed_state
                    },
                },
            })?;
        }
        self.disposed = true;
        self.collect_requested()?;
        self.view()
    }
}

#[cfg(test)]
mod drive_stack_tests {
    use super::*;

    const NESTED_SOURCE: &str = "
n = int(read_file('/depth'))
if n == 0:
    print('leaf')
else:
    fs = VFS()
    fs.write_file('/main', read_file('/main'))
    fs.write_file('/depth', str(n - 1))
    child = VM(entry_file='/main', fs=fs)
    print(child.run(), end='')
";

    fn collect(session: &mut HostSession) {
        let id = session.program.unwrap();
        let program = session.kernel.programs.take(id).unwrap();
        let mut roots = EngineRoots::default();
        roots.add_session(&program, session.execution.as_ref().unwrap());
        session.kernel.run_collection(&roots).unwrap();
        session.kernel.programs.restore(program);
    }

    #[test]
    fn active_drive_stack_survives_collection_at_every_slice() {
        let mut session = HostSession::new_with_files(
            None,
            Some("/main"),
            &[("/main", NESTED_SOURCE), ("/depth", "8")],
            ResourceLimits {
                max_work: None,
                max_nesting_depth: 256,
                max_live_descendants: 512,
                ..ResourceLimits::default()
            },
            CompileLimits::default(),
            false,
        )
        .unwrap();
        for _ in 0..100_000 {
            if session.view().unwrap().done {
                break;
            }
            session.step().unwrap();
            collect(&mut session);
        }
        assert_eq!(session.view().unwrap().stdout, b"leaf\n");
        assert_eq!(session.dispose().unwrap().live_heap_bytes, 0);
    }
}
