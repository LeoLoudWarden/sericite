use crate::Kernel;
use crate::accounting::Meter;
use crate::engine::{EngineError, EngineRoots};
use crate::heap::{Handle, Object};
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CollectionPolicy {
    pub min_allocation_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionReport {
    marked: usize,
    reclaimed: usize,
    reclaimed_bytes: u64,
    work: u64,
}

impl CollectionReport {
    pub fn marked(&self) -> usize {
        self.marked
    }

    pub fn reclaimed(&self) -> usize {
        self.reclaimed
    }

    pub fn reclaimed_bytes(&self) -> u64 {
        self.reclaimed_bytes
    }

    pub fn work(&self) -> u64 {
        self.work
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollectionStage {
    IndexVms,
    RootValues,
    RootSessions,
    Mark,
    RetainAncestors,
    Sweep,
    Done,
}

#[derive(Debug, Clone, Copy)]
struct ObjectCursor {
    handle: Handle,
    cursor: usize,
    part: u8,
}

#[derive(Debug)]
pub struct CollectionJob<'roots, 'a> {
    roots: &'roots EngineRoots<'a>,
    stage: CollectionStage,
    seen: Vec<bool>,
    pending: Vec<Handle>,
    current: Option<ObjectCursor>,
    root_value: usize,
    session: usize,
    session_part: u8,
    cursor: usize,
    managed_slot: usize,
    vm_owners: Vec<Option<Handle>>,
    marked_handles: Vec<Handle>,
    retain_cursor: usize,
    sweep_slot: usize,
    marked: usize,
    reclaimed: usize,
    reclaimed_bytes: u64,
    work_before: u64,
}

impl<'roots, 'a> CollectionJob<'roots, 'a> {
    fn new(kernel: &Kernel, roots: &'roots EngineRoots<'a>) -> Self {
        Self {
            roots,
            stage: CollectionStage::IndexVms,
            seen: vec![false; kernel.heap.slot_count()],
            pending: Vec::new(),
            current: None,
            root_value: 0,
            session: 0,
            session_part: 0,
            cursor: 0,
            managed_slot: 0,
            vm_owners: Vec::new(),
            marked_handles: Vec::new(),
            retain_cursor: 0,
            sweep_slot: 0,
            marked: 0,
            reclaimed: 0,
            reclaimed_bytes: 0,
            work_before: kernel.engine_work_used(),
        }
    }

    fn report(&self, kernel: &Kernel) -> CollectionReport {
        CollectionReport {
            marked: self.marked,
            reclaimed: self.reclaimed,
            reclaimed_bytes: self.reclaimed_bytes,
            work: kernel.engine_work_used() - self.work_before,
        }
    }

    fn mark_parts(&mut self, heap: &crate::heap::Heap, handle: Handle) -> Result<(), EngineError> {
        heap.object(handle).map_err(EngineError::InvalidGraph)?;
        if self.seen[handle.index] {
            return Ok(());
        }
        self.seen[handle.index] = true;
        self.marked += 1;
        self.marked_handles.push(handle);
        self.pending.push(handle);
        Ok(())
    }

    fn mark(&mut self, kernel: &Kernel, handle: Handle) -> Result<(), EngineError> {
        self.mark_parts(&kernel.heap, handle)
    }

    fn mark_value(&mut self, kernel: &Kernel, value: Value) -> Result<(), EngineError> {
        if let Some(handle) = value.as_handle() {
            self.mark(kernel, handle)?;
        }
        Ok(())
    }

    fn trace_pending(
        &mut self,
        heap: &crate::heap::Heap,
        engine: &mut crate::engine::EngineLedger,
        trace: &dyn Trace,
    ) -> Result<(), EngineError> {
        let mut failure = None;
        let mut visitor = |handle| {
            if failure.is_some() {
                return;
            }
            if engine.work(1).is_err() {
                failure = Some(EngineError::WorkLimitExceeded);
            } else if let Err(error) = self.mark_parts(heap, handle) {
                failure = Some(error);
            }
        };
        trace.trace_handles(&mut visitor);
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(())
    }

    fn step_pending(
        &mut self,
        heap: &crate::heap::Heap,
        engine: &mut crate::engine::EngineLedger,
        execution: Option<&crate::vm::RegisterVm>,
    ) -> Result<(), EngineError> {
        struct PendingTrace<'b>(&'b crate::vm::RegisterVm);
        impl Trace for PendingTrace<'_> {
            fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
                self.0.trace_gc_pending(visitor);
            }
        }
        if let Some(execution) = execution {
            self.trace_pending(heap, engine, &PendingTrace(execution))?;
        }
        Ok(())
    }

    pub fn step(&mut self, kernel: &mut Kernel) -> Result<Progress<CollectionReport>, EngineError> {
        match self.stage {
            CollectionStage::IndexVms => {
                if self.managed_slot == self.seen.len() {
                    self.stage = CollectionStage::RootValues;
                    return Ok(Progress::Continue);
                }
                kernel.engine.work(1)?;
                let handle = kernel.heap.slot_handle(self.managed_slot);
                self.managed_slot += 1;
                if let Some(handle) = handle
                    && let Ok(Object::Vm(vm)) = kernel.heap.object(handle)
                    && let Some(account) = vm.child_account
                {
                    if self.vm_owners.len() <= account {
                        self.vm_owners.resize(account + 1, None);
                    }
                    self.vm_owners[account] = Some(handle);
                }
            }
            CollectionStage::RootValues => {
                if let Some(value) = self.roots.values.get(self.root_value).copied() {
                    kernel.engine.work(1)?;
                    self.root_value += 1;
                    self.mark_value(kernel, value)?;
                } else {
                    self.stage = CollectionStage::RootSessions;
                }
            }
            CollectionStage::RootSessions => {
                let Some(session) = self.roots.sessions.get(self.session).copied() else {
                    self.stage = CollectionStage::Mark;
                    return Ok(Progress::Continue);
                };
                match self.session_part {
                    0 => {
                        if let Some(value) = session.program.gc_constant(self.cursor) {
                            kernel.engine.work(1)?;
                            self.cursor += 1;
                            self.mark_value(kernel, value)?;
                        } else {
                            self.session_part = 1;
                            self.cursor = 0;
                        }
                    }
                    1 => {
                        if let Some(value) =
                            session.execution.gc_variable(session.program, self.cursor)
                        {
                            kernel.engine.work(1)?;
                            self.cursor += 1;
                            if let Some(value) = value {
                                self.mark_value(kernel, value)?;
                            }
                        } else {
                            self.session_part = 2;
                            self.cursor = 0;
                        }
                    }
                    2 => {
                        if let Some((live, value)) =
                            session.execution.gc_live_slot(session.program, self.cursor)
                        {
                            kernel.engine.work(1)?;
                            self.cursor += 1;
                            if live && let Some(value) = value {
                                self.mark_value(kernel, value)?;
                            }
                        } else {
                            self.session_part = 3;
                            self.cursor = 0;
                        }
                    }
                    3 => {
                        self.step_pending(
                            &kernel.heap,
                            &mut kernel.engine,
                            Some(session.execution),
                        )?;
                        self.session_part = 4;
                    }
                    _ => {
                        self.session += 1;
                        self.session_part = 0;
                        self.cursor = 0;
                    }
                }
            }
            CollectionStage::Mark => {
                if self.current.is_none() {
                    let Some(handle) = self.pending.pop() else {
                        self.stage = CollectionStage::RetainAncestors;
                        return Ok(Progress::Continue);
                    };
                    kernel.engine.work(1)?;
                    match kernel
                        .heap
                        .object(handle)
                        .map_err(EngineError::InvalidGraph)?
                    {
                        Object::BigInt(_) | Object::String(_) => {}
                        Object::Sequence(_) => {
                            self.current = Some(ObjectCursor {
                                handle,
                                cursor: 0,
                                part: 0,
                            });
                        }
                        Object::Vm(_) => {
                            self.current = Some(ObjectCursor {
                                handle,
                                cursor: 0,
                                part: 0,
                            });
                        }
                    }
                    return Ok(Progress::Continue);
                }
                let current = self.current.unwrap();
                if matches!(kernel.heap.object(current.handle), Ok(Object::Sequence(_))) {
                    let value = kernel
                        .heap
                        .sequence(current.handle)
                        .map_err(EngineError::InvalidGraph)?
                        .elements
                        .get(current.cursor)
                        .copied();
                    if let Some(value) = value {
                        kernel.engine.work(1)?;
                        self.current.as_mut().unwrap().cursor += 1;
                        self.mark_value(kernel, value)?;
                    } else {
                        self.current = None;
                    }
                    return Ok(Progress::Continue);
                }
                let vm = kernel
                    .heap
                    .vm(current.handle)
                    .map_err(EngineError::InvalidGraph)?;
                match current.part {
                    0 => {
                        let value = vm
                            .program
                            .as_ref()
                            .and_then(|program| program.gc_constant(current.cursor));
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.current.as_mut().unwrap().cursor += 1;
                            self.mark_value(kernel, value)?;
                        } else {
                            self.current.as_mut().unwrap().part = 1;
                            self.current.as_mut().unwrap().cursor = 0;
                        }
                    }
                    1 => {
                        let value = vm.execution.as_ref().zip(vm.program.as_ref()).and_then(
                            |(execution, program)| execution.gc_variable(program, current.cursor),
                        );
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.current.as_mut().unwrap().cursor += 1;
                            if let Some(value) = value {
                                self.mark_value(kernel, value)?;
                            }
                        } else {
                            self.current.as_mut().unwrap().part = 2;
                            self.current.as_mut().unwrap().cursor = 0;
                        }
                    }
                    2 => {
                        let slot = vm.execution.as_ref().zip(vm.program.as_ref()).and_then(
                            |(execution, program)| execution.gc_live_slot(program, current.cursor),
                        );
                        if let Some((live, value)) = slot {
                            kernel.engine.work(1)?;
                            self.current.as_mut().unwrap().cursor += 1;
                            if live && let Some(value) = value {
                                self.mark_value(kernel, value)?;
                            }
                        } else {
                            self.current.as_mut().unwrap().part = 3;
                            self.current.as_mut().unwrap().cursor = 0;
                        }
                    }
                    3 => {
                        let heap = &kernel.heap;
                        let execution = heap
                            .vm(current.handle)
                            .map_err(EngineError::InvalidGraph)?
                            .execution
                            .as_deref();
                        self.step_pending(heap, &mut kernel.engine, execution)?;
                        self.current.as_mut().unwrap().part = 4;
                    }
                    _ => self.current = None,
                }
            }
            CollectionStage::RetainAncestors => {
                if let Some(handle) = self.marked_handles.get(self.retain_cursor).copied() {
                    kernel.engine.work(1)?;
                    self.retain_cursor += 1;
                    if let Object::Vm(vm) = kernel
                        .heap
                        .object(handle)
                        .map_err(EngineError::InvalidGraph)?
                        && let Some(account) = vm.child_account
                        && let Some(parent) = kernel
                            .ledger
                            .account(account)
                            .map_err(EngineError::InvalidGraph)?
                            .parent()
                        && parent != kernel.root()
                        && let Some(owner) = self.vm_owners.get(parent).copied().flatten()
                    {
                        self.mark(kernel, owner)?;
                    }
                } else if self.pending.is_empty() {
                    self.stage = CollectionStage::Sweep;
                } else {
                    self.stage = CollectionStage::Mark;
                }
            }
            CollectionStage::Sweep => {
                if self.sweep_slot == self.seen.len() {
                    self.stage = CollectionStage::Done;
                    kernel.last_collection_allocation = kernel
                        .ledger
                        .account(kernel.root())
                        .map_err(EngineError::InvalidGraph)?
                        .allocation_bytes();
                    return Ok(Progress::Done(self.report(kernel)));
                }
                kernel.engine.work(1)?;
                let slot = self.sweep_slot;
                self.sweep_slot += 1;
                if let Some(handle) = kernel.heap.slot_handle(slot)
                    && !self.seen[slot]
                {
                    let is_vm = matches!(kernel.heap.object(handle), Ok(Object::Vm(_)));
                    let bytes = kernel
                        .heap
                        .allocation_size(handle)
                        .map_err(EngineError::InvalidGraph)?;
                    let route = kernel
                        .heap
                        .allocation_route(handle)
                        .map_err(EngineError::InvalidGraph)?;
                    let objects_before = kernel.heap.live_object_count();
                    let root_id = kernel.root();
                    let live_before = kernel
                        .ledger
                        .account(root_id)
                        .map_err(EngineError::InvalidGraph)?
                        .live_heap_bytes();
                    let mut meter = Meter::new(&mut kernel.ledger, &mut kernel.heap, route);
                    meter.release(handle).map_err(EngineError::InvalidGraph)?;
                    let live_after = if is_vm {
                        Some(
                            meter
                                .live_heap_bytes(root_id)
                                .map_err(EngineError::InvalidGraph)?,
                        )
                    } else {
                        None
                    };
                    drop(meter);
                    if is_vm {
                        self.reclaimed += objects_before - kernel.heap.live_object_count();
                        self.reclaimed_bytes += live_before - live_after.unwrap();
                    } else {
                        self.reclaimed += 1;
                        self.reclaimed_bytes += bytes;
                    }
                }
            }
            CollectionStage::Done => return Ok(Progress::Done(self.report(kernel))),
        }
        Ok(Progress::Continue)
    }
}

