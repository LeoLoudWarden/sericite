use crate::Kernel;
use crate::compiler::CompiledProgram;
use crate::error::Error;
use crate::heap::Handle;
use crate::trace::Trace;
use crate::value::Value;
use crate::vm::RegisterVm;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    WorkLimitExceeded,
    InvalidGraph(Error),
}

#[derive(Debug, Default)]
pub struct EngineLedger {
    work_used: u64,
    max_work: Option<u64>,
}

impl EngineLedger {
    pub fn work_used(&self) -> u64 {
        self.work_used
    }

    pub fn max_work(&self) -> Option<u64> {
        self.max_work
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

impl Trace for RootSession<'_> {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.program.trace_handles(visitor);
        self.execution.trace_for_program(self.program, visitor);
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

    pub fn contains(&self, handle: Handle) -> bool {
        self.reachable.contains(&handle)
    }
}

struct GraphWalk<'a> {
    heap: &'a crate::heap::Heap,
    engine: &'a mut EngineLedger,
    seen: Vec<bool>,
    pending: Vec<Handle>,
    reachable: Vec<Handle>,
    edges: u64,
    failure: Option<EngineError>,
}

impl GraphWalk<'_> {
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
        if self.seen[handle.index] {
            return;
        }
        self.seen[handle.index] = true;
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

    pub fn inspect_graph(&mut self, roots: &EngineRoots<'_>) -> Result<GraphReport, EngineError> {
        let work_before = self.engine.work_used();
        let heap_objects = self.heap.live_object_count();
        let mut walk = GraphWalk {
            heap: &self.heap,
            engine: &mut self.engine,
            seen: vec![false; self.heap.slot_count()],
            pending: Vec::new(),
            reachable: Vec::new(),
            edges: 0,
            failure: None,
        };
        for value in &roots.values {
            let mut visit = |handle| walk.visit(handle);
            value.trace_handles(&mut visit);
        }
        for session in &roots.sessions {
            let mut visit = |handle| walk.visit(handle);
            session.trace_handles(&mut visit);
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
            let mut visit = |edge| walk.visit(edge);
            object.trace_handles(&mut visit);
            if let Some(error) = walk.failure.take() {
                return Err(error);
            }
        }
        Ok(GraphReport {
            reachable: walk.reachable,
            edges: walk.edges,
            work: walk.engine.work_used() - work_before,
            heap_objects,
        })
    }
}
