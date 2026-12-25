use crate::Kernel;
use crate::disposal::DisposalJob;
use crate::engine::{EngineError, EngineRoots, EngineScratchReceipt};
use crate::error::Error;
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
    scratch_bytes: u64,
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

    pub fn scratch_bytes(&self) -> u64 {
        self.scratch_bytes
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollectionStage {
    Initialize,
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
struct CollectionScratch {
    pending: Option<EngineScratchReceipt>,
    marked: Option<EngineScratchReceipt>,
    owners: Option<EngineScratchReceipt>,
    seen: Option<EngineScratchReceipt>,
}

#[derive(Debug)]
pub struct CollectionJob<'roots, 'a> {
    roots: &'roots EngineRoots<'a>,
    stage: CollectionStage,
    seen: Vec<u64>,
    slots: usize,
    init_part: u8,
    scratch: CollectionScratch,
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
    active_disposal: Option<DisposalJob>,
    marked: usize,
    reclaimed: usize,
    reclaimed_bytes: u64,
    work_before: u64,
}

fn reserve_array<T>(
    engine: &mut crate::engine::EngineLedger,
    values: &mut Vec<T>,
    capacity: usize,
) -> Result<EngineScratchReceipt, EngineError> {
    engine.work(1)?;
    let receipt = engine.reserve_scratch((capacity * size_of::<T>()) as u64)?;
    values
        .try_reserve_exact(capacity)
        .map_err(|_| EngineError::ScratchLimitExceeded)?;
    Ok(receipt)
}

impl<'roots, 'a> CollectionJob<'roots, 'a> {
    fn new(kernel: &Kernel, roots: &'roots EngineRoots<'a>) -> Self {
        Self {
            roots,
            stage: CollectionStage::Initialize,
            seen: Vec::new(),
            slots: kernel.heap.slot_count(),
            init_part: 0,
            scratch: CollectionScratch {
                pending: None,
                marked: None,
                owners: None,
                seen: None,
            },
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
            active_disposal: None,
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
            scratch_bytes: kernel.engine_scratch_used(),
        }
    }

    fn is_seen(&self, index: usize) -> bool {
        self.seen[index / 64] & (1_u64 << (index % 64)) != 0
    }

    fn set_seen(&mut self, index: usize) {
        self.seen[index / 64] |= 1_u64 << (index % 64);
    }

    fn mark_parts(&mut self, heap: &crate::heap::Heap, handle: Handle) -> Result<(), EngineError> {
        heap.object(handle).map_err(EngineError::InvalidGraph)?;
        if self.is_seen(handle.index) {
            return Ok(());
        }
        self.set_seen(handle.index);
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
        programs: &crate::program::ProgramStore,
        engine: &mut crate::engine::EngineLedger,
        execution: Option<&crate::vm::RegisterVm>,
    ) -> Result<(), EngineError> {
        struct PendingTrace<'b> {
            execution: &'b crate::vm::RegisterVm,
            programs: &'b crate::program::ProgramStore,
        }
        impl Trace for PendingTrace<'_> {
            fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
                self.execution.trace_gc_pending(self.programs, visitor);
            }
        }
        if let Some(execution) = execution {
            self.trace_pending(
                heap,
                engine,
                &PendingTrace {
                    execution,
                    programs,
                },
            )?;
        }
        Ok(())
    }

    fn current(&self) -> Result<ObjectCursor, EngineError> {
        self.current.ok_or_else(|| {
            EngineError::InvalidGraph(Error::internal("collection object cursor is missing"))
        })
    }

    fn current_mut(&mut self) -> Result<&mut ObjectCursor, EngineError> {
        self.current.as_mut().ok_or_else(|| {
            EngineError::InvalidGraph(Error::internal("collection object cursor is missing"))
        })
    }

    pub fn step(&mut self, kernel: &mut Kernel) -> Result<Progress<CollectionReport>, EngineError> {
        match self.stage {
            CollectionStage::Initialize => match self.init_part {
                0 => {
                    let receipt = reserve_array(&mut kernel.engine, &mut self.pending, self.slots)?;
                    self.scratch.pending = Some(receipt);
                    self.init_part = 1;
                }
                1 => {
                    let receipt =
                        reserve_array(&mut kernel.engine, &mut self.marked_handles, self.slots)?;
                    self.scratch.marked = Some(receipt);
                    self.init_part = 2;
                }
                2 => {
                    let accounts = kernel.ledger.account_count();
                    let receipt = reserve_array(&mut kernel.engine, &mut self.vm_owners, accounts)?;
                    self.scratch.owners = Some(receipt);
                    self.init_part = 3;
                }
                3 => {
                    let receipt =
                        reserve_array(&mut kernel.engine, &mut self.seen, self.slots.div_ceil(64))?;
                    self.scratch.seen = Some(receipt);
                    self.init_part = 4;
                }
                4 => {
                    if self.seen.len() == self.slots.div_ceil(64) {
                        self.init_part = 5;
                    } else {
                        kernel.engine.work(1)?;
                        self.seen.push(0);
                    }
                }
                _ => {
                    let accounts = kernel.ledger.account_count();
                    if self.vm_owners.len() == accounts {
                        self.stage = CollectionStage::IndexVms;
                    } else {
                        kernel.engine.work(1)?;
                        self.vm_owners.push(None);
                    }
                }
            },
            CollectionStage::IndexVms => {
                if self.managed_slot == self.slots {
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
                        let value = if kernel.programs.contains(session.program.identity()) {
                            kernel
                                .programs
                                .gc_constant(session.program.identity(), self.cursor)
                        } else {
                            session.program.gc_constant(self.cursor)
                        };
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.cursor += 1;
                            self.mark_value(kernel, value)?;
                        } else {
                            self.session_part = 1;
                            self.cursor = 0;
                        }
                    }
                    1 => {
                        if let Some(value) = session.execution.gc_variable(
                            session.program,
                            &kernel.programs,
                            self.cursor,
                        ) {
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
                        if let Some((live, value)) = session.execution.gc_live_slot(
                            session.program,
                            &kernel.programs,
                            self.cursor,
                        ) {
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
                            &kernel.programs,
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
                        Object::BigInt(_) | Object::String(_) | Object::Vfs(_) => {}
                        Object::Sequence(_)
                        | Object::Dict(_)
                        | Object::Function(_)
                        | Object::Cell(_)
                        | Object::Schema(_)
                        | Object::Record(_) => {
                            self.current = Some(ObjectCursor {
                                handle,
                                cursor: 0,
                                part: 0,
                            });
                        }
                        Object::Vm(_) | Object::Home(_) | Object::Module(_) => {
                            self.current = Some(ObjectCursor {
                                handle,
                                cursor: 0,
                                part: 0,
                            });
                        }
                    }
                    return Ok(Progress::Continue);
                }
                let current = self.current()?;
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
                        self.current_mut()?.cursor += 1;
                        self.mark_value(kernel, value)?;
                    } else {
                        self.current = None;
                    }
                    return Ok(Progress::Continue);
                }
                if matches!(kernel.heap.object(current.handle), Ok(Object::Dict(_))) {
                    let entry = kernel
                        .heap
                        .dict(current.handle)
                        .map_err(EngineError::InvalidGraph)?
                        .entries
                        .get(current.cursor)
                        .map(|entry| (entry.key, entry.value));
                    if let Some((key, value)) = entry {
                        kernel.engine.work(1)?;
                        if current.part == 0 {
                            self.current_mut()?.part = 1;
                            self.mark_value(kernel, key)?;
                        } else {
                            let current = self.current_mut()?;
                            current.part = 0;
                            current.cursor += 1;
                            self.mark_value(kernel, value)?;
                        }
                    } else {
                        self.current = None;
                    }
                    return Ok(Progress::Continue);
                }
                if matches!(kernel.heap.object(current.handle), Ok(Object::Schema(_))) {
                    let field = kernel
                        .heap
                        .schema(current.handle)
                        .map_err(EngineError::InvalidGraph)?
                        .fields
                        .get(current.cursor)
                        .copied();
                    if let Some(field) = field {
                        kernel.engine.work(1)?;
                        if current.part == 0 {
                            self.current_mut()?.part = 1;
                            self.mark(kernel, field.name)?;
                        } else {
                            self.current_mut()?.part = 0;
                            self.current_mut()?.cursor += 1;
                            if let Some(contract) = field.contract.schema_handle() {
                                self.mark(kernel, contract)?;
                            }
                        }
                    } else {
                        self.current = None;
                    }
                    return Ok(Progress::Continue);
                }
                if matches!(kernel.heap.object(current.handle), Ok(Object::Record(_))) {
                    if current.part == 0 {
                        let schema = kernel
                            .heap
                            .record(current.handle)
                            .map_err(EngineError::InvalidGraph)?
                            .schema;
                        kernel.engine.work(1)?;
                        self.current_mut()?.part = 1;
                        self.mark(kernel, schema)?;
                    } else {
                        let value = kernel
                            .heap
                            .record(current.handle)
                            .map_err(EngineError::InvalidGraph)?
                            .fields
                            .get(current.cursor)
                            .copied();
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            self.mark_value(kernel, value)?;
                        } else {
                            self.current = None;
                        }
                    }
                    return Ok(Progress::Continue);
                }
                if matches!(kernel.heap.object(current.handle), Ok(Object::Function(_))) {
                    if current.part == 0 {
                        let value = kernel
                            .heap
                            .function(current.handle)
                            .map_err(EngineError::InvalidGraph)?
                            .defaults
                            .get(current.cursor)
                            .copied();
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            self.mark_value(kernel, value)?;
                        } else {
                            self.current_mut()?.part = 1;
                            self.current_mut()?.cursor = 0;
                        }
                    } else {
                        match current.part {
                            1 => {
                                let capture = kernel
                                    .heap
                                    .function(current.handle)
                                    .map_err(EngineError::InvalidGraph)?
                                    .captures
                                    .get(current.cursor)
                                    .copied();
                                if let Some(capture) = capture {
                                    kernel.engine.work(1)?;
                                    self.current_mut()?.cursor += 1;
                                    self.mark(kernel, capture)?;
                                } else {
                                    self.current_mut()?.part = 2;
                                    self.current_mut()?.cursor = 0;
                                }
                            }
                            2 => {
                                let contract = kernel
                                    .heap
                                    .function(current.handle)
                                    .map_err(EngineError::InvalidGraph)?
                                    .parameter_contracts
                                    .get(current.cursor)
                                    .copied()
                                    .flatten();
                                if let Some(contract) = contract {
                                    kernel.engine.work(1)?;
                                    self.current_mut()?.cursor += 1;
                                    if let Some(handle) = contract.schema_handle() {
                                        self.mark(kernel, handle)?;
                                    }
                                } else if current.cursor
                                    < kernel
                                        .heap
                                        .function(current.handle)
                                        .map_err(EngineError::InvalidGraph)?
                                        .parameter_contracts
                                        .len()
                                {
                                    self.current_mut()?.cursor += 1;
                                } else {
                                    self.current_mut()?.part = 3;
                                }
                            }
                            3 => {
                                kernel.engine.work(1)?;
                                let function = kernel
                                    .heap
                                    .function(current.handle)
                                    .map_err(EngineError::InvalidGraph)?;
                                let home = function.home_ref.clone();
                                let granted_name = function.granted_name;
                                if home.state.borrow().alive {
                                    self.mark(kernel, home.handle)?;
                                }
                                if let Some(name) = granted_name {
                                    self.mark(kernel, name)?;
                                }
                                self.current_mut()?.part = 4;
                            }
                            _ => {
                                kernel.engine.work(1)?;
                                if let Some(handle) = kernel
                                    .heap
                                    .function(current.handle)
                                    .map_err(EngineError::InvalidGraph)?
                                    .return_contract
                                    .and_then(crate::value::Contract::schema_handle)
                                {
                                    self.mark(kernel, handle)?;
                                }
                                self.current = None;
                            }
                        }
                    }
                    return Ok(Progress::Continue);
                }
                if matches!(kernel.heap.object(current.handle), Ok(Object::Cell(_))) {
                    let value = kernel
                        .heap
                        .cell(current.handle)
                        .map_err(EngineError::InvalidGraph)?
                        .value;
                    kernel.engine.work(1)?;
                    if let Some(value) = value {
                        self.mark_value(kernel, value)?;
                    }
                    self.current = None;
                    return Ok(Progress::Continue);
                }
                if matches!(kernel.heap.object(current.handle), Ok(Object::Home(_))) {
                    let home = kernel
                        .heap
                        .home(current.handle)
                        .map_err(EngineError::InvalidGraph)?
                        .state();
                    let home = home.borrow();
                    match current.part {
                        0 => {
                            let value = home.module.gc_binding(current.cursor);
                            if let Some(value) = value {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                if let Some(value) = value {
                                    self.mark_value(kernel, value)?;
                                }
                            } else {
                                self.current_mut()?.part = 1;
                                self.current_mut()?.cursor = 0;
                            }
                        }
                        1 => {
                            let value = home.program.and_then(|id| {
                                if kernel.programs.contains(id) {
                                    kernel.programs.gc_constant(id, current.cursor)
                                } else {
                                    kernel
                                        .programs
                                        .get(id)
                                        .ok()
                                        .and_then(|program| program.gc_constant(current.cursor))
                                }
                            });
                            if let Some(value) = value {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                self.mark_value(kernel, value)?;
                            } else {
                                self.current_mut()?.part = 2;
                                self.current_mut()?.cursor = 0;
                            }
                        }
                        2 => {
                            let entry = home.addons.get(current.cursor / 2).map(|(name, value)| {
                                if current.cursor.is_multiple_of(2) {
                                    Value::String(*name)
                                } else {
                                    *value
                                }
                            });
                            if let Some(value) = entry {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                self.mark_value(kernel, value)?;
                            } else {
                                self.current_mut()?.part = 3;
                                self.current_mut()?.cursor = 0;
                            }
                        }
                        3 => {
                            let value = home.output_writer.map(|writer| {
                                if current.cursor == 0 {
                                    writer.function
                                } else {
                                    writer.name
                                }
                            });
                            if current.cursor < 2
                                && let Some(value) = value
                            {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                self.mark(kernel, value)?;
                            } else {
                                self.current_mut()?.part = 4;
                                self.current_mut()?.cursor = 0;
                            }
                        }
                        4 => {
                            if let Some(function) =
                                home.owned_functions.get(current.cursor).copied()
                            {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                self.mark(kernel, function)?;
                            } else {
                                self.current_mut()?.part = 5;
                                self.current_mut()?.cursor = 0;
                            }
                        }
                        5 => {
                            if let Some(module) = home.modules.get(current.cursor) {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                self.mark(kernel, module.handle)?;
                            } else {
                                self.current_mut()?.part = 6;
                            }
                        }
                        _ => {
                            if let Some(workspace) = home.workspace {
                                kernel.engine.work(1)?;
                                self.mark(kernel, workspace)?;
                            }
                            self.current = None;
                        }
                    }
                    return Ok(Progress::Continue);
                }
                if matches!(kernel.heap.object(current.handle), Ok(Object::Module(_))) {
                    let module = kernel
                        .heap
                        .module(current.handle)
                        .map_err(EngineError::InvalidGraph)?
                        .state();
                    let module = module.borrow();
                    match current.part {
                        0 => {
                            let value = module.environment.gc_binding(current.cursor);
                            if let Some(value) = value {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                if let Some(value) = value {
                                    self.mark_value(kernel, value)?;
                                }
                            } else {
                                self.current_mut()?.part = 1;
                                self.current_mut()?.cursor = 0;
                            }
                        }
                        1 => {
                            let value = module.program.and_then(|id| {
                                if kernel.programs.contains(id) {
                                    kernel.programs.gc_constant(id, current.cursor)
                                } else {
                                    kernel
                                        .programs
                                        .get(id)
                                        .ok()
                                        .and_then(|program| program.gc_constant(current.cursor))
                                }
                            });
                            if let Some(value) = value {
                                kernel.engine.work(1)?;
                                self.current_mut()?.cursor += 1;
                                self.mark_value(kernel, value)?;
                            } else {
                                self.current_mut()?.part = 2;
                            }
                        }
                        _ => {
                            if let Some(parent) = module.parent {
                                kernel.engine.work(1)?;
                                self.mark(kernel, parent)?;
                            }
                            self.current = None;
                        }
                    }
                    return Ok(Progress::Continue);
                }
                let vm = kernel
                    .heap
                    .vm(current.handle)
                    .map_err(EngineError::InvalidGraph)?;
                match current.part {
                    0 => {
                        let value = vm.program.and_then(|id| {
                            if kernel.programs.contains(id) {
                                kernel.programs.gc_constant(id, current.cursor)
                            } else {
                                kernel
                                    .programs
                                    .get(id)
                                    .ok()
                                    .and_then(|program| program.gc_constant(current.cursor))
                            }
                        });
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            self.mark_value(kernel, value)?;
                        } else {
                            self.current_mut()?.part = 1;
                            self.current_mut()?.cursor = 0;
                        }
                    }
                    1 => {
                        let value = vm
                            .program
                            .and_then(|id| kernel.programs.get(id).ok())
                            .and_then(|program| {
                                vm.execution.as_ref().and_then(|execution| {
                                    execution.gc_variable(program, &kernel.programs, current.cursor)
                                })
                            });
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            if let Some(value) = value {
                                self.mark_value(kernel, value)?;
                            }
                        } else {
                            self.current_mut()?.part = 2;
                            self.current_mut()?.cursor = 0;
                        }
                    }
                    2 => {
                        let slot = vm
                            .program
                            .and_then(|id| kernel.programs.get(id).ok())
                            .and_then(|program| {
                                vm.execution.as_ref().and_then(|execution| {
                                    execution.gc_live_slot(
                                        program,
                                        &kernel.programs,
                                        current.cursor,
                                    )
                                })
                            });
                        if let Some((live, value)) = slot {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            if live && let Some(value) = value {
                                self.mark_value(kernel, value)?;
                            }
                        } else {
                            self.current_mut()?.part = 3;
                            self.current_mut()?.cursor = 0;
                        }
                    }
                    3 => {
                        let heap = &kernel.heap;
                        let execution = heap
                            .vm(current.handle)
                            .map_err(EngineError::InvalidGraph)?
                            .execution
                            .as_deref();
                        self.step_pending(heap, &kernel.programs, &mut kernel.engine, execution)?;
                        self.current_mut()?.part = 4;
                    }
                    4 => {
                        let value = vm.execution.as_deref().and_then(|execution| {
                            execution.gc_module_binding(&kernel.programs, current.cursor)
                        });
                        if let Some(value) = value {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            if let Some(value) = value {
                                self.mark_value(kernel, value)?;
                            }
                        } else {
                            self.current_mut()?.part = 5;
                            self.current_mut()?.cursor = 0;
                        }
                    }
                    5 => {
                        let entry = vm.addons.get(current.cursor / 2).map(|(name, value)| {
                            if current.cursor.is_multiple_of(2) {
                                Value::String(*name)
                            } else {
                                *value
                            }
                        });
                        if let Some(value) = entry {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            self.mark_value(kernel, value)?;
                        } else {
                            self.current_mut()?.part = 6;
                            self.current_mut()?.cursor = 0;
                        }
                    }
                    6 => {
                        let value = vm.output_writer.map(|writer| {
                            if current.cursor == 0 {
                                writer.function
                            } else {
                                writer.name
                            }
                        });
                        if current.cursor < 2
                            && let Some(value) = value
                        {
                            kernel.engine.work(1)?;
                            self.current_mut()?.cursor += 1;
                            self.mark(kernel, value)?;
                        } else {
                            self.current_mut()?.part = 7;
                        }
                    }
                    7 => {
                        kernel.engine.work(1)?;
                        if let Some(workspace) = vm.workspace {
                            self.mark(kernel, workspace)?;
                        }
                        self.current = None;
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
                if let Some(disposal) = &mut self.active_disposal {
                    kernel.engine.work(1)?;
                    if let Progress::Done(report) = disposal.step_engine(kernel)? {
                        self.reclaimed += report.objects;
                        self.reclaimed_bytes += report.bytes;
                        self.active_disposal = None;
                    }
                    return Ok(Progress::Continue);
                }
                if self.sweep_slot == self.slots {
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
                    && !self.is_seen(slot)
                {
                    self.active_disposal = Some(DisposalJob::new(handle, false));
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
        if self.heap.collection_requested() {
            return true;
        }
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
                Progress::Done(report) => {
                    self.heap.finish_collection_request();
                    self.ledger.process_pending_retirements();
                    return Ok(report);
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_object_cursor_is_an_invalid_graph_error() {
        let mut kernel = Kernel::default();
        let roots = EngineRoots::default();
        let job = kernel.begin_collection(&roots);
        let error = job.current().unwrap_err();
        assert_eq!(
            error,
            EngineError::InvalidGraph(Error::internal("collection object cursor is missing"))
        );
    }
}
