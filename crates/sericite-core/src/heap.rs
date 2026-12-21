use crate::accounting::{AccountId, AccountRoute, AllocationReceipt};
use crate::error::Error;
use crate::home::{HomeObject, HomeReference};
use crate::input::VirtualInput;
use crate::isa::NativeMethod;
use crate::metered::MeteredVec;
use crate::module::{CodeIdentity, ModuleHeapObject};
use crate::observation::ObservationBuffer;
use crate::program::{ProgramId, ProgramStore};
use crate::trace::Trace;
use crate::value::{Contract, SequenceKind, Value};
use crate::vfs::{VirtualFileSystem, WorkspaceAttachment};
use crate::vm::RegisterVm;

pub const BIGINT_OVERHEAD_BYTES: u64 = 64;
pub const STRING_OVERHEAD_BYTES: u64 = 64;
pub const VM_OVERHEAD_BYTES: u64 = 64;
pub const SEQUENCE_OVERHEAD_BYTES: u64 = 64;
pub const DICT_OVERHEAD_BYTES: u64 = 64;
pub const FUNCTION_OVERHEAD_BYTES: u64 = 64;
pub const CELL_OVERHEAD_BYTES: u64 = 64;
pub const SCHEMA_OVERHEAD_BYTES: u64 = 64;
pub const RECORD_OVERHEAD_BYTES: u64 = 64;
pub const DICT_ENTRY_BYTES: u64 = size_of::<DictEntry>() as u64;
pub const DICT_SLOT_BYTES: u64 = size_of::<Option<usize>>() as u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Handle {
    pub(crate) index: usize,
    pub(crate) generation: u32,
}

impl Handle {
    pub fn new(index: usize, generation: u32) -> Self {
        Self { index, generation }
    }

    pub fn index(self) -> usize {
        self.index
    }

