use std::cell::Cell;
use std::rc::Rc;

use crate::Kernel;
use crate::compiler::CompiledProgram;
use crate::error::{CoreError, Error, FaultCode, InternalFault};
use crate::heap::{Handle, Object};
use crate::trace::Trace;
use crate::value::Value;
use crate::vm::RegisterVm;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    WorkLimitExceeded,
    ScratchLimitExceeded,
    InvalidGraph(Error),
}

impl From<Error> for EngineError {
    fn from(error: Error) -> Self {
        Self::InvalidGraph(error)
    }
}

impl From<EngineError> for CoreError {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::WorkLimitExceeded => CoreError::internal(InternalFault::new(
                FaultCode::InternalBudget,
                "engine",
                "engine work limit exceeded",
            )),
            EngineError::ScratchLimitExceeded => CoreError::internal(InternalFault::new(
                FaultCode::InternalBudget,
                "engine",
                "engine scratch limit exceeded",
            )),
            EngineError::InvalidGraph(error) => error.into(),
        }
    }
}

impl From<EngineError> for Error {
    fn from(error: EngineError) -> Self {
        CoreError::from(error).into()
    }
}

#[derive(Debug)]
pub(crate) struct EngineScratch {
    used: Cell<u64>,
    limit: Cell<Option<u64>>,
}

impl Default for EngineScratch {
    fn default() -> Self {
        Self {
            used: Cell::new(0),
            limit: Cell::new(Some(64 * 1024 * 1024)),
        }
    }
}

impl EngineScratch {
    pub(crate) fn reserve(
        self: &Rc<Self>,
        bytes: u64,
    ) -> Result<EngineScratchReceipt, EngineError> {
        let used = self
            .used
            .get()
            .checked_add(bytes)
            .ok_or(EngineError::ScratchLimitExceeded)?;
        if self.limit.get().is_some_and(|limit| used > limit) {
            return Err(EngineError::ScratchLimitExceeded);
        }
        self.used.set(used);
        Ok(EngineScratchReceipt {
            scratch: Rc::clone(self),
            bytes,
        })
    }
}

#[derive(Debug)]
pub struct EngineScratchReceipt {
    scratch: Rc<EngineScratch>,
    bytes: u64,
}

impl EngineScratchReceipt {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for EngineScratchReceipt {
    fn drop(&mut self) {
        self.scratch.used.set(self.scratch.used.get() - self.bytes);
    }
}

#[derive(Debug, Default)]
pub struct EngineLedger {
    work_used: u64,
    max_work: Option<u64>,
    pub(crate) scratch: Rc<EngineScratch>,
}

impl EngineLedger {
    pub fn work_used(&self) -> u64 {
        self.work_used
    }

    pub fn max_work(&self) -> Option<u64> {
        self.max_work
    }

    pub fn scratch_used(&self) -> u64 {
        self.scratch.used.get()
    }

    pub fn scratch_limit(&self) -> Option<u64> {
        self.scratch.limit.get()
    }

    pub(crate) fn reserve_scratch(
        &mut self,
        bytes: u64,
    ) -> Result<EngineScratchReceipt, EngineError> {
        self.scratch.reserve(bytes)
    }

    pub(crate) fn work(&mut self, amount: u64) -> Result<(), EngineError> {
        let used = self
            .work_used
            .checked_add(amount)
            .ok_or(EngineError::WorkLimitExceeded)?;
        if self.max_work.is_some_and(|limit| used > limit) {
            return Err(EngineError::WorkLimitExceeded);
        }
        self.work_used = used;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RootSession<'a> {
    pub(crate) program: &'a CompiledProgram,
    pub(crate) execution: &'a RegisterVm,
}

impl RootSession<'_> {
    fn trace_with_programs(
        &self,
        programs: &crate::program::ProgramStore,
        visitor: &mut dyn FnMut(Handle),
    ) {
        if programs.contains(self.program.identity()) {
            let _ = programs.trace(self.program.identity(), visitor);
        } else {
            self.program.trace_handles(visitor);
        }
        self.execution
            .trace_for_program(self.program, programs, visitor);
    }
}

#[derive(Debug, Default)]
pub struct EngineRoots<'a> {
    pub(crate) values: Vec<Value>,
    pub(crate) sessions: Vec<RootSession<'a>>,
}

impl<'a> EngineRoots<'a> {
    pub fn add_value(&mut self, value: Value) {
        self.values.push(value);
    }

    pub fn add_session(&mut self, program: &'a CompiledProgram, execution: &'a RegisterVm) {
        self.sessions.push(RootSession { program, execution });
    }
}

#[derive(Debug)]
pub struct GraphReport {
    reachable: Vec<Handle>,
    edges: u64,
    work: u64,
    heap_objects: usize,
    scratch_bytes: u64,
}

impl GraphReport {
    pub fn reachable_objects(&self) -> usize {
        self.reachable.len()
    }

    pub fn edges(&self) -> u64 {
        self.edges
    }

    pub fn work(&self) -> u64 {
        self.work
    }

    pub fn heap_objects(&self) -> usize {
        self.heap_objects
    }

    pub fn scratch_bytes(&self) -> u64 {
        self.scratch_bytes
    }

    pub fn contains(&self, handle: Handle) -> bool {
        self.reachable.contains(&handle)
    }
}

