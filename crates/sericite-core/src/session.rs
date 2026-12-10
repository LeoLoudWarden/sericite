use crate::Kernel;
use crate::accounting::{AccountId, ResourceLimits};
use crate::compiler::{CompileLimits, CompiledProgram};
use crate::error::{Error, ErrorKind};
use crate::job::Progress;
use crate::value::Value;
use crate::vm::RegisterVm;

#[derive(Debug)]
pub struct HostSession {
    kernel: Kernel,
    account: AccountId,
    program: Option<CompiledProgram>,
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
            let program = self
                .program
                .as_ref()
                .ok_or_else(|| Error::internal("host session program is missing"))?;
            let execution = self
                .execution
                .as_mut()
                .ok_or_else(|| Error::internal("host session execution is missing"))?;
            execution.step(program, &mut meter)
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
            .as_ref()
            .ok_or_else(|| Error::internal("host session program is missing"))?;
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
            program.dispose(&mut meter)?;
        }
        drop(meter);
        self.view()
    }
}