    pub fn generation(self) -> u32 {
        self.generation
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BigInt {
    pub(crate) negative: bool,
    pub(crate) limbs: Vec<u32>,
}

impl BigInt {
    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn bit_length(&self) -> u32 {
        let Some((&high, lower)) = self.limbs.split_last() else {
            return 0;
        };
        (lower.len() as u32) * 32 + (u32::BITS - high.leading_zeros())
    }

    pub fn to_hex(&self) -> String {
        let Some((&high, lower)) = self.limbs.split_last() else {
            return "0".to_owned();
        };
        let mut result = if self.negative {
            "-".to_owned()
        } else {
            String::new()
        };
        result.push_str(&format!("{high:x}"));
        for limb in lower.iter().rev() {
            result.push_str(&format!("{limb:08x}"));
        }
        result
    }

    pub(crate) fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.negative = false;
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StringValue {
    pub(crate) bytes: Vec<u8>,
    pub(crate) codepoints: u64,
}

impl StringValue {
    pub fn len(&self) -> u64 {
        self.codepoints
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn next_codepoint(&self, position: usize) -> Option<(u32, usize)> {
        decode_codepoint(&self.bytes, position)
    }
}

pub(crate) fn decode_codepoint(bytes: &[u8], position: usize) -> Option<(u32, usize)> {
    let first = *bytes.get(position)?;
    let (width, mut value, minimum) = match first {
        0x00..=0x7f => return Some((u32::from(first), 1)),
        0xc2..=0xdf => (2, u32::from(first & 0x1f), 0x80),
        0xe0..=0xef => (3, u32::from(first & 0x0f), 0x800),
        0xf0..=0xf4 => (4, u32::from(first & 0x07), 0x10000),
        _ => return None,
    };
    for offset in 1..width {
        let byte = *bytes.get(position + offset)?;
        if byte & 0xc0 != 0x80 {
            return None;
        }
        value = (value << 6) | u32::from(byte & 0x3f);
    }
    if value < minimum || (0xd800..=0xdfff).contains(&value) || value > 0x10ffff {
        return None;
    }
    Some((value, width))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmState {
    Allocated,
    Ready,
    Running,
    WaitingInput,
    Paused,
    Done,
    Error,
    ResourceExhausted,
    Terminated,
    Disposed,
}

#[derive(Debug)]
pub struct VmObject {
    pub(crate) source: StringValue,
    pub(crate) state: VmState,
    pub(crate) child_account: Option<AccountId>,
    pub(crate) program: Option<ProgramId>,
    pub(crate) execution: Option<Box<RegisterVm>>,
    pub(crate) terminal_error: Option<crate::error::Error>,
    pub(crate) input: VirtualInput,
    pub(crate) workspace: Option<Handle>,
    pub(crate) buffer_output: bool,
    pub(crate) addons: MeteredVec<(Handle, Value)>,
    pub(crate) output_writer: Option<crate::home::OutputWriter>,
    pub(crate) stop_requested: bool,
    pub(crate) debug_target: Option<Handle>,
    pub(crate) debug_owner: bool,
}

impl VmObject {
    pub fn state(&self) -> VmState {
        self.state
    }

    pub fn source(&self) -> &StringValue {
        &self.source
    }

    pub fn child_account(&self) -> Option<AccountId> {
        self.child_account
    }

    pub fn workspace(&self) -> Option<Handle> {
        self.workspace
    }

    pub fn buffer_output(&self) -> bool {
        self.buffer_output
    }

    pub fn has_execution(&self) -> bool {
        self.execution.is_some()
    }

    pub fn home_handle(&self) -> Option<Handle> {
        self.execution
            .as_deref()
            .map(RegisterVm::session_home_handle)
    }
}

#[derive(Debug)]
pub struct SequenceValue {
    pub(crate) kind: SequenceKind,
    pub(crate) elements: Vec<Value>,
    pub(crate) hashable: bool,
}

impl SequenceValue {
    pub fn kind(&self) -> SequenceKind {
        self.kind
    }

    pub fn elements(&self) -> &[Value] {
        &self.elements
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DictEntry {
    pub(crate) hash: u64,
    pub(crate) key: Value,
    pub(crate) value: Value,
}

impl DictEntry {
    pub fn key(&self) -> Value {
        self.key
    }

    pub fn value(&self) -> Value {
        self.value
    }

    pub fn hash(&self) -> u64 {
        self.hash
    }
}

#[derive(Debug)]
pub struct DictMigration {
    pub(crate) table: Vec<Option<usize>>,
    pub(crate) next_entry: usize,
}

#[derive(Debug)]
pub struct DictValue {
    pub(crate) entries: Vec<DictEntry>,
    pub(crate) table: Vec<Option<usize>>,
    pub(crate) migration: Option<DictMigration>,
}

impl DictValue {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[DictEntry] {
        &self.entries
    }

    pub fn table_capacity(&self) -> usize {
        self.table.capacity()
    }

    pub fn migration_capacity(&self) -> Option<usize> {
        self.migration
            .as_ref()
            .map(|migration| migration.table.capacity())
    }
}

#[derive(Debug)]
pub struct FunctionValue {
    pub(crate) home: CodeIdentity,
    pub(crate) home_ref: HomeReference,
    pub(crate) host_callback: Option<u64>,
    pub(crate) native_method: Option<NativeMethod>,
    pub(crate) granted_name: Option<Handle>,
    pub(crate) definition: u32,
    pub(crate) defaults: Vec<Value>,
    pub(crate) captures: Vec<Handle>,
    pub(crate) parameter_contracts: Vec<Option<Contract>>,
    pub(crate) return_contract: Option<Contract>,
}

impl FunctionValue {
    pub fn home(&self) -> CodeIdentity {
        self.home
    }

    pub fn definition(&self) -> u32 {
        self.definition
    }

    pub fn defaults(&self) -> &[Value] {
        &self.defaults
    }

    pub fn captures(&self) -> &[Handle] {
        &self.captures
    }
}

#[derive(Debug)]
pub struct CellValue {
    pub(crate) value: Option<Value>,
}

#[derive(Debug, Clone, Copy)]
pub struct SchemaField {
    pub(crate) name: Handle,
    pub(crate) contract: Contract,
}

#[derive(Debug)]
pub struct SchemaValue {
    pub(crate) fields: Vec<SchemaField>,
}

impl SchemaValue {
    pub fn fields(&self) -> &[SchemaField] {
        &self.fields
    }
}

impl SchemaField {
    pub fn name(&self) -> Handle {
        self.name
    }

    pub fn contract(&self) -> Contract {
        self.contract
    }
}

#[derive(Debug)]
pub struct RecordValue {
    pub(crate) schema: Handle,
    pub(crate) fields: Vec<Value>,
}

impl RecordValue {
    pub fn schema(&self) -> Handle {
        self.schema
    }

    pub fn fields(&self) -> &[Value] {
        &self.fields
    }
}

#[derive(Debug)]
pub enum Object {
    BigInt(BigInt),
    String(StringValue),
    Sequence(SequenceValue),
    Dict(DictValue),
    Function(FunctionValue),
    Cell(CellValue),
    Schema(SchemaValue),
    Record(RecordValue),
    Module(ModuleHeapObject),
    Vm(VmObject),
    Vfs(VirtualFileSystem),
    Home(HomeObject),
}

impl VmObject {
    pub(crate) fn trace_handles_with(
        &self,
        programs: &ProgramStore,
        visitor: &mut dyn FnMut(Handle),
    ) {
        for (name, value) in self.addons.iter() {
            name.trace_handles(visitor);
            value.trace_handles(visitor);
        }
        if let Some(writer) = self.output_writer {
            writer.function.trace_handles(visitor);
            writer.name.trace_handles(visitor);
        }
        if let Some(id) = self.program
            && programs.contains(id)
        {
            let _ = programs.trace(id, visitor);
        }
        if let Some(program) = self.program.and_then(|id| programs.get(id).ok())
            && let Some(execution) = &self.execution
        {
            execution.trace_for_program(program, programs, visitor);
            self.workspace.trace_handles(visitor);
            return;
        }
        self.trace_handles(visitor);
    }
}

impl Trace for VmObject {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.workspace.trace_handles(visitor);
        for (name, value) in self.addons.iter() {
            name.trace_handles(visitor);
            value.trace_handles(visitor);
        }
        if let Some(writer) = self.output_writer {
            writer.function.trace_handles(visitor);
            writer.name.trace_handles(visitor);
        }
        self.execution.trace_handles(visitor);
    }
}

impl Trace for Object {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        match self {
            Self::BigInt(_) | Self::String(_) | Self::Vfs(_) => {}
            Self::Home(home) => home.trace_handles(visitor),
            Self::Sequence(sequence) => {
                for value in &sequence.elements {
                    value.trace_handles(visitor);
                }
            }
            Self::Dict(dict) => {
                for entry in &dict.entries {
                    entry.key.trace_handles(visitor);
                    entry.value.trace_handles(visitor);
                }
            }
            Self::Function(function) => {
                function.home_ref.trace_handles(visitor);
                function.granted_name.trace_handles(visitor);
                for value in &function.defaults {
                    value.trace_handles(visitor);
                }
                for handle in &function.captures {
                    handle.trace_handles(visitor);
                }
                for contract in function.parameter_contracts.iter().flatten() {
                    contract.trace_handles(visitor);
                }
                if let Some(contract) = function.return_contract {
                    contract.trace_handles(visitor);
                }
            }
            Self::Cell(cell) => cell.value.trace_handles(visitor),
            Self::Schema(schema) => {
                for field in &schema.fields {
                    field.name.trace_handles(visitor);
                    field.contract.trace_handles(visitor);
                }
            }
            Self::Record(record) => {
                record.schema.trace_handles(visitor);
                for value in &record.fields {
                    value.trace_handles(visitor);
                }
            }
            Self::Vm(vm) => vm.trace_handles(visitor),
            Self::Module(module) => module.trace_handles(visitor),
        }
    }
}

#[derive(Debug)]
pub(crate) struct HeapObject {
    pub object: Object,
    pub receipt: AllocationReceipt,
}

#[derive(Debug)]
struct Slot {
    generation: u32,
    object: Option<HeapObject>,
}

#[derive(Debug, Default)]
pub struct Heap {
    slots: Vec<Slot>,
    free: Vec<usize>,
    pub(crate) observation: ObservationBuffer,
    collection_requested: bool,
}

impl Heap {
    pub(crate) fn request_collection(&mut self) {
        self.collection_requested = true;
    }

    pub(crate) fn collection_requested(&self) -> bool {
        self.collection_requested
    }

    pub(crate) fn finish_collection_request(&mut self) {
        self.collection_requested = false;
    }

    pub(crate) fn reserve_slot(&mut self) -> Result<usize, Error> {
        if let Some(index) = self.free.pop() {
            return Ok(index);
        }
        self.slots
            .try_reserve(1)
            .map_err(|_| Error::internal("heap slot table allocation failed"))?;
        self.free
            .try_reserve(1)
            .map_err(|_| Error::internal("heap free list allocation failed"))?;
        let index = self.slots.len();
        self.slots.push(Slot {
            generation: 0,
            object: None,
        });
        Ok(index)
    }

    pub(crate) fn cancel_reservation(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        debug_assert!(slot.object.is_none());
        self.free.push(index);
    }

    pub(crate) fn insert(
        &mut self,
        index: usize,
        object: Object,
        receipt: AllocationReceipt,
    ) -> Handle {
        let slot = &mut self.slots[index];
        slot.object = Some(HeapObject { object, receipt });
        Handle {
            index,
            generation: slot.generation,
        }
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn live_object_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.object.is_some())
            .count()
    }

    pub(crate) fn detached_workspaces(&self) -> impl Iterator<Item = Handle> + '_ {
        self.slots.iter().enumerate().filter_map(|(index, slot)| {
            let object = slot.object.as_ref()?;
            match &object.object {
                Object::Vfs(vfs) if vfs.attachment() == WorkspaceAttachment::Detached => {
                    Some(Handle::new(index, slot.generation))
                }
                _ => None,
            }
        })
    }

    pub fn has_detached_workspaces(&self) -> bool {
        self.slots.iter().any(|slot| {
            matches!(
                slot.object.as_ref().map(|object| &object.object),
                Some(Object::Vfs(vfs)) if vfs.attachment() == WorkspaceAttachment::Detached
            )
        })
    }

    pub fn slot_handle(&self, index: usize) -> Option<Handle> {
        let slot = self.slots.get(index)?;
        slot.object.as_ref()?;
        Some(Handle {
            index,
            generation: slot.generation,
        })
    }

    pub fn is_live(&self, handle: Handle) -> bool {
        self.slot(handle).is_ok_and(|slot| slot.object.is_some())
    }

    pub fn allocation_route(&self, handle: Handle) -> Result<AccountRoute, Error> {
        Ok(self
            .slot(handle)?
            .object
            .as_ref()
            .ok_or_else(|| Error::internal("heap handle is not live"))?
            .receipt
            .route
            .clone())
    }

    pub fn allocation_size(&self, handle: Handle) -> Result<u64, Error> {
        Ok(self
            .slot(handle)?
            .object
            .as_ref()
            .ok_or_else(|| Error::internal("heap handle is not live"))?
            .receipt
            .bytes)
    }

    pub fn object(&self, handle: Handle) -> Result<&Object, Error> {
        self.slot(handle)?
            .object
            .as_ref()
            .map(|object| &object.object)
            .ok_or_else(|| Error::internal("heap handle is not live"))
    }

    pub fn bigint(&self, handle: Handle) -> Result<&BigInt, Error> {
        match self.object(handle)? {
            Object::BigInt(bigint) => Ok(bigint),
            _ => Err(Error::internal("heap handle is not a bigint")),
        }
    }

    pub fn string(&self, handle: Handle) -> Result<&StringValue, Error> {
        match self.object(handle)? {
            Object::String(string) => Ok(string),
            _ => Err(Error::internal("heap handle is not a string")),
        }
    }

    pub fn string_mut(&mut self, handle: Handle) -> Result<&mut StringValue, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::String(string) => Ok(string),
            _ => Err(Error::internal("heap handle is not a string")),
        }
    }

    pub(crate) fn string_with_receipt_mut(
        &mut self,
        handle: Handle,
    ) -> Result<(&mut StringValue, &mut AllocationReceipt), Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::String(string) => Ok((string, &mut object.receipt)),
            _ => Err(Error::internal("heap handle is not a string")),
        }
    }

    pub fn sequence(&self, handle: Handle) -> Result<&SequenceValue, Error> {
        match self.object(handle)? {
            Object::Sequence(sequence) => Ok(sequence),
            _ => Err(Error::internal("heap handle is not a sequence")),
        }
    }

    pub fn sequence_mut(&mut self, handle: Handle) -> Result<&mut SequenceValue, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Sequence(sequence) => Ok(sequence),
            _ => Err(Error::internal("heap handle is not a sequence")),
        }
    }

    pub(crate) fn sequence_with_receipt_mut(
        &mut self,
        handle: Handle,
    ) -> Result<(&mut SequenceValue, &mut AllocationReceipt), Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Sequence(sequence) => Ok((sequence, &mut object.receipt)),
            _ => Err(Error::internal("heap handle is not a sequence")),
        }
    }

    pub fn dict(&self, handle: Handle) -> Result<&DictValue, Error> {
        match self.object(handle)? {
            Object::Dict(dict) => Ok(dict),
            _ => Err(Error::internal("heap handle is not a dict")),
        }
    }

    pub fn dict_mut(&mut self, handle: Handle) -> Result<&mut DictValue, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Dict(dict) => Ok(dict),
            _ => Err(Error::internal("heap handle is not a dict")),
        }
    }

    pub(crate) fn dict_with_receipt_mut(
        &mut self,
        handle: Handle,
    ) -> Result<(&mut DictValue, &mut AllocationReceipt), Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Dict(dict) => Ok((dict, &mut object.receipt)),
            _ => Err(Error::internal("heap handle is not a dict")),
        }
    }

    pub fn function(&self, handle: Handle) -> Result<&FunctionValue, Error> {
        match self.object(handle)? {
            Object::Function(function) => Ok(function),
            _ => Err(Error::internal("heap handle is not a function")),
        }
    }

    pub fn function_mut(&mut self, handle: Handle) -> Result<&mut FunctionValue, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Function(function) => Ok(function),
            _ => Err(Error::internal("heap handle is not a function")),
        }
    }

    pub fn cell(&self, handle: Handle) -> Result<&CellValue, Error> {
        match self.object(handle)? {
            Object::Cell(cell) => Ok(cell),
            _ => Err(Error::internal("heap handle is not a cell")),
        }
    }

    pub fn cell_mut(&mut self, handle: Handle) -> Result<&mut CellValue, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Cell(cell) => Ok(cell),
            _ => Err(Error::internal("heap handle is not a cell")),
        }
    }

    pub fn schema(&self, handle: Handle) -> Result<&SchemaValue, Error> {
        match self.object(handle)? {
            Object::Schema(schema) => Ok(schema),
            _ => Err(Error::internal("heap handle is not a schema")),
        }
    }

    pub fn schema_mut(&mut self, handle: Handle) -> Result<&mut SchemaValue, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Schema(schema) => Ok(schema),
            _ => Err(Error::internal("heap handle is not a schema")),
        }
    }

    pub fn record(&self, handle: Handle) -> Result<&RecordValue, Error> {
        match self.object(handle)? {
            Object::Record(record) => Ok(record),
            _ => Err(Error::internal("heap handle is not a record")),
        }
    }

    pub fn record_mut(&mut self, handle: Handle) -> Result<&mut RecordValue, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Record(record) => Ok(record),
            _ => Err(Error::internal("heap handle is not a record")),
        }
    }

    pub fn vfs(&self, handle: Handle) -> Result<&VirtualFileSystem, Error> {
        match self.object(handle)? {
            Object::Vfs(vfs) => Ok(vfs),
            _ => Err(Error::internal("heap handle is not a VFS")),
        }
    }

    pub(crate) fn vfs_with_receipt_mut(
        &mut self,
        handle: Handle,
    ) -> Result<(&mut VirtualFileSystem, &mut AllocationReceipt), Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Vfs(vfs) => Ok((vfs, &mut object.receipt)),
            _ => Err(Error::internal("heap handle is not a VFS")),
        }
    }

    pub(crate) fn module(&self, handle: Handle) -> Result<&ModuleHeapObject, Error> {
        match self.object(handle)? {
            Object::Module(module) => Ok(module),
            _ => Err(Error::internal("heap handle is not a module")),
        }
    }

    pub(crate) fn home(&self, handle: Handle) -> Result<&HomeObject, Error> {
        match self.object(handle)? {
            Object::Home(home) => Ok(home),
            _ => Err(Error::internal("heap handle is not a home")),
        }
    }

    pub fn vm(&self, handle: Handle) -> Result<&VmObject, Error> {
        match self.object(handle)? {
            Object::Vm(vm) => Ok(vm),
            _ => Err(Error::internal("heap handle is not a VM")),
        }
    }

    pub(crate) fn vm_with_receipt_mut(
        &mut self,
        handle: Handle,
    ) -> Result<(&mut VmObject, &mut AllocationReceipt), Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::Vm(vm) => Ok((vm, &mut object.receipt)),
            _ => Err(Error::internal("heap handle is not a VM")),
        }
    }

    pub fn bigint_mut(&mut self, handle: Handle) -> Result<&mut BigInt, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .as_mut()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        match &mut object.object {
            Object::BigInt(bigint) => Ok(bigint),
            _ => Err(Error::internal("heap handle is not a bigint")),
        }
    }

    pub(crate) fn remove(&mut self, handle: Handle) -> Result<HeapObject, Error> {
        let slot = self.slot_mut(handle)?;
        let object = slot
            .object
            .take()
            .ok_or_else(|| Error::internal("heap handle is not live"))?;
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(handle.index);
        Ok(object)
    }

    fn slot(&self, handle: Handle) -> Result<&Slot, Error> {
        let slot = self
            .slots
            .get(handle.index)
            .ok_or_else(|| Error::internal("heap handle is out of bounds"))?;
        if slot.generation != handle.generation {
            return Err(Error::internal("heap handle generation is stale"));
        }
        Ok(slot)
    }

    fn slot_mut(&mut self, handle: Handle) -> Result<&mut Slot, Error> {
        let slot = self
            .slots
            .get_mut(handle.index)
            .ok_or_else(|| Error::internal("heap handle is out of bounds"))?;
        if slot.generation != handle.generation {
            return Err(Error::internal("heap handle generation is stale"));
        }
        Ok(slot)
    }
}