struct GraphScratch {
    seen: Option<EngineScratchReceipt>,
    pending: Option<EngineScratchReceipt>,
    reachable: Option<EngineScratchReceipt>,
}

struct GraphWalk<'a> {
    heap: &'a crate::heap::Heap,
    programs: &'a crate::program::ProgramStore,
    engine: &'a mut EngineLedger,
    seen: Vec<u64>,
    pending: Vec<Handle>,
    reachable: Vec<Handle>,
    edges: u64,
    failure: Option<EngineError>,
    _scratch: GraphScratch,
}

impl<'a> GraphWalk<'a> {
    fn new(
        heap: &'a crate::heap::Heap,
        programs: &'a crate::program::ProgramStore,
        engine: &'a mut EngineLedger,
    ) -> Result<Self, EngineError> {
        let objects = heap.slot_count();
        let mut seen = Vec::new();
        let mut pending = Vec::new();
        let mut reachable = Vec::new();
        let mut scratch = GraphScratch {
            seen: None,
            pending: None,
            reachable: None,
        };
        engine.work(1)?;
        scratch.pending = Some(engine.reserve_scratch((objects * size_of::<Handle>()) as u64)?);
        pending
            .try_reserve_exact(objects)
            .map_err(|_| EngineError::ScratchLimitExceeded)?;
        engine.work(1)?;
        scratch.reachable = Some(engine.reserve_scratch((objects * size_of::<Handle>()) as u64)?);
        reachable
            .try_reserve_exact(objects)
            .map_err(|_| EngineError::ScratchLimitExceeded)?;
        let words = objects.div_ceil(64);
        engine.work(1)?;
        scratch.seen = Some(engine.reserve_scratch((words * 8) as u64)?);
        seen.try_reserve_exact(words)
            .map_err(|_| EngineError::ScratchLimitExceeded)?;
        for _ in 0..words {
            engine.work(1)?;
            seen.push(0);
        }
        Ok(Self {
            heap,
            programs,
            engine,
            seen,
            pending,
            reachable,
            edges: 0,
            failure: None,
            _scratch: scratch,
        })
    }

    fn visit(&mut self, handle: Handle) {
        if self.failure.is_some() {
            return;
        }
        if self.engine.work(1).is_err() {
            self.failure = Some(EngineError::WorkLimitExceeded);
            return;
        }
        self.edges += 1;
        if let Err(error) = self.heap.object(handle) {
            self.failure = Some(EngineError::InvalidGraph(error));
            return;
        }
        let word = handle.index / 64;
        let bit = 1_u64 << (handle.index % 64);
        if self.seen[word] & bit != 0 {
            return;
        }
        self.seen[word] |= bit;
        self.reachable.push(handle);
        self.pending.push(handle);
    }
}

impl Kernel {
    pub fn engine_work_used(&self) -> u64 {
        self.engine.work_used()
    }

    pub fn engine_work_limit(&self) -> Option<u64> {
        self.engine.max_work()
    }

    pub fn set_engine_work_limit(&mut self, limit: Option<u64>) {
        self.engine.max_work = limit;
    }

    pub fn engine_scratch_used(&self) -> u64 {
        self.engine.scratch_used()
    }

    pub fn engine_scratch_limit(&self) -> Option<u64> {
        self.engine.scratch_limit()
    }

    pub fn set_engine_scratch_limit(&mut self, limit: Option<u64>) {
        self.engine.scratch.limit.set(limit);
    }

    pub fn inspect_graph(&mut self, roots: &EngineRoots<'_>) -> Result<GraphReport, EngineError> {
        let work_before = self.engine.work_used();
        let mut heap_objects = 0;
        let mut walk = GraphWalk::new(&self.heap, &self.programs, &mut self.engine)?;
        for slot in 0..self.heap.slot_count() {
            walk.engine.work(1)?;
            if self.heap.slot_handle(slot).is_some() {
                heap_objects += 1;
            }
        }
        for value in &roots.values {
            let mut visit = |handle| walk.visit(handle);
            value.trace_handles(&mut visit);
        }
        for session in &roots.sessions {
            let programs = walk.programs;
            let mut visit = |handle| walk.visit(handle);
            session.trace_with_programs(programs, &mut visit);
        }
        if let Some(error) = walk.failure.take() {
            return Err(error);
        }
        while let Some(handle) = walk.pending.pop() {
            if walk.engine.work(1).is_err() {
                return Err(EngineError::WorkLimitExceeded);
            }
            let object = walk
                .heap
                .object(handle)
                .map_err(EngineError::InvalidGraph)?;
            let programs = walk.programs;
            let mut visit = |edge| walk.visit(edge);
            match object {
                Object::Vm(vm) => vm.trace_handles_with(programs, &mut visit),
                Object::Home(home) => home.trace_handles_with(programs, &mut visit),
                Object::Module(module) => module.trace_handles_with(programs, &mut visit),
                _ => object.trace_handles(&mut visit),
            }
            if let Some(error) = walk.failure.take() {
                return Err(error);
            }
        }
        Ok(GraphReport {
            reachable: walk.reachable,
            edges: walk.edges,
            work: walk.engine.work_used() - work_before,
            heap_objects,
            scratch_bytes: walk.engine.scratch_used(),
        })
    }
}
