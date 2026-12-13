use crate::Kernel;
use crate::accounting::{AccountId, Meter, ResourceLimits};
use crate::compiler::CompileLimits;
use crate::error::{Error, ErrorKind};
use crate::heap::Handle;
use crate::job::Progress;
use crate::module::ModuleMetadata;
use crate::program::ProgramId;
use crate::value::Value;
use crate::vfs::mutation::{WorkspaceMutationJob, WorkspaceMutationKind};
use crate::vfs::{PathNormalizeJob, WorkspaceQueryJob, WorkspaceQueryKind};
use crate::vm::RegisterVm;

#[derive(Debug)]
pub struct HostSession {
    kernel: Kernel,
    account: AccountId,
    program: Option<ProgramId>,
    execution: Option<RegisterVm>,
    compile_work: u64,
    debug_result: bool,
    opening_error: Option<Error>,
    failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionView {
    pub stdout: Vec<u8>,
    pub work: u64,
    pub compile_work: u64,
    pub output_octets: u64,
    pub live_heap_bytes: u64,
    pub retired: u64,
    pub frame_depth: u32,
    pub done: bool,
    pub waiting_input: bool,
    pub failed: bool,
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
            Ok(Progress::Done(normalized)) => break normalized.into_string(meter),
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
    pub fn new(
        source: &str,
        limits: ResourceLimits,
        compile_limits: CompileLimits,
        debug_result: bool,
    ) -> Result<Self, Error> {
        let mut kernel = Kernel::new(limits);
        let account = kernel.root();
        let program = kernel.compile_root(account, source, compile_limits)?;
        let compile_work = program.compile_work();
        let route = kernel.route(&[account])?;
        let mut meter = kernel.meter(route);
        let (execution, opening_error) = match RegisterVm::new(&program, &mut meter) {
            Ok(execution) => (Some(execution), None),
            Err(error) => (None, Some(error)),
        };
        let program = meter.insert_program(program);
        Ok(Self {
            kernel,
            account,
            program: Some(program),
            execution,
            compile_work,
            debug_result,
            opening_error,
            failed: false,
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
        let account = kernel.root();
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
                        source.expect("source presence was checked").to_owned(),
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
        Ok(Self {
            kernel,
            account,
            program: Some(program),
            execution,
            compile_work,
            debug_result,
            opening_error,
            failed: false,
        })
    }

    pub fn set_buffer_output(&mut self, value: bool) {
        if let Some(execution) = self.execution.as_mut() {
            execution.set_buffer_output(value);
        }
    }

    pub fn view(&self) -> Result<SessionView, Error> {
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
            work,
            compile_work: self.compile_work,
            output_octets,
            live_heap_bytes,
            retired: execution.map_or(0, RegisterVm::instructions_retired),
            frame_depth: execution.map_or(0, RegisterVm::frame_depth),
            done: execution.is_some_and(RegisterVm::is_done),
            waiting_input: execution.is_some_and(RegisterVm::waiting_input),
            failed: self.failed || self.opening_error.is_some(),
        })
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

    pub fn step(&mut self) -> Result<Progress<()>, Error> {
        self.take_opening_error()?;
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
            result
        };
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub fn resume(&mut self) -> Result<(), Error> {
        self.take_opening_error()?;
        while self
            .execution
            .as_ref()
            .is_some_and(|execution| !execution.is_done() && !execution.waiting_input())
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
        Ok(())
    }

    pub fn dispose(mut self) -> Result<SessionView, Error> {
        let route = self.kernel.route(&[self.account])?;
        let mut meter = self.kernel.meter(route);
        if let Some(execution) = self.execution.take() {
            execution.dispose(&mut meter)?;
        }
        if let Some(program) = self.program.take() {
            meter.dispose_program(program)?;
        }
        drop(meter);
        self.view()
    }
}
