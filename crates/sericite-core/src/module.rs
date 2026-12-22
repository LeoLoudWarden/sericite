use std::cell::RefCell;
use std::rc::Rc;

use crate::accounting::{AllocationReceipt, Meter, ScratchContext};
use crate::compiler::CompiledProgram;
use crate::error::{Error, ResourceKind, with_cleanup};
use crate::isa::CodeUnit;
use crate::program::ProgramId;
use crate::trace::Trace;
use crate::value::Value;

pub const MODULE_OVERHEAD_BYTES: u64 = 64;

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

    pub(crate) fn install_named_binding(
        &mut self,
        base_names: &[String],
        name: &str,
        value: Value,
        meter: &mut dyn ScratchContext,
    ) -> Result<bool, Error> {
        if self.names.is_none() {
            if self.bindings.is_empty() {
                self.names = Some(Vec::new());
                for base_name in base_names {
                    self.append_named(base_name, None, meter)?;
                }
            } else {
                self.names = Some(base_names.to_vec());
            }
        }
        self.attach_named_binding(name, value, meter)
    }

    pub(crate) fn attach_named_binding(
        &mut self,
        name: &str,
        value: Value,
        meter: &mut dyn ScratchContext,
    ) -> Result<bool, Error> {
        if self.set_named_binding(name, value, meter)? {
            return Ok(true);
        }
        if self.names.is_none() {
            return Ok(false);
        }
        self.reserve_named_growth(meter)?;
        self.append_named(name, Some(value), meter)?;
        Ok(true)
    }

    fn reserve_named_growth(&mut self, meter: &mut dyn ScratchContext) -> Result<(), Error> {
        let name_slots = {
            let names = self
                .names
                .as_ref()
                .ok_or_else(|| Error::internal("named module storage is missing"))?;
            usize::from(names.len() == names.capacity())
        };
        let binding_slots = usize::from(self.bindings.len() == self.bindings.capacity());
        if name_slots == 0 && binding_slots == 0 {
            return Ok(());
        }
        let requested = (name_slots as u64 * size_of::<String>() as u64)
            .saturating_add(binding_slots as u64 * size_of::<Option<Value>>() as u64);
        self.grow_storage(requested, meter)?;
        let names = self
            .names
            .as_mut()
            .ok_or_else(|| Error::internal("named module storage is missing"))?;
        let old_name_capacity = names.capacity();
        let old_binding_capacity = self.bindings.capacity();
        let names_result = names.try_reserve(1);
        let bindings_result = self.bindings.try_reserve(1);
        if names_result.is_err() || bindings_result.is_err() {
            names.shrink_to(old_name_capacity);
            self.bindings.shrink_to(old_binding_capacity);
            let storage = self
                .storage
                .as_mut()
                .ok_or_else(|| Error::internal("module scratch storage is missing"))?;
            let error = Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "module environment allocation failed",
            );
            return with_cleanup(Err(error), meter.release_scratch_bytes(storage, requested));
        }
        let actual = ((names.capacity() - old_name_capacity) as u64 * size_of::<String>() as u64)
            .saturating_add(
                (self.bindings.capacity() - old_binding_capacity) as u64
                    * size_of::<Option<Value>>() as u64,
            );
        if actual > requested
            && let Err(error) = meter.grow_scratch(
                self.storage
                    .as_mut()
                    .ok_or_else(|| Error::internal("module scratch storage is missing"))?,
                actual - requested,
            )
        {
            names.shrink_to(old_name_capacity);
            self.bindings.shrink_to(old_binding_capacity);
            let storage = self
                .storage
                .as_mut()
                .ok_or_else(|| Error::internal("module scratch storage is missing"))?;
            return with_cleanup(Err(error), meter.release_scratch_bytes(storage, requested));
        }
        Ok(())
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
        meter.grow_scratch(
            self.storage
                .as_mut()
                .ok_or_else(|| Error::internal("module scratch storage is missing"))?,
            additional,
        )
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

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ModuleMetadata {
    logical_path: Option<String>,
    full_name: Option<String>,
    package: Option<String>,
}

impl ModuleMetadata {
    pub fn new(logical_path: String, full_name: String, package: String) -> Self {
        Self {
            logical_path: Some(logical_path),
            full_name: Some(full_name),
            package: Some(package),
        }
    }

    pub fn logical_path(&self) -> &str {
        self.logical_path.as_deref().unwrap_or("<sericite>")
    }

