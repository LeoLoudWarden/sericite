use std::collections::HashMap;

use crate::compiler::CompiledProgram;
use crate::error::Error;
use crate::heap::Handle;
use crate::module::CodeIdentity;
use crate::trace::Trace;
use crate::value::Value;

pub type ProgramId = CodeIdentity;

#[derive(Debug, Clone, Copy)]
pub struct ProgramContext<'a> {
    program: &'a CompiledProgram,
    parent: Option<&'a ProgramContext<'a>>,
}

impl<'a> ProgramContext<'a> {
    pub fn new(program: &'a CompiledProgram, parent: Option<&'a ProgramContext<'a>>) -> Self {
        Self { program, parent }
    }

    pub fn program(&self) -> &'a CompiledProgram {
        self.program
    }

    pub fn get(&self, id: ProgramId) -> Option<&'a CompiledProgram> {
        let mut context = self;
        loop {
            if context.program.identity() == id {
                return Some(context.program);
            }
            context = context.parent?;
        }
    }
}

pub(crate) fn resolve_program<'a>(
    id: ProgramId,
    fallback: &'a CompiledProgram,
    context: Option<&ProgramContext<'a>>,
    programs: &'a ProgramStore,
) -> Result<&'a CompiledProgram, Error> {
    if id == fallback.identity() {
        return Ok(fallback);
    }
    if let Some(program) = context.and_then(|context| context.get(id)) {
        return Ok(program);
    }
    programs.get(id)
}

#[derive(Debug, Default)]
pub struct ProgramStore {
    programs: HashMap<ProgramId, Box<CompiledProgram>>,
}

impl ProgramStore {
    pub(crate) fn insert(&mut self, program: CompiledProgram) -> ProgramId {
        let id = program.identity();
        let previous = self.programs.insert(id, Box::new(program));
        debug_assert!(previous.is_none(), "program identity must be unique");
        id
    }

    pub(crate) fn contains(&self, id: ProgramId) -> bool {
        self.programs.contains_key(&id)
    }

    pub(crate) fn get(&self, id: ProgramId) -> Result<&CompiledProgram, Error> {
        self.programs
            .get(&id)
            .map(Box::as_ref)
            .ok_or_else(|| Error::internal("program is not available in the program store"))
    }

    pub(crate) fn trace(
        &self,
        mut id: ProgramId,
        visitor: &mut dyn FnMut(Handle),
    ) -> Result<(), Error> {
        loop {
            let program = self.get(id)?;
            program.trace_handles(visitor);
            let Some(history) = program.history_id() else {
                return Ok(());
            };
            id = history;
        }
    }

    pub(crate) fn gc_constant(&self, mut id: ProgramId, mut remaining: usize) -> Option<Value> {
        loop {
            let program = self.get(id).ok()?;
            if let Some(value) = program.gc_constant(remaining) {
                return Some(value);
            }
            remaining = remaining.checked_sub(program.constant_count())?;
            id = program.history_id()?;
        }
    }

    pub(crate) fn take(&mut self, id: ProgramId) -> Result<Box<CompiledProgram>, Error> {
        self.programs
            .remove(&id)
            .ok_or_else(|| Error::internal("program is not available in the program store"))
    }

    pub(crate) fn restore(&mut self, program: Box<CompiledProgram>) -> ProgramId {
        let id = program.identity();
        let previous = self.programs.insert(id, program);
        debug_assert!(
            previous.is_none(),
            "checked-out program must not be replaced"
        );
        id
    }
}