impl Kernel {
    pub fn set_collection_policy(&mut self, policy: CollectionPolicy) {
        self.collection_policy = policy;
    }

    pub fn collection_policy(&self) -> CollectionPolicy {
        self.collection_policy
    }

    pub fn should_collect(&self) -> bool {
        let Some(threshold) = self.collection_policy.min_allocation_bytes else {
            return false;
        };
        self.ledger.account(self.root()).is_ok_and(|account| {
            let allocated = account
                .allocation_bytes()
                .saturating_sub(self.last_collection_allocation);
            allocated > 0 && allocated >= threshold
        })
    }

    pub fn begin_collection<'roots, 'a>(
        &mut self,
        roots: &'roots EngineRoots<'a>,
    ) -> CollectionJob<'roots, 'a> {
        CollectionJob::new(self, roots)
    }

    pub fn run_collection(
        &mut self,
        roots: &EngineRoots<'_>,
    ) -> Result<CollectionReport, EngineError> {
        let mut job = self.begin_collection(roots);
        loop {
            match job.step(self)? {
                Progress::Continue => {}
                Progress::Done(report) => return Ok(report),
            }
        }
    }

    pub fn maybe_collect(
        &mut self,
        roots: &EngineRoots<'_>,
    ) -> Result<Option<CollectionReport>, EngineError> {
        if self.should_collect() {
            self.run_collection(roots).map(Some)
        } else {
            Ok(None)
        }
    }
}
