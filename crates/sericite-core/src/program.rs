use std::collections::HashMap;

use crate::compiler::CompiledProgram;
use crate::error::Error;
use crate::module::CodeIdentity;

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
        if self.program.identity() == id {
            return Some(self.program);
        }
        self.parent?.get(id)
    }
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

    pub(crate) fn get(&self, id: ProgramId) -> Result<&CompiledProgram, Error> {
        self.programs
            .get(&id)
            .map(Box::as_ref)
            .ok_or_else(|| Error::internal("program is not available in the program store"))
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
