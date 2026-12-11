use crate::accounting::{AllocationReceipt, Meter, ScratchContext};
use crate::compiler::CompiledProgram;
use crate::error::{Error, ResourceKind};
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
    names: Option<Vec<String>>,
    storage: Option<AllocationReceipt>,
    receipts: Vec<AllocationReceipt>,
}

impl ModuleEnvironment {
    pub fn new(code: CodeIdentity) -> Self {
        Self {
            code,
            bindings: Vec::new(),
            names: None,
            storage: None,
            receipts: Vec::new(),
        }
    }

    pub fn code(&self) -> CodeIdentity {
        self.code
    }

    pub fn binding(&self, register: u32) -> Option<Value> {
        self.bindings.get(register as usize).copied().flatten()
    }

    pub fn named_binding(&self, name: &str) -> Option<Value> {
        let index = self
            .names
            .as_ref()?
            .iter()
            .position(|candidate| candidate == name)?;
        self.bindings.get(index).copied().flatten()
    }

    pub(crate) fn named_binding_metered(
        &self,
        name: &str,
        meter: &mut dyn ScratchContext,
    ) -> Result<Option<Value>, Error> {
        let Some(names) = &self.names else {
            return Ok(None);
        };
        for (index, candidate) in names.iter().enumerate() {
            meter.work(1)?;
            if candidate == name {
                return Ok(self.bindings.get(index).copied().flatten());
            }
        }
        Ok(None)
    }