    pub fn full_name(&self) -> Option<&str> {
        self.full_name.as_deref()
    }

    pub fn package(&self) -> &str {
        self.package.as_deref().unwrap_or("")
    }

    pub fn module_root(&self) -> &str {
        let Some(path) = self.logical_path.as_deref() else {
            return "/";
        };
        match path.rfind('/') {
            Some(0) | None => "/",
            Some(index) => &path[..index],
        }
    }

    pub(crate) fn entry_file(logical_path: String) -> Self {
        Self {
            logical_path: Some(logical_path),
            full_name: None,
            package: Some(String::new()),
        }
    }

    pub(crate) fn storage_bytes(&self) -> u64 {
        (self.logical_path.as_ref().map_or(0, String::capacity)
            + self.full_name.as_ref().map_or(0, String::capacity)
            + self.package.as_ref().map_or(0, String::capacity)) as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModuleLoadState {
    Loading,
    Loaded,
}

#[derive(Debug)]
pub struct ModuleObject {
    metadata: ModuleMetadata,
    code: CodeIdentity,
    pub(crate) program: Option<ProgramId>,
    pub(crate) parent: Option<crate::heap::Handle>,
    state: ModuleLoadState,
    pub(crate) environment: ModuleEnvironment,
}

impl ModuleObject {
    pub(crate) fn new(
        metadata: ModuleMetadata,
        code: CodeIdentity,
        program: Option<ProgramId>,
        parent: Option<crate::heap::Handle>,
        state: ModuleLoadState,
    ) -> Self {
        Self {
            metadata,
            code,
            program,
            parent,
            state,
            environment: ModuleEnvironment::new(code),
        }
    }

    pub fn metadata(&self) -> &ModuleMetadata {
        &self.metadata
    }

    pub fn code(&self) -> CodeIdentity {
        self.code
    }

    pub fn state(&self) -> ModuleLoadState {
        self.state
    }

    pub(crate) fn is_package(&self) -> bool {
        self.metadata
            .full_name()
            .is_some_and(|full_name| !full_name.is_empty() && self.metadata.package() == full_name)
    }

    pub(crate) fn mark_loaded(&mut self) {
        self.state = ModuleLoadState::Loaded;
    }

    pub fn parent(&self) -> Option<crate::heap::Handle> {
        self.parent
    }

    pub fn environment(&self) -> &ModuleEnvironment {
        &self.environment
    }

    pub(crate) fn environment_mut(&mut self) -> &mut ModuleEnvironment {
        &mut self.environment
    }

    pub(crate) fn trace_handles_with(
        &self,
        programs: &crate::program::ProgramStore,
        visitor: &mut dyn FnMut(crate::heap::Handle),
    ) {
        if let Some(id) = self.program
            && programs.contains(id)
        {
            let _ = programs.trace(id, visitor);
        }
        self.environment.trace_handles(visitor);
        self.parent.trace_handles(visitor);
    }
}

impl Trace for ModuleObject {
    fn trace_handles(&self, visitor: &mut dyn FnMut(crate::heap::Handle)) {
        self.environment.trace_handles(visitor);
        self.parent.trace_handles(visitor);
    }
}

#[derive(Debug, Clone)]
pub struct ModuleReference {
    pub(crate) handle: crate::heap::Handle,
    pub(crate) state: Rc<RefCell<ModuleObject>>,
}

impl Trace for ModuleReference {
    fn trace_handles(&self, visitor: &mut dyn FnMut(crate::heap::Handle)) {
        visitor(self.handle);
    }
}

#[derive(Debug)]
pub struct ModuleHeapObject {
    state: Rc<RefCell<ModuleObject>>,
}

impl ModuleHeapObject {
    pub(crate) fn new(state: Rc<RefCell<ModuleObject>>) -> Self {
        Self { state }
    }

    pub(crate) fn state(&self) -> Rc<RefCell<ModuleObject>> {
        Rc::clone(&self.state)
    }

    pub(crate) fn trace_handles_with(
        &self,
        programs: &crate::program::ProgramStore,
        visitor: &mut dyn FnMut(crate::heap::Handle),
    ) {
        self.state.borrow().trace_handles_with(programs, visitor);
    }
}

impl Trace for ModuleHeapObject {
    fn trace_handles(&self, visitor: &mut dyn FnMut(crate::heap::Handle)) {
        self.state.borrow().trace_handles(visitor);
    }
}
