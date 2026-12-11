use crate::accounting::AllocationReceipt;
use crate::error::Error;
use crate::isa::CodeUnit;
use crate::trace::Trace;
use crate::value::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CodeIdentity(pub(crate) u64);

impl CodeIdentity {
    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug)]
pub struct ModuleEnvironment {
    code: CodeIdentity,
    bindings: Vec<Option<Value>>,
    receipts: Vec<AllocationReceipt>,
}

impl ModuleEnvironment {
    pub fn new(code: CodeIdentity) -> Self {
        Self {
            code,
            bindings: Vec::new(),
            receipts: Vec::new(),
        }
    }

    pub fn code(&self) -> CodeIdentity {
        self.code
    }

    pub fn binding(&self, register: u32) -> Option<Value> {
        self.bindings.get(register as usize).copied().flatten()
    }

    pub(crate) fn bindings(&self) -> &[Option<Value>] {
        &self.bindings
    }

    pub fn adopt_stopped_root(
        &mut self,
        unit: &CodeUnit,
        registers: &mut Vec<Option<Value>>,
        receipts: &mut Vec<AllocationReceipt>,
    ) -> Result<(), Error> {
        if !self.bindings.is_empty() || !self.receipts.is_empty() {
            return Err(Error::internal("module environment is already populated"));
        }
        debug_assert!(unit.variable_registers.is_sorted());
        registers.truncate(unit.variable_registers.len());
        self.bindings = std::mem::take(registers);
        self.receipts = std::mem::take(receipts);
        Ok(())
    }

    pub fn pop_receipt(&mut self) -> Option<AllocationReceipt> {
        self.receipts.pop()
    }

    pub fn has_receipts(&self) -> bool {
        !self.receipts.is_empty()
    }
}

impl Trace for ModuleEnvironment {
    fn trace_handles(&self, visitor: &mut dyn FnMut(crate::heap::Handle)) {
        for value in self.bindings.iter().flatten() {
            value.trace_handles(visitor);
        }
    }
}