    pub(crate) fn set_named_binding(
        &mut self,
        name: &str,
        value: Value,
        meter: &mut dyn ScratchContext,
    ) -> Result<bool, Error> {
        let Some(names) = &self.names else {
            return Ok(false);
        };
        for (index, candidate) in names.iter().enumerate() {
            meter.work(1)?;
            if candidate == name {
                self.bindings[index] = Some(value);
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn bindings(&self) -> &[Option<Value>] {
        &self.bindings
    }

    fn grow_storage(
        &mut self,
        additional: u64,
        meter: &mut dyn ScratchContext,
    ) -> Result<(), Error> {
        if self.storage.is_none() {
            self.storage = Some(meter.allocate_scratch(0)?);
        }
        meter.grow_scratch(self.storage.as_mut().unwrap(), additional)
    }

    fn reserve_named_storage(
        &mut self,
        capacity: usize,
        meter: &mut dyn ScratchContext,
    ) -> Result<(), Error> {
        let requested = (capacity as u64)
            .checked_mul(size_of::<String>() as u64 + size_of::<Option<Value>>() as u64)
            .ok_or_else(|| Error::internal("module environment size overflow"))?;
        let mut receipt = meter.allocate_scratch(requested)?;
        let mut names = Vec::new();
        if self.bindings.try_reserve_exact(capacity).is_err()
            || names.try_reserve_exact(capacity).is_err()
        {
            meter.release_scratch(receipt);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "module environment allocation failed",
            ));
        }
        let actual = (self.bindings.capacity() as u64 * size_of::<Option<Value>>() as u64)
            .saturating_add(names.capacity() as u64 * size_of::<String>() as u64);
        if actual > requested
            && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
        {
            meter.release_scratch(receipt);
            return Err(error);
        }
        self.names = Some(names);
        self.storage = Some(receipt);
        Ok(())
    }

    fn append_named(
        &mut self,
        name: &str,
        value: Option<Value>,
        meter: &mut dyn ScratchContext,
    ) -> Result<(), Error> {
        meter.work(1)?;
        let mut owned = String::new();
        if owned.try_reserve_exact(name.len()).is_err() {
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "module name allocation failed",
            ));
        }
        self.grow_storage(owned.capacity() as u64, meter)?;
        owned.push_str(name);
        self.names
            .as_mut()
            .ok_or_else(|| Error::internal("named module storage is missing"))?
            .push(owned);
        self.bindings.push(value);
        Ok(())
    }

    fn old_name<'a>(
        old_program: &'a CompiledProgram,
        old_environment: &'a ModuleEnvironment,
        index: usize,
    ) -> Option<&'a str> {
        match &old_environment.names {
            Some(names) => names.get(index).map(String::as_str),
            None => old_program.code.variables.get(index).map(String::as_str),
        }
    }

    fn old_value(
        old_program: &CompiledProgram,
        old_environment: &ModuleEnvironment,
        root_registers: &[Option<Value>],
        index: usize,
    ) -> Option<Value> {
        if index < old_program.code.variable_registers.len() {
            return root_registers.get(index).copied().flatten();
        }
        old_environment.bindings.get(index).copied().flatten()
    }

    pub(crate) fn prepare_exec(
        old: Option<(&CompiledProgram, &ModuleEnvironment, &[Option<Value>])>,
        program: &CompiledProgram,
        meter: &mut dyn ScratchContext,
    ) -> Result<Self, Error> {
        let old_len = old.map_or(0, |(old_program, old_environment, _)| {
            old_environment
                .names
                .as_ref()
                .map_or(old_program.code.variables.len(), Vec::len)
        });
        let capacity = old_len
            .checked_add(program.code.variables.len())
            .ok_or_else(|| Error::internal("module environment capacity overflow"))?;
        let mut environment = Self::new(program.identity());
        if let Err(error) = environment.reserve_named_storage(capacity, meter) {
            environment.release_named_storage(meter);
            return Err(error);
        }
        let prepared = (|| {
            for name in &program.code.variables {
                let mut value = None;
                if let Some((old_program, old_environment, root_registers)) = old {
                    for index in 0..old_len {
                        meter.work(1)?;
                        let old_name = Self::old_name(old_program, old_environment, index)
                            .ok_or_else(|| Error::internal("old module name is missing"))?;
                        if old_name == name {
                            value = Self::old_value(
                                old_program,
                                old_environment,
                                root_registers,
                                index,
                            );
                            break;
                        }
                    }
                }
                environment.append_named(name, value, meter)?;
            }
            if let Some((old_program, old_environment, root_registers)) = old {
                for index in 0..old_len {
                    let name = Self::old_name(old_program, old_environment, index)
                        .ok_or_else(|| Error::internal("old module name is missing"))?;
                    let mut retained_in_current = false;
                    for current in &program.code.variables {
                        meter.work(1)?;
                        if current == name {
                            retained_in_current = true;
                            break;
                        }
                    }
                    if !retained_in_current {
                        let value =
                            Self::old_value(old_program, old_environment, root_registers, index);
                        environment.append_named(name, value, meter)?;
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = prepared {
            environment.release_named_storage(meter);
            return Err(error);
        }
        Ok(environment)
    }

    pub(crate) fn adopt_stopped_root(
        &mut self,
        unit: &CodeUnit,
        registers: &mut Vec<Option<Value>>,
        receipts: &mut Vec<AllocationReceipt>,
        meter: &mut dyn ScratchContext,
    ) -> Result<(), Error> {
        debug_assert!(unit.variable_registers.is_sorted());
        if self.names.is_some() {
            for index in 0..unit.variable_registers.len() {
                meter.work(1)?;
                let value = registers.get(index).copied().flatten();
                let binding = self
                    .bindings
                    .get_mut(index)
                    .ok_or_else(|| Error::internal("module binding is missing"))?;
                *binding = value;
            }
            registers.clear();
            for receipt in receipts.drain(..) {
                meter.release_scratch(receipt);
            }
            return Ok(());
        }
        if !self.bindings.is_empty() || !self.receipts.is_empty() {
            return Err(Error::internal("module environment is already populated"));
        }
        registers.truncate(unit.variable_registers.len());
        self.bindings = std::mem::take(registers);
        self.receipts = std::mem::take(receipts);
        Ok(())
    }

    pub(crate) fn gc_binding(&self, index: usize) -> Option<Option<Value>> {
        self.bindings.get(index).copied()
    }

    pub(crate) fn release_unused(&mut self, meter: &mut Meter<'_>) {
        self.release_named_storage(meter);
    }

    fn release_named_storage(&mut self, meter: &mut dyn ScratchContext) {
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        if let Some(receipt) = self.storage.take() {
            meter.release_scratch(receipt);
        }
    }

    pub fn pop_receipt(&mut self) -> Option<AllocationReceipt> {
        if let Some(receipt) = self.receipts.pop() {
            return Some(receipt);
        }
        if let Some(receipt) = self.storage.take() {
            return Some(receipt);
        }
        None
    }

    pub fn has_receipts(&self) -> bool {
        !self.receipts.is_empty() || self.storage.is_some()
    }
}

impl Trace for ModuleEnvironment {
    fn trace_handles(&self, visitor: &mut dyn FnMut(crate::heap::Handle)) {
        for value in self.bindings.iter().flatten() {
            value.trace_handles(visitor);
        }
    }
}
