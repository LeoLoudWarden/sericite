use std::collections::HashMap;

use crate::compiler::CompileLimits;
use crate::debug::{DebugPosition, DebugRegistry};
use crate::disposal::{DisposalJob, DisposalQueue};
use crate::error::{Error, ErrorKind, ResourceKind, with_cleanup};
use crate::heap::{
    BIGINT_OVERHEAD_BYTES, BigInt, CELL_OVERHEAD_BYTES, CellValue, DICT_ENTRY_BYTES,
    DICT_OVERHEAD_BYTES, DICT_SLOT_BYTES, DictEntry, DictMigration, DictValue,
    FUNCTION_OVERHEAD_BYTES, FunctionValue, Handle, Heap, Object, RECORD_OVERHEAD_BYTES,
    RecordValue, SCHEMA_OVERHEAD_BYTES, SEQUENCE_OVERHEAD_BYTES, STRING_OVERHEAD_BYTES,
    SchemaField, SchemaValue, SequenceValue, StringValue, VM_OVERHEAD_BYTES, VmObject, VmState,
};
use crate::home::{HOME_OVERHEAD_BYTES, Home, HomeObject, HomeReference};
use crate::module::{
    CodeIdentity, MODULE_OVERHEAD_BYTES, ModuleHeapObject, ModuleLoadState, ModuleMetadata,
    ModuleReference,
};
use crate::observation::{HostEvent, HostEventData, StateReason};
use crate::output::VirtualStdout;
use crate::program::{ProgramContext, ProgramId, ProgramStore};
use crate::snapshot::SnapshotInput;
use crate::value::{SequenceKind, Value};
#[cfg(test)]
use crate::vfs::WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES;
use crate::vfs::{
    NormalizedPath, PreparedWorkspaceDirectoryBatch, PreparedWorkspaceFile, PreparedWorkspaceTree,
    VirtualFileSystem, WORKSPACE_OVERHEAD_BYTES, WorkspaceAttachment, WorkspaceDirectoryBatch,
    WorkspaceFile, WorkspaceOwner,
};

pub type AccountId = usize;

fn dict_allocation_size(entries: usize, table: usize) -> Result<u64, Error> {
    let entry_bytes = (entries as u64)
        .checked_mul(DICT_ENTRY_BYTES)
        .ok_or_else(|| Error::internal("dict entry capacity overflow"))?;
    let table_bytes = (table as u64)
        .checked_mul(DICT_SLOT_BYTES)
        .ok_or_else(|| Error::internal("dict table capacity overflow"))?;
    DICT_OVERHEAD_BYTES
        .checked_add(entry_bytes)
        .and_then(|bytes| bytes.checked_add(table_bytes))
        .ok_or_else(|| Error::internal("dict allocation size overflow"))
}

fn dict_allocation_with_migration(
    entries: usize,
    table: usize,
    migration: usize,
) -> Result<u64, Error> {
    dict_allocation_size(entries, table)?
        .checked_add(
            (migration as u64)
                .checked_mul(DICT_SLOT_BYTES)
                .ok_or_else(|| Error::internal("dict migration capacity overflow"))?,
        )
        .ok_or_else(|| Error::internal("dict allocation size overflow"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VmLimitRequest {
    Finite(u64),
    Unlimited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    pub max_work: Option<u64>,
    pub max_live_heap_bytes: u64,
    pub max_allocation_bytes: Option<u64>,
    pub max_heap_objects: u64,
    pub max_integer_bits: u32,
    pub max_text_codepoints: u64,
    pub max_sequence_length: u64,
    pub max_mapping_entries: u64,
    pub max_output_octets: Option<u64>,
    pub max_nesting_depth: u32,
    pub max_live_descendants: u64,
    pub max_frames: u32,
    pub max_workspace_files: u64,
    pub max_workspace_file_octets: u64,
    pub max_workspace_octets: u64,
}

impl ResourceLimits {
    pub const VM_OPTION_NAMES: &'static [&'static str] = &[
        "source",
        "entry_file",
        "fs",
        "buffer_output",
        "max_work",
        "max_frames",
        "max_live_heap_bytes",
        "max_allocation_bytes",
        "max_heap_objects",
        "max_integer_bits",
        "max_text_codepoints",
        "max_sequence_length",
        "max_mapping_entries",
        "max_nesting_depth",
        "max_live_descendants",
        "max_output_octets",
        "max_workspace_files",
        "max_workspace_file_octets",
        "max_workspace_octets",
        "addons",
        "output_writer",
    ];
    pub const VM_FIRST_LIMIT_OPTION: usize = 4;
    pub const VM_LIMIT_OPTION_END: usize = 19;

    fn tighten(ceiling: u64, requested: VmLimitRequest) -> u64 {
        match requested {
            VmLimitRequest::Finite(requested) => ceiling.min(requested),
            VmLimitRequest::Unlimited => ceiling,
        }
    }

    fn tighten_cumulative(ceiling: Option<u64>, requested: VmLimitRequest) -> Option<u64> {
        match (ceiling, requested) {
            (Some(ceiling), VmLimitRequest::Finite(requested)) => Some(ceiling.min(requested)),
            (None, VmLimitRequest::Finite(requested)) => Some(requested),
            (ceiling, VmLimitRequest::Unlimited) => ceiling,
        }
    }

    fn tighten_execution(&mut self, ceiling: &Self) {
        fn cumulative(current: Option<u64>, ceiling: Option<u64>) -> Option<u64> {
            match (current, ceiling) {
                (Some(current), Some(ceiling)) => Some(current.min(ceiling)),
                (None, ceiling) => ceiling,
                (current, None) => current,
            }
        }

        self.max_work = cumulative(self.max_work, ceiling.max_work);
        self.max_live_heap_bytes = self.max_live_heap_bytes.min(ceiling.max_live_heap_bytes);
        self.max_allocation_bytes =
            cumulative(self.max_allocation_bytes, ceiling.max_allocation_bytes);
        self.max_heap_objects = self.max_heap_objects.min(ceiling.max_heap_objects);
        self.max_integer_bits = self.max_integer_bits.min(ceiling.max_integer_bits);
        self.max_text_codepoints = self.max_text_codepoints.min(ceiling.max_text_codepoints);
        self.max_sequence_length = self.max_sequence_length.min(ceiling.max_sequence_length);
        self.max_mapping_entries = self.max_mapping_entries.min(ceiling.max_mapping_entries);
        self.max_output_octets = cumulative(self.max_output_octets, ceiling.max_output_octets);
        self.max_nesting_depth = self.max_nesting_depth.min(ceiling.max_nesting_depth);
        self.max_live_descendants = self.max_live_descendants.min(ceiling.max_live_descendants);
        self.max_frames = self.max_frames.min(ceiling.max_frames);
    }

    pub(crate) fn tighten_vm_option(
        &mut self,
        option: usize,
        requested: VmLimitRequest,
    ) -> Result<(), Error> {
        match option {
            4 => self.max_work = Self::tighten_cumulative(self.max_work, requested),
            5 => self.max_frames = Self::tighten(self.max_frames.into(), requested) as u32,
            6 => self.max_live_heap_bytes = Self::tighten(self.max_live_heap_bytes, requested),
            7 => {
                self.max_allocation_bytes =
                    Self::tighten_cumulative(self.max_allocation_bytes, requested);
            }
            8 => self.max_heap_objects = Self::tighten(self.max_heap_objects, requested),
            9 => {
                self.max_integer_bits =
                    Self::tighten(self.max_integer_bits.into(), requested) as u32;
            }
            10 => {
                self.max_text_codepoints = Self::tighten(self.max_text_codepoints, requested);
            }
            11 => self.max_sequence_length = Self::tighten(self.max_sequence_length, requested),
            12 => self.max_mapping_entries = Self::tighten(self.max_mapping_entries, requested),
            13 => {
                self.max_nesting_depth =
                    Self::tighten(self.max_nesting_depth.into(), requested) as u32;
            }
            14 => {
                self.max_live_descendants = Self::tighten(self.max_live_descendants, requested);
            }
            15 => {
                self.max_output_octets =
                    Self::tighten_cumulative(self.max_output_octets, requested);
            }
            _ => return Err(Error::internal("VM limit option is out of bounds")),
        }
        Ok(())
    }
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_work: Some(1_000_000),
            max_live_heap_bytes: 64 * 1024 * 1024,
            max_allocation_bytes: None,
            max_heap_objects: 1_000_000,
            max_integer_bits: 4096,
            max_text_codepoints: 1024 * 1024,
            max_sequence_length: 1_000_000,
            max_mapping_entries: 1_000_000,
            max_output_octets: Some(1024 * 1024),
            max_nesting_depth: 64,
            max_live_descendants: 1024,
            max_frames: 100,
            max_workspace_files: 1000,
            max_workspace_file_octets: 1024 * 1024,
            max_workspace_octets: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Charge {
    pub work: u64,
    pub live_bytes: u64,
    pub allocation_bytes: u64,
    pub objects: u64,
    pub output_octets: u64,
}

impl Charge {
    pub const fn work(work: u64) -> Self {
        Self {
            work,
            ..Self {
                work: 0,
                live_bytes: 0,
                allocation_bytes: 0,
                objects: 0,
                output_octets: 0,
            }
        }
    }

    const fn allocation(bytes: u64, objects: u64) -> Self {
        Self {
            work: 0,
            live_bytes: bytes,
            allocation_bytes: bytes,
            objects,
            output_octets: 0,
        }
    }

    const fn stdout_byte() -> Self {
        Self {
            work: 1,
            live_bytes: 0,
            allocation_bytes: 0,
            objects: 0,
            output_octets: 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Account {
    parent: Option<AccountId>,
    limits: ResourceLimits,
    compile_limits: CompileLimits,
    work_used: u64,
    live_heap_bytes: u64,
    allocation_bytes: u64,
    heap_objects: u64,
    output_octets: u64,
    nesting_level: u32,
    live_descendants: u64,
    live: bool,
}

impl Account {
    pub fn parent(&self) -> Option<AccountId> {
        self.parent
    }

    pub fn limits(&self) -> ResourceLimits {
        self.limits
    }

    pub fn compile_limits(&self) -> CompileLimits {
        self.compile_limits
    }

    pub fn work_used(&self) -> u64 {
        self.work_used
    }

    pub fn live_heap_bytes(&self) -> u64 {
        self.live_heap_bytes
    }

    pub fn allocation_bytes(&self) -> u64 {
        self.allocation_bytes
    }

    pub fn heap_objects(&self) -> u64 {
        self.heap_objects
    }

    pub fn output_octets_used(&self) -> u64 {
        self.output_octets
    }

    pub fn nesting_level(&self) -> u32 {
        self.nesting_level
    }

    pub fn live_descendants(&self) -> u64 {
        self.live_descendants
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    fn observation_copy(&self) -> Self {
        let mut account = self.clone();
        account.limits = ResourceLimits::default();
        account.work_used = 0;
        account.live_heap_bytes = 0;
        account.allocation_bytes = 0;
        account.heap_objects = 0;
        account.output_octets = 0;
        account.live_descendants = 0;
        account
    }
}

#[derive(Debug, Default)]
struct ObservationBudget {
    accounts: HashMap<AccountId, Account>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRoute {
    pub(crate) accounts: Vec<AccountId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocationReceipt {
    pub(crate) route: AccountRoute,
    pub(crate) bytes: u64,
    pub(crate) objects: u64,
}

#[derive(Debug)]
pub struct Ledger {
    accounts: Vec<Account>,
    next_code_identity: u64,
    next_host_call: u64,
    pending_retirements: Vec<AccountId>,
    observation: Option<ObservationBudget>,
}

impl Ledger {
    pub fn new(limits: ResourceLimits) -> Self {
        Self {
            accounts: vec![Account {
                parent: None,
                limits,
                compile_limits: CompileLimits::default(),
                work_used: 0,
                live_heap_bytes: 0,
                allocation_bytes: 0,
                heap_objects: 0,
                output_octets: 0,
                nesting_level: 0,
                live_descendants: 0,
                live: true,
            }],
            next_code_identity: 0,
            next_host_call: 0,
            pending_retirements: Vec::new(),
            observation: None,
        }
    }

    pub fn root(&self) -> AccountId {
        0
    }

    fn allocate_code_identity(&mut self) -> CodeIdentity {
        let identity = CodeIdentity(self.next_code_identity);
        self.next_code_identity += 1;
        identity
    }

    fn allocate_host_call(&mut self) -> u64 {
        let id = self.next_host_call;
        self.next_host_call += 1;
        id
    }

    pub fn create_child(
        &mut self,
        parent: AccountId,
        limits: ResourceLimits,
    ) -> Result<AccountId, Error> {
        let parent_level = self.account(parent)?.nesting_level;
        let child_level = parent_level.checked_add(1).ok_or_else(|| {
            Error::resource(
                ResourceKind::NestingDepth,
                parent,
                "VM nesting depth overflow",
            )
        })?;
        let mut current = Some(parent);
        while let Some(id) = current {
            let account = self.account(id)?;
            let relative_depth = child_level - account.nesting_level;
            if relative_depth > account.limits.max_nesting_depth {
                return Err(Error::resource(
                    ResourceKind::NestingDepth,
                    id,
                    "VM nesting depth limit exceeded",
                ));
            }
            if account.live_descendants == account.limits.max_live_descendants {
                return Err(Error::resource(
                    ResourceKind::LiveDescendants,
                    id,
                    "live descendant limit exceeded",
                ));
            }
            current = account.parent;
        }
        let compile_limits = self.account(parent)?.compile_limits();
        let id = self.accounts.len();
        self.accounts.try_reserve(1).map_err(|_| {
            Error::resource(
                ResourceKind::HeapObjects,
                parent,
                "account allocation failed",
            )
        })?;
        self.accounts.push(Account {
            parent: Some(parent),
            limits,
            compile_limits,
            work_used: 0,
            live_heap_bytes: 0,
            allocation_bytes: 0,
            heap_objects: 0,
            output_octets: 0,
            nesting_level: child_level,
            live_descendants: 0,
            live: true,
        });
        let mut current = Some(parent);
        while let Some(id) = current {
            let account = &mut self.accounts[id];
            account.live_descendants += 1;
            current = account.parent;
        }
        Ok(id)
    }

    pub fn retire_account(&mut self, id: AccountId) -> Result<(), Error> {
        let account = self.account(id)?;
        if !account.live {
            return Ok(());
        }
        if account.live_heap_bytes != 0
            || account.heap_objects != 0
            || account.live_descendants != 0
        {
            return Err(Error::internal("retiring an account with live resources"));
        }
        let parent = account.parent;
        self.accounts[id].live = false;
        let mut current = parent;
        while let Some(id) = current {
            let account = &mut self.accounts[id];
            account.live_descendants -= 1;
            current = account.parent;
        }
        Ok(())
    }

    fn defer_retirement(&mut self, id: AccountId) {
        if !self.pending_retirements.contains(&id) {
            self.pending_retirements.push(id);
        }
    }

    pub(crate) fn process_pending_retirements(&mut self) {
        loop {
            let mut pending = std::mem::take(&mut self.pending_retirements);
            let before = pending.len();
            pending.retain(|&id| {
                let account = &self.accounts[id];
                if !account.live {
                    return false;
                }
                if account.live_heap_bytes == 0
                    && account.heap_objects == 0
                    && account.live_descendants == 0
                {
                    self.retire_account(id).is_ok()
                } else {
                    true
                }
            });
            let progressed = pending.len() != before;
            self.pending_retirements = pending;
            if !progressed {
                break;
            }
        }
    }

    pub fn account(&self, id: AccountId) -> Result<&Account, Error> {
        self.accounts
            .get(id)
            .ok_or_else(|| Error::internal("account does not exist"))
    }

    pub(crate) fn controls_account(
        &self,
        root: AccountId,
        account: AccountId,
    ) -> Result<bool, Error> {
        let mut current = Some(account);
        while let Some(id) = current {
            if id == root {
                return Ok(true);
            }
            current = self.account(id)?.parent;
        }
        Ok(false)
    }

    pub(crate) fn account_count(&self) -> usize {
        self.accounts.len()
    }

    pub(crate) fn set_limits(&mut self, id: AccountId, limits: ResourceLimits) {
        self.accounts[id].limits = limits;
    }

    pub(crate) fn set_compile_limits(&mut self, id: AccountId, limits: CompileLimits) {
        self.accounts[id].compile_limits = limits;
    }

    #[cfg(test)]
    pub(crate) fn set_limits_for_test(&mut self, id: AccountId, limits: ResourceLimits) {
        self.set_limits(id, limits);
    }

    pub fn route(&self, seeds: &[AccountId]) -> Result<AccountRoute, Error> {
        if seeds.is_empty() {
            return Err(Error::internal("an account route requires an account"));
        }
        let mut accounts = Vec::new();
        for &seed in seeds {
            let mut current = Some(seed);
            while let Some(id) = current {
                let account = self.account(id)?;
                if !accounts.contains(&id) {
                    accounts
                        .try_reserve(1)
                        .map_err(|_| Error::internal("account route allocation failed"))?;
                    accounts.push(id);
                }
                current = account.parent;
            }
        }
        Ok(AccountRoute { accounts })
    }

    fn check(account: &Account, charge: Charge) -> Result<(), Error> {
        let work = account
            .work_used
            .checked_add(charge.work)
            .ok_or_else(|| Error::resource(ResourceKind::Work, 0, "work accounting overflow"))?;
        let live = account
            .live_heap_bytes
            .checked_add(charge.live_bytes)
            .ok_or_else(|| {
                Error::resource(
                    ResourceKind::LiveHeapBytes,
                    0,
                    "live heap accounting overflow",
                )
            })?;
        let allocated = account
            .allocation_bytes
            .checked_add(charge.allocation_bytes)
            .ok_or_else(|| {
                Error::resource(
                    ResourceKind::AllocationBytes,
                    0,
                    "allocation accounting overflow",
                )
            })?;
        let objects = account
            .heap_objects
            .checked_add(charge.objects)
            .ok_or_else(|| {
                Error::resource(ResourceKind::HeapObjects, 0, "object accounting overflow")
            })?;
        let output = account
            .output_octets
            .checked_add(charge.output_octets)
            .ok_or_else(|| {
                Error::resource(ResourceKind::OutputOctets, 0, "output accounting overflow")
            })?;
        if account.limits.max_work.is_some_and(|limit| work > limit) {
            return Err(Error::resource(
                ResourceKind::Work,
                0,
                "work limit exceeded",
            ));
        }
        if live > account.limits.max_live_heap_bytes {
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                0,
                "live heap limit exceeded",
            ));
        }
        if account
            .limits
            .max_allocation_bytes
            .is_some_and(|limit| allocated > limit)
        {
            return Err(Error::resource(
                ResourceKind::AllocationBytes,
                0,
                "allocation limit exceeded",
            ));
        }
        if objects > account.limits.max_heap_objects {
            return Err(Error::resource(
                ResourceKind::HeapObjects,
                0,
                "heap object limit exceeded",
            ));
        }
        if account
            .limits
            .max_output_octets
            .is_some_and(|limit| output > limit)
        {
            return Err(Error::resource(
                ResourceKind::OutputOctets,
                0,
                "output limit exceeded",
            ));
        }
        Ok(())
    }

    fn commit(account: &mut Account, charge: Charge) {
        account.work_used += charge.work;
        account.live_heap_bytes += charge.live_bytes;
        account.allocation_bytes += charge.allocation_bytes;
        account.heap_objects += charge.objects;
        account.output_octets += charge.output_octets;
    }

    pub(crate) fn begin_observation(&mut self) -> Result<(), Error> {
        if self.observation.is_some() {
            return Err(Error::internal("observation budget is already active"));
        }
        self.observation = Some(ObservationBudget::default());
        Ok(())
    }

    pub(crate) fn end_observation(&mut self) {
        self.observation = None;
    }

    pub fn charge(&mut self, route: &AccountRoute, charge: Charge) -> Result<(), Error> {
        if self.observation.is_some() {
            for &id in &route.accounts {
                if !self
                    .observation
                    .as_ref()
                    .is_some_and(|budget| budget.accounts.contains_key(&id))
                {
                    let account = self.account(id)?.observation_copy();
                    if let Some(budget) = &mut self.observation {
                        budget.accounts.insert(id, account);
                    }
                }
                let budget = self
                    .observation
                    .as_mut()
                    .ok_or_else(|| Error::internal("observation budget is missing"))?;
                let account = budget
                    .accounts
                    .get(&id)
                    .ok_or_else(|| Error::internal("observation account is missing"))?;
                if let Err(mut error) = Self::check(account, charge) {
                    error.account = Some(id);
                    return Err(error);
                }
            }
            let budget = self
                .observation
                .as_mut()
                .ok_or_else(|| Error::internal("observation budget is missing"))?;
            for &id in &route.accounts {
                let account = budget
                    .accounts
                    .get_mut(&id)
                    .ok_or_else(|| Error::internal("observation account is missing"))?;
                Self::commit(account, charge);
            }
            return Ok(());
        }
        for &id in &route.accounts {
            let account = self.account(id)?;
            if let Err(mut error) = Self::check(account, charge) {
                error.account = Some(id);
                return Err(error);
            }
        }
        for &id in &route.accounts {
            Self::commit(
                self.accounts
                    .get_mut(id)
                    .ok_or_else(|| Error::internal("account does not exist"))?,
                charge,
            );
        }
        Ok(())
    }

    fn rollback(&mut self, route: &AccountRoute, charge: Charge) {
        if let Some(budget) = &mut self.observation {
            for &id in &route.accounts {
                if let Some(account) = budget.accounts.get_mut(&id) {
                    account.work_used -= charge.work;
                    account.live_heap_bytes -= charge.live_bytes;
                    account.allocation_bytes -= charge.allocation_bytes;
                    account.heap_objects -= charge.objects;
                    account.output_octets -= charge.output_octets;
                }
            }
            return;
        }
        for &id in &route.accounts {
            let account = &mut self.accounts[id];
            account.work_used -= charge.work;
            account.live_heap_bytes -= charge.live_bytes;
            account.allocation_bytes -= charge.allocation_bytes;
            account.heap_objects -= charge.objects;
            account.output_octets -= charge.output_octets;
        }
    }

    fn release(&mut self, receipt: &AllocationReceipt) {
        if let Some(budget) = &mut self.observation {
            for &id in &receipt.route.accounts {
                if let Some(account) = budget.accounts.get_mut(&id) {
                    account.live_heap_bytes -= receipt.bytes;
                    account.heap_objects -= receipt.objects;
                }
            }
            return;
        }
        for &id in &receipt.route.accounts {
            let account = &mut self.accounts[id];
            account.live_heap_bytes -= receipt.bytes;
            account.heap_objects -= receipt.objects;
        }
    }

    fn release_bytes(&mut self, route: &AccountRoute, bytes: u64) {
        if let Some(budget) = &mut self.observation {
            for &id in &route.accounts {
                if let Some(account) = budget.accounts.get_mut(&id) {
                    account.live_heap_bytes -= bytes;
                }
            }
            return;
        }
        for &id in &route.accounts {
            self.accounts[id].live_heap_bytes -= bytes;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn migrate_allocation(
        &mut self,
        old: &AllocationReceipt,
        old_retained_bytes: u64,
        old_retained_objects: u64,
        new_route: &AccountRoute,
        new_bytes: u64,
        new_objects: u64,
        allocated_bytes: u64,
    ) -> Result<(), Error> {
        if self.observation.is_some() {
            return Err(Error::internal(
                "observation cannot migrate script allocations",
            ));
        }
        let ids = old.route.accounts.iter().chain(
            new_route
                .accounts
                .iter()
                .filter(|id| !old.route.accounts.contains(id)),
        );
        for &id in ids {
            let in_old = old.route.accounts.contains(&id);
            let in_new = new_route.accounts.contains(&id);
            let mut live = 0_i128;
            let mut objects = 0_i128;
            if in_old {
                live += old_retained_bytes as i128 - old.bytes as i128;
                objects += old_retained_objects as i128 - old.objects as i128;
            }
            if in_new {
                live += new_bytes as i128;
                objects += new_objects as i128;
            }
            let account = self.account(id)?;
            let projected_live = account.live_heap_bytes as i128 + live;
            let projected_objects = account.heap_objects as i128 + objects;
            let projected_allocation =
                account.allocation_bytes as i128 + if in_new { allocated_bytes as i128 } else { 0 };
            let error = if projected_live < 0 || projected_objects < 0 {
                Some(Error::internal(
                    "account migration would make live resources negative",
                ))
            } else if projected_live > account.limits.max_live_heap_bytes as i128 {
                Some(Error::resource(
                    ResourceKind::LiveHeapBytes,
                    id,
                    "live heap limit exceeded",
                ))
            } else if projected_objects > account.limits.max_heap_objects as i128 {
                Some(Error::resource(
                    ResourceKind::HeapObjects,
                    id,
                    "heap object limit exceeded",
                ))
            } else if projected_allocation > u64::MAX as i128 {
                Some(Error::resource(
                    ResourceKind::AllocationBytes,
                    id,
                    "allocation accounting overflow",
                ))
            } else if account
                .limits
                .max_allocation_bytes
                .is_some_and(|limit| projected_allocation > limit as i128)
            {
                Some(Error::resource(
                    ResourceKind::AllocationBytes,
                    id,
                    "allocation limit exceeded",
                ))
            } else {
                None
            };
            if let Some(mut error) = error {
                error.account = Some(id);
                return Err(error);
            }
        }
        let ids = old.route.accounts.iter().chain(
            new_route
                .accounts
                .iter()
                .filter(|id| !old.route.accounts.contains(id)),
        );
        for &id in ids {
            let in_old = old.route.accounts.contains(&id);
            let in_new = new_route.accounts.contains(&id);
            let mut live = 0_i128;
            let mut objects = 0_i128;
            if in_old {
                live += old_retained_bytes as i128 - old.bytes as i128;
                objects += old_retained_objects as i128 - old.objects as i128;
            }
            if in_new {
                live += new_bytes as i128;
                objects += new_objects as i128;
            }
            let account = &mut self.accounts[id];
            account.live_heap_bytes = if live >= 0 {
                account.live_heap_bytes + live as u64
            } else {
                account.live_heap_bytes - (-live) as u64
            };
            account.heap_objects = if objects >= 0 {
                account.heap_objects + objects as u64
            } else {
                account.heap_objects - (-objects) as u64
            };
            if in_new {
                account.allocation_bytes += allocated_bytes;
            }
        }
        Ok(())
    }

    fn check_integer_bits(&self, route: &AccountRoute, bits: u32) -> Result<(), Error> {
        for &id in &route.accounts {
            if bits > self.account(id)?.limits.max_integer_bits {
                return Err(Error::resource(
                    ResourceKind::IntegerBits,
                    id,
                    "integer size limit exceeded",
                ));
            }
        }
        Ok(())
    }

    fn check_text_codepoints(&self, route: &AccountRoute, codepoints: u64) -> Result<(), Error> {
        for &id in &route.accounts {
            if codepoints > self.account(id)?.limits.max_text_codepoints {
                return Err(Error::resource(
                    ResourceKind::TextCodepoints,
                    id,
                    "text size limit exceeded",
                ));
            }
        }
        Ok(())
    }

    fn check_sequence_length(&self, route: &AccountRoute, length: u64) -> Result<(), Error> {
        for &id in &route.accounts {
            if length > self.account(id)?.limits.max_sequence_length {
                return Err(Error::resource(
                    ResourceKind::SequenceLength,
                    id,
                    "sequence length limit exceeded",
                ));
            }
        }
        Ok(())
    }
    fn check_mapping_entries(&self, route: &AccountRoute, entries: u64) -> Result<(), Error> {
        for &id in &route.accounts {
            if entries > self.account(id)?.limits.max_mapping_entries {
                return Err(Error::resource(
                    ResourceKind::MappingEntries,
                    id,
                    "mapping entry limit exceeded",
                ));
            }
        }
        Ok(())
    }
}

pub(crate) struct VmGrants {
    pub(crate) addons: crate::metered::MeteredVec<(Handle, Value)>,
    pub(crate) output_writer: Option<crate::home::OutputWriter>,
}

pub(crate) struct VmRunParts {
    pub(crate) program: ProgramId,
    pub(crate) debug_target: Handle,
    pub(crate) execution: Option<Box<crate::vm::RegisterVm>>,
    pub(crate) input: crate::input::VirtualInput,
    pub(crate) workspace: Handle,
    pub(crate) route: AccountRoute,
    pub(crate) initial_state: VmState,
    pub(crate) buffer_output: bool,
    pub(crate) addons: crate::metered::MeteredVec<(Handle, crate::value::Value)>,
    pub(crate) output_writer: Option<crate::home::OutputWriter>,
}

pub(crate) struct HomeDisposalParts {
    pub(crate) addon_values: Vec<(Handle, Value)>,
    pub(crate) output_writer: Option<crate::home::OutputWriter>,
    pub(crate) owned_functions: Vec<Handle>,
    pub(crate) owned_output: Vec<Handle>,
    pub(crate) module: crate::module::ModuleEnvironment,
    pub(crate) modules: Vec<crate::module::ModuleReference>,
    pub(crate) module_root_receipt: Option<AllocationReceipt>,
    pub(crate) input: crate::input::VirtualInput,
    pub(crate) stdout: crate::output::VirtualStdout,
    pub(crate) workspace: Option<Handle>,
    pub(crate) released_bytes: u64,
}

pub(crate) struct ModuleDisposalParts {
    pub(crate) environment: crate::module::ModuleEnvironment,
    pub(crate) program: Option<ProgramId>,
    pub(crate) parent: Option<Handle>,
    pub(crate) released_bytes: u64,
}

pub(crate) struct VmDisposalParts {
    pub(crate) addon_values: Vec<(Handle, Value)>,
    pub(crate) output_writer: Option<crate::home::OutputWriter>,
    pub(crate) program: Option<ProgramId>,
    pub(crate) execution: Option<Box<crate::vm::RegisterVm>>,
    pub(crate) input: crate::input::VirtualInput,
    pub(crate) workspace: Option<Handle>,
    pub(crate) child_account: Option<AccountId>,
    pub(crate) released_bytes: u64,
}

pub(crate) trait ScratchContext {
    fn current_account(&self) -> AccountId;
    fn work(&mut self, amount: u64) -> Result<(), Error>;
    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error>;
    fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error>;
    fn release_scratch_bytes(
        &mut self,
        receipt: &mut AllocationReceipt,
        bytes: u64,
    ) -> Result<(), Error>;
    fn release_scratch(&mut self, receipt: AllocationReceipt);
}

pub(crate) struct ScratchMeter<'a> {
    ledger: &'a mut Ledger,
    route: AccountRoute,
}

impl<'a> ScratchMeter<'a> {
    pub(crate) fn new(ledger: &'a mut Ledger, route: AccountRoute) -> Self {
        Self { ledger, route }
    }
}

impl ScratchContext for ScratchMeter<'_> {
    fn current_account(&self) -> AccountId {
        self.route.accounts[0]
    }

    fn work(&mut self, amount: u64) -> Result<(), Error> {
        self.ledger.charge(&self.route, Charge::work(amount))
    }

    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        self.ledger
            .charge(&self.route, Charge::allocation(bytes, 0))?;
        Ok(AllocationReceipt {
            route: self.route.clone(),
            bytes,
            objects: 0,
        })
    }

    fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error> {
        let bytes = receipt
            .bytes
            .checked_add(additional)
            .ok_or_else(|| Error::internal("scratch allocation size overflow"))?;
        self.ledger
            .charge(&receipt.route, Charge::allocation(additional, 0))?;
        receipt.bytes = bytes;
        Ok(())
    }

    fn release_scratch_bytes(
        &mut self,
        receipt: &mut AllocationReceipt,
        bytes: u64,
    ) -> Result<(), Error> {
        receipt.bytes = receipt.bytes.checked_sub(bytes).ok_or_else(|| {
            Error::internal("scratch receipt is smaller than the released allocation")
        })?;
        self.ledger.release_bytes(&receipt.route, bytes);
        Ok(())
    }

    fn release_scratch(&mut self, receipt: AllocationReceipt) {
        self.ledger.release(&receipt);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisposalMode {
    Immediate,
    Deferred,
    Sweep,
}

pub struct Meter<'a> {
    pub(crate) ledger: &'a mut Ledger,
    pub(crate) heap: &'a mut Heap,
    pub(crate) programs: &'a mut ProgramStore,
    pub(crate) debug: &'a mut DebugRegistry,
    pub(crate) route: AccountRoute,
    pub(crate) deferred: Option<&'a mut DisposalQueue>,
    pub(crate) workspace_owner: Option<AccountId>,
    pub(crate) rooted_disposal: bool,
    pub(crate) disposal_mode: DisposalMode,
    disposal_reason: StateReason,
    vm_drive_active: bool,
    vm_delegate: Option<Handle>,
}

impl<'a> Meter<'a> {
    pub(crate) fn new(
        ledger: &'a mut Ledger,
        heap: &'a mut Heap,
        programs: &'a mut ProgramStore,
        debug: &'a mut DebugRegistry,
        route: AccountRoute,
        rooted_disposal: bool,
    ) -> Self {
        Self {
            ledger,
            heap,
            programs,
            debug,
            route,
            deferred: None,
            workspace_owner: None,
            rooted_disposal,
            disposal_mode: DisposalMode::Immediate,
            disposal_reason: StateReason::Gc,
            vm_drive_active: false,
            vm_delegate: None,
        }
    }

    pub(crate) fn reborrow_deferred<'b>(
        &'b mut self,
        deferred: &'b mut DisposalQueue,
    ) -> Meter<'b> {
        Meter {
            ledger: self.ledger,
            heap: self.heap,
            programs: self.programs,
            debug: self.debug,
            route: self.route.clone(),
            deferred: Some(deferred),
            workspace_owner: None,
            rooted_disposal: self.rooted_disposal,
            disposal_mode: self.disposal_mode,
            disposal_reason: self.disposal_reason,
            vm_drive_active: false,
            vm_delegate: None,
        }
    }

    pub(crate) fn current_account(&self) -> AccountId {
        self.route.accounts[0]
    }

    pub(crate) fn vm_drive_active(&self) -> bool {
        self.vm_drive_active
    }

    pub(crate) fn enter_vm_drive(&mut self) {
        self.vm_drive_active = true;
    }

    pub(crate) fn exit_vm_drive(&mut self) {
        self.vm_drive_active = false;
        self.vm_delegate = None;
    }

    pub(crate) fn delegate_vm(&mut self, target: Handle) -> Result<(), Error> {
        if !self.vm_drive_active || self.vm_delegate.is_some() {
            return Err(Error::internal("VM delegation state is invalid"));
        }
        self.vm_delegate = Some(target);
        Ok(())
    }

    pub(crate) fn vm_delegate(&self) -> Option<Handle> {
        self.vm_delegate
    }

    pub(crate) fn take_vm_delegate(&mut self) -> Option<Handle> {
        self.vm_delegate.take()
    }

    pub(crate) fn reborrow(&mut self) -> Meter<'_> {
        debug_assert!(self.deferred.is_none());
        let mut meter = Meter::new(
            &mut *self.ledger,
            &mut *self.heap,
            &mut *self.programs,
            &mut *self.debug,
            self.route.clone(),
            self.rooted_disposal,
        );
        meter.disposal_reason = self.disposal_reason;
        meter.disposal_mode = self.disposal_mode;
        meter
    }

    pub(crate) fn set_disposal_reason(&mut self, reason: StateReason) {
        self.disposal_reason = reason;
    }

    pub(crate) fn insert_program(
        &mut self,
        program: crate::compiler::CompiledProgram,
    ) -> ProgramId {
        self.programs.insert(program)
    }

    pub(crate) fn take_program(
        &mut self,
        id: ProgramId,
    ) -> Result<Box<crate::compiler::CompiledProgram>, Error> {
        self.programs.take(id)
    }

    pub(crate) fn restore_program(&mut self, program: Box<crate::compiler::CompiledProgram>) {
        self.programs.restore(program);
    }

    pub(crate) fn with_program<T>(
        &mut self,
        id: ProgramId,
        operation: impl FnOnce(&crate::compiler::CompiledProgram, &mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let program = self.take_program(id)?;
        let result = operation(&program, self);
        self.restore_program(program);
        result
    }

    pub(crate) fn with_program_mut<T>(
        &mut self,
        id: ProgramId,
        operation: impl FnOnce(&mut crate::compiler::CompiledProgram, &mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut program = self.take_program(id)?;
        let result = operation(&mut program, self);
        self.restore_program(program);
        result
    }

    pub(crate) fn dispose_program(&mut self, mut id: ProgramId) -> Result<(), Error> {
        loop {
            let program = self.take_program(id)?;
            let history = program.history_id();
            program.dispose_owned(self)?;
            let Some(history) = history else {
                return Ok(());
            };
            id = history;
        }
    }

    pub(crate) fn swap_route(&mut self, route: &mut AccountRoute) {
        std::mem::swap(&mut self.route, route);
    }

    pub(crate) fn causal_route_with(&self, account: AccountId) -> Result<AccountRoute, Error> {
        let mut seeds = self.route.accounts.clone();
        seeds.push(account);
        self.ledger.route(&seeds)
    }

    fn compile_limits_for_route(&self, route: &AccountRoute) -> Result<CompileLimits, Error> {
        let first = route
            .accounts
            .first()
            .ok_or_else(|| Error::internal("compile policy route is empty"))?;
        let mut limits = self.ledger.account(*first)?.compile_limits();
        for account in route.accounts.iter().skip(1) {
            limits.tighten(&self.ledger.account(*account)?.compile_limits());
        }
        Ok(limits)
    }

    pub(crate) fn effective_compile_limits(&self) -> Result<CompileLimits, Error> {
        self.compile_limits_for_route(&self.route)
    }

    pub(crate) fn effective_compile_limits_for(
        &self,
        target: Handle,
    ) -> Result<CompileLimits, Error> {
        let route = self.vm_operation_route(target)?;
        self.compile_limits_for_route(&route)
    }

    pub(crate) fn nested_vm_limits(&self) -> Result<ResourceLimits, Error> {
        let first = self
            .route
            .accounts
            .first()
            .ok_or_else(|| Error::internal("nested VM route is empty"))?;
        let mut limits = self.ledger.account(*first)?.limits();
        for account in self.route.accounts.iter().skip(1) {
            limits.tighten_execution(&self.ledger.account(*account)?.limits());
        }
        Ok(limits)
    }

    pub(crate) fn create_nested_target(
        &mut self,
        limits: ResourceLimits,
    ) -> Result<(AccountId, AccountRoute), Error> {
        let parent = self
            .route
            .accounts
            .first()
            .copied()
            .ok_or_else(|| Error::internal("nested VM caller is missing"))?;
        let compile_limits = self.effective_compile_limits()?;
        let child = self.ledger.create_child(parent, limits)?;
        self.ledger.set_compile_limits(child, compile_limits);
        let route = self.ledger.route(&[child])?;
        Ok((child, route))
    }

    pub(crate) fn retire_nested_target(&mut self, account: AccountId) -> Result<(), Error> {
        self.ledger.retire_account(account)
    }

    pub(crate) fn defer_nested_retirement(&mut self, account: AccountId) {
        self.ledger.defer_retirement(account);
    }

    pub(crate) fn process_pending_retirements(&mut self) {
        self.ledger.process_pending_retirements();
    }

    pub(crate) fn next_code_identity(&mut self) -> CodeIdentity {
        self.ledger.allocate_code_identity()
    }

    pub(crate) fn next_host_call_id(&mut self) -> u64 {
        self.ledger.allocate_host_call()
    }

    pub fn work(&mut self, amount: u64) -> Result<(), Error> {
        self.ledger.charge(&self.route, Charge::work(amount))
    }

    pub fn write_stdout(&mut self, stdout: &mut VirtualStdout, byte: u8) -> Result<(), Error> {
        self.ledger.charge(&self.route, Charge::stdout_byte())?;
        stdout.write_byte(byte);
        Ok(())
    }

    pub fn write_render_byte(&mut self, output: Handle, byte: u8) -> Result<(), Error> {
        let string = self.heap.string(output)?;
        if byte & 0xc0 != 0x80 {
            self.check_text_codepoints(
                string
                    .len()
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("rendered text length overflow"))?,
            )?;
        }
        if string.bytes.len() == string.bytes.capacity() {
            let old_capacity = string.bytes.capacity();
            let requested = Charge::allocation(64, 0);
            self.ledger.charge(&self.route, requested)?;
            let (string, receipt) = self.heap.string_with_receipt_mut(output)?;
            if string.bytes.try_reserve_exact(64).is_err() {
                self.ledger.rollback(&self.route, requested);
                return Err(Error::resource(
                    ResourceKind::LiveHeapBytes,
                    self.route.accounts[0],
                    "rendered text allocation failed",
                ));
            }
            let actual_bytes = (string.bytes.capacity() - old_capacity) as u64;
            if actual_bytes > 64 {
                let extra = Charge::allocation(actual_bytes - 64, 0);
                if let Err(error) = self.ledger.charge(&self.route, extra) {
                    string.bytes.shrink_to(old_capacity);
                    self.ledger.rollback(&self.route, requested);
                    return Err(error);
                }
            }
            receipt.bytes += actual_bytes;
        }
        self.work(1)?;
        let string = self.heap.string_mut(output)?;
        if byte & 0xc0 != 0x80 {
            string.codepoints += 1;
        }
        string.bytes.push(byte);
        Ok(())
    }

    pub fn check_integer_bits(&self, bits: u32) -> Result<(), Error> {
        self.check_integer_bits_for(&self.route, bits)
    }

    pub fn check_integer_bits_for(&self, route: &AccountRoute, bits: u32) -> Result<(), Error> {
        self.ledger.check_integer_bits(route, bits)
    }

    pub fn check_text_codepoints(&self, codepoints: u64) -> Result<(), Error> {
        self.check_text_codepoints_for(&self.route, codepoints)
    }

    pub fn check_text_codepoints_for(
        &self,
        route: &AccountRoute,
        codepoints: u64,
    ) -> Result<(), Error> {
        self.ledger.check_text_codepoints(route, codepoints)
    }

    pub fn check_sequence_length(&self, length: u64) -> Result<(), Error> {
        self.ledger.check_sequence_length(&self.route, length)
    }

    pub fn check_frames(&self, depth: u32) -> Result<(), Error> {
        for &id in &self.route.accounts {
            if depth > self.ledger.account(id)?.limits.max_frames {
                return Err(Error::resource(
                    ResourceKind::Frames,
                    id,
                    "call depth limit exceeded",
                ));
            }
        }
        Ok(())
    }

    pub fn check_mapping_entries(&self, entries: u64) -> Result<(), Error> {
        self.ledger.check_mapping_entries(&self.route, entries)
    }

    pub fn check_sequence_repeat(&self, length: u64, count: &BigInt) -> Result<(), Error> {
        if length == 0 || count.is_zero() || count.negative {
            return Ok(());
        }
        for &id in &self.route.accounts {
            let maximum = self.ledger.account(id)?.limits.max_sequence_length / length;
            if count.bit_length() > 64
                || (count.limbs.first().copied().unwrap_or(0) as u64
                    | ((count.limbs.get(1).copied().unwrap_or(0) as u64) << 32))
                    > maximum
            {
                return Err(Error::resource(
                    ResourceKind::SequenceLength,
                    id,
                    "sequence length limit exceeded",
                ));
            }
        }
        Ok(())
    }

    pub fn account_limits(&self, id: AccountId) -> Result<ResourceLimits, Error> {
        Ok(self.ledger.account(id)?.limits())
    }

    pub fn account_work(&self, id: AccountId) -> Result<u64, Error> {
        Ok(self.ledger.account(id)?.work_used)
    }

    pub fn account_output_octets(&self, id: AccountId) -> Result<u64, Error> {
        Ok(self.ledger.account(id)?.output_octets)
    }

    pub fn account_live_descendants(&self, id: AccountId) -> Result<u64, Error> {
        Ok(self.ledger.account(id)?.live_descendants)
    }

    pub fn allocate_bigint(&mut self, capacity: usize) -> Result<Handle, Error> {
        let capacity_bytes = u64::try_from(capacity)
            .ok()
            .and_then(|value| value.checked_mul(4))
            .ok_or_else(|| Error::internal("bigint capacity overflow"))?;
        let requested_bytes = BIGINT_OVERHEAD_BYTES
            .checked_add(capacity_bytes)
            .ok_or_else(|| Error::internal("bigint size overflow"))?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;

        let mut bigint = BigInt::default();
        if bigint.limbs.try_reserve_exact(capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "bigint allocation could not be reserved",
            ));
        }
        let actual_bytes = BIGINT_OVERHEAD_BYTES + (bigint.limbs.capacity() as u64) * 4;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::BigInt(bigint), receipt))
    }

    pub fn allocate_string(&mut self, capacity: usize) -> Result<Handle, Error> {
        let capacity_bytes =
            u64::try_from(capacity).map_err(|_| Error::internal("string capacity overflow"))?;
        let requested_bytes = STRING_OVERHEAD_BYTES
            .checked_add(capacity_bytes)
            .ok_or_else(|| Error::internal("string size overflow"))?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;

        let mut string = StringValue::default();
        if string.bytes.try_reserve_exact(capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "string allocation could not be reserved",
            ));
        }
        let actual_bytes = STRING_OVERHEAD_BYTES + string.bytes.capacity() as u64;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::String(string), receipt))
    }

    pub fn allocate_sequence(
        &mut self,
        kind: SequenceKind,
        capacity: usize,
    ) -> Result<Handle, Error> {
        self.check_sequence_length(capacity as u64)?;
        let payload = u64::try_from(capacity)
            .ok()
            .and_then(|value| value.checked_mul(size_of::<Value>() as u64))
            .ok_or_else(|| Error::internal("sequence capacity overflow"))?;
        let requested_bytes = SEQUENCE_OVERHEAD_BYTES
            .checked_add(payload)
            .ok_or_else(|| Error::internal("sequence size overflow"))?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut sequence = SequenceValue {
            kind,
            elements: Vec::new(),
            hashable: kind == SequenceKind::Tuple,
        };
        if sequence.elements.try_reserve_exact(capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "sequence allocation could not be reserved",
            ));
        }
        let actual_bytes = SEQUENCE_OVERHEAD_BYTES
            + sequence.elements.capacity() as u64 * size_of::<Value>() as u64;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::Sequence(sequence), receipt))
    }

    pub(crate) fn reserve_sequence_growth(
        &mut self,
        capacity: usize,
    ) -> Result<(Vec<Value>, AllocationReceipt), Error> {
        let requested_bytes = SEQUENCE_OVERHEAD_BYTES
            .checked_add(
                (capacity as u64)
                    .checked_mul(size_of::<Value>() as u64)
                    .ok_or_else(|| Error::internal("sequence growth size overflow"))?,
            )
            .ok_or_else(|| Error::internal("sequence growth size overflow"))?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut elements = Vec::new();
        if elements.try_reserve_exact(capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "sequence growth allocation could not be reserved",
            ));
        }
        let actual_bytes = SEQUENCE_OVERHEAD_BYTES
            .checked_add(elements.capacity() as u64 * size_of::<Value>() as u64)
            .ok_or_else(|| Error::internal("sequence growth size overflow"))?;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        Ok((
            elements,
            AllocationReceipt {
                route: self.route.clone(),
                bytes: actual_bytes,
                objects: 1,
            },
        ))
    }

    pub(crate) fn commit_sequence_replacement(
        &mut self,
        handle: Handle,
        replacement: Vec<Value>,
        replacement_receipt: AllocationReceipt,
    ) -> Result<(), Error> {
        let old_receipt = match self.heap.sequence_with_receipt_mut(handle) {
            Ok((sequence, receipt)) => {
                let old_receipt = receipt.clone();
                *receipt = replacement_receipt;
                sequence.elements = replacement;
                old_receipt
            }
            Err(error) => {
                self.ledger.rollback(
                    &replacement_receipt.route,
                    Charge::allocation(replacement_receipt.bytes, replacement_receipt.objects),
                );
                return Err(error);
            }
        };
        self.ledger.release(&old_receipt);
        Ok(())
    }

    pub(crate) fn commit_sequence_append(
        &mut self,
        handle: Handle,
        value: Value,
        growth: Option<(Vec<Value>, AllocationReceipt)>,
    ) -> Result<(), Error> {
        let Some((replacement, growth_receipt)) = growth else {
            self.heap.sequence_mut(handle)?.elements.push(value);
            return Ok(());
        };
        self.commit_sequence_replacement(handle, replacement, growth_receipt)?;
        self.heap.sequence_mut(handle)?.elements.push(value);
        Ok(())
    }

    pub fn allocate_dict(
        &mut self,
        entry_capacity: usize,
        table_capacity: usize,
    ) -> Result<Handle, Error> {
        let requested_bytes = dict_allocation_size(entry_capacity, table_capacity)?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut dict = DictValue {
            entries: Vec::new(),
            table: Vec::new(),
            migration: None,
        };
        if dict.entries.try_reserve_exact(entry_capacity).is_err()
            || dict.table.try_reserve_exact(table_capacity).is_err()
        {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "dict allocation could not be reserved",
            ));
        }
        let actual_bytes = dict_allocation_size(dict.entries.capacity(), dict.table.capacity())?;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::Dict(dict), receipt))
    }

    pub(crate) fn allocate_function(
        &mut self,
        home: CodeIdentity,
        home_ref: HomeReference,
        definition: u32,
        default_capacity: usize,
        capture_capacity: usize,
        contract_capacity: usize,
    ) -> Result<Handle, Error> {
        let payload = (default_capacity as u64)
            .checked_mul(size_of::<Value>() as u64)
            .and_then(|bytes| {
                (capture_capacity as u64)
                    .checked_mul(size_of::<Handle>() as u64)
                    .and_then(|captures| bytes.checked_add(captures))
                    .and_then(|bytes| {
                        (contract_capacity as u64)
                            .checked_mul(size_of::<Option<crate::value::Contract>>() as u64)
                            .and_then(|contracts| bytes.checked_add(contracts))
                    })
            })
            .ok_or_else(|| Error::internal("function payload size overflow"))?;
        let requested_bytes = FUNCTION_OVERHEAD_BYTES
            .checked_add(payload)
            .ok_or_else(|| Error::internal("function allocation size overflow"))?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut function = FunctionValue {
            home,
            home_ref,
            host_callback: None,
            native_method: None,
            granted_name: None,
            definition,
            defaults: Vec::new(),
            captures: Vec::new(),
            parameter_contracts: Vec::new(),
            return_contract: None,
        };
        if function
            .defaults
            .try_reserve_exact(default_capacity)
            .is_err()
            || function
                .captures
                .try_reserve_exact(capture_capacity)
                .is_err()
            || function
                .parameter_contracts
                .try_reserve_exact(contract_capacity)
                .is_err()
        {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "function defaults allocation could not be reserved",
            ));
        }
        let actual_bytes = FUNCTION_OVERHEAD_BYTES
            + function.defaults.capacity() as u64 * size_of::<Value>() as u64
            + function.captures.capacity() as u64 * size_of::<Handle>() as u64
            + function.parameter_contracts.capacity() as u64
                * size_of::<Option<crate::value::Contract>>() as u64;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::Function(function), receipt))
    }

    pub(crate) fn allocate_host_function(
        &mut self,
        home_ref: HomeReference,
        callback_id: u64,
    ) -> Result<Handle, Error> {
        let home = home_ref.state.borrow().code;
        let output = self.allocate_function(home, home_ref, 0, 0, 0, 0)?;
        self.function_mut(output)?.host_callback = Some(callback_id);
        Ok(output)
    }

    pub(crate) fn allocate_native_method(
        &mut self,
        home_ref: HomeReference,
        method: crate::isa::NativeMethod,
        receiver: Value,
    ) -> Result<(Handle, Handle), Error> {
        let home = home_ref.state.borrow().code;
        let cell = self.allocate_cell(Some(receiver))?;
        let output = match self.allocate_function(home, home_ref, 0, 0, 1, 0) {
            Ok(output) => output,
            Err(error) => {
                self.release(cell)?;
                return Err(error);
            }
        };
        let function = self.function_mut(output)?;
        function.native_method = Some(method);
        function.captures.push(cell);
        Ok((output, cell))
    }

    pub(crate) fn grant_function(
        &mut self,
        source: Handle,
        name: Option<Handle>,
    ) -> Result<Handle, Error> {
        let (home, home_ref, definition, defaults, captures, contracts) = {
            let function = self.function(source)?;
            (
                function.home,
                function.home_ref.clone(),
                function.definition,
                function.defaults.len(),
                function.captures.len(),
                function.parameter_contracts.len(),
            )
        };
        let output =
            self.allocate_function(home, home_ref, definition, defaults, captures, contracts)?;
        let result = (|| {
            for index in 0..defaults {
                self.work(1)?;
                let value = self.function(source)?.defaults[index];
                self.function_mut(output)?.defaults.push(value);
            }
            for index in 0..captures {
                self.work(1)?;
                let value = self.function(source)?.captures[index];
                self.function_mut(output)?.captures.push(value);
            }
            for index in 0..contracts {
                self.work(1)?;
                let contract = self.function(source)?.parameter_contracts[index];
                self.function_mut(output)?
                    .parameter_contracts
                    .push(contract);
            }
            self.work(1)?;
            let function = self.function(source)?;
            let return_contract = function.return_contract;
            let host_callback = function.host_callback;
            let native_method = function.native_method;
            let target = self.function_mut(output)?;
            target.return_contract = return_contract;
            target.host_callback = host_callback;
            target.native_method = native_method;
            target.granted_name = name;
            Ok(())
        })();
        if let Err(error) = result {
            self.release(output)?;
            return Err(error);
        }
        Ok(output)
    }

    pub(crate) fn grant_function_for_home(
        &mut self,
        source: Handle,
        name: Option<Handle>,
        home: &HomeReference,
    ) -> Result<Handle, Error> {
        let account = home.state.borrow().account;
        let mut route = self.ledger.route(&[account])?;
        self.swap_route(&mut route);
        let result = self.grant_function(source, name);
        self.swap_route(&mut route);
        result
    }

    pub(crate) fn own_home_function(
        &mut self,
        home: &HomeReference,
        handle: Handle,
    ) -> Result<(), Error> {
        if !home.state.borrow().alive {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM home has been disposed",
            ));
        }
        let account = home.state.borrow().account;
        let mut route = self.ledger.route(&[account])?;
        self.swap_route(&mut route);
        let result = home.state.borrow_mut().owned_functions.push(handle, self);
        self.swap_route(&mut route);
        result
    }

    pub(crate) fn own_home_output_text(
        &mut self,
        home: &HomeReference,
        handle: Handle,
    ) -> Result<(), Error> {
        if !home.state.borrow().alive {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM home has been disposed",
            ));
        }
        let account = home.state.borrow().account;
        let mut target_route = self.ledger.route(&[account])?;
        self.swap_route(&mut target_route);
        let reserved = home.state.borrow_mut().owned_output.try_reserve(1, self);
        self.swap_route(&mut target_route);
        reserved?;
        let old_receipt = self.heap.string_with_receipt_mut(handle)?.1.clone();
        self.ledger.migrate_allocation(
            &old_receipt,
            0,
            0,
            &target_route,
            old_receipt.bytes,
            old_receipt.objects,
            0,
        )?;
        self.heap.string_with_receipt_mut(handle)?.1.route = target_route;
        home.state.borrow_mut().owned_output.push_reserved(handle);
        Ok(())
    }

    pub fn allocate_schema(&mut self, field_capacity: usize) -> Result<Handle, Error> {
        let payload = (field_capacity as u64)
            .checked_mul(size_of::<SchemaField>() as u64)
            .ok_or_else(|| Error::internal("schema size overflow"))?;
        let bytes = SCHEMA_OVERHEAD_BYTES + payload;
        let requested = Charge::allocation(bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut schema = SchemaValue { fields: Vec::new() };
        if schema.fields.try_reserve_exact(field_capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::internal("schema field allocation failed"));
        }
        let actual_bytes = SCHEMA_OVERHEAD_BYTES
            + schema.fields.capacity() as u64 * size_of::<SchemaField>() as u64;
        if actual_bytes > bytes {
            let extra = Charge::allocation(actual_bytes - bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::Schema(schema), receipt))
    }

    pub fn allocate_record(
        &mut self,
        schema: Handle,
        field_capacity: usize,
    ) -> Result<Handle, Error> {
        self.heap.schema(schema)?;
        let payload = (field_capacity as u64)
            .checked_mul(size_of::<Value>() as u64)
            .ok_or_else(|| Error::internal("record size overflow"))?;
        let bytes = RECORD_OVERHEAD_BYTES + payload;
        let requested = Charge::allocation(bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut record = RecordValue {
            schema,
            fields: Vec::new(),
        };
        if record.fields.try_reserve_exact(field_capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::internal("record field allocation failed"));
        }
        let actual_bytes =
            RECORD_OVERHEAD_BYTES + record.fields.capacity() as u64 * size_of::<Value>() as u64;
        if actual_bytes > bytes {
            let extra = Charge::allocation(actual_bytes - bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::Record(record), receipt))
    }

    pub fn allocate_cell(&mut self, value: Option<Value>) -> Result<Handle, Error> {
        let requested = Charge::allocation(CELL_OVERHEAD_BYTES, 1);
        self.ledger.charge(&self.route, requested)?;
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: CELL_OVERHEAD_BYTES,
            objects: 1,
        };
        Ok(self
            .heap
            .insert(index, Object::Cell(CellValue { value }), receipt))
    }

    pub fn dict(&self, handle: Handle) -> Result<&DictValue, Error> {
        self.heap.dict(handle)
    }

    pub fn cell(&self, handle: Handle) -> Result<&CellValue, Error> {
        self.heap.cell(handle)
    }

    pub fn cell_mut(&mut self, handle: Handle) -> Result<&mut CellValue, Error> {
        self.heap.cell_mut(handle)
    }

    pub fn schema(&self, handle: Handle) -> Result<&SchemaValue, Error> {
        self.heap.schema(handle)
    }

    pub fn schema_mut(&mut self, handle: Handle) -> Result<&mut SchemaValue, Error> {
        self.heap.schema_mut(handle)
    }

    pub fn record(&self, handle: Handle) -> Result<&RecordValue, Error> {
        self.heap.record(handle)
    }

    pub fn record_mut(&mut self, handle: Handle) -> Result<&mut RecordValue, Error> {
        self.heap.record_mut(handle)
    }

    pub fn function(&self, handle: Handle) -> Result<&FunctionValue, Error> {
        self.heap.function(handle)
    }

    pub fn function_mut(&mut self, handle: Handle) -> Result<&mut FunctionValue, Error> {
        self.heap.function_mut(handle)
    }

    pub fn dict_mut(&mut self, handle: Handle) -> Result<&mut DictValue, Error> {
        self.heap.dict_mut(handle)
    }

    pub(crate) fn reserve_dict_entries(
        &mut self,
        handle: Handle,
        required: usize,
    ) -> Result<(), Error> {
        let (old_capacity, table_capacity, migration_capacity) = {
            let dict = self.heap.dict(handle)?;
            (
                dict.entries.capacity(),
                dict.table.capacity(),
                dict.migration
                    .as_ref()
                    .map_or(0, |migration| migration.table.capacity()),
            )
        };
        if old_capacity >= required {
            return Ok(());
        }
        let requested_bytes =
            dict_allocation_with_migration(required, table_capacity, migration_capacity)?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let (dict, receipt) = match self.heap.dict_with_receipt_mut(handle) {
            Ok(parts) => parts,
            Err(error) => {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        };
        if dict
            .entries
            .try_reserve_exact(required - dict.entries.len())
            .is_err()
        {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "dict entry allocation could not be reserved",
            ));
        }
        let actual_bytes = match dict_allocation_with_migration(
            dict.entries.capacity(),
            dict.table.capacity(),
            dict.migration
                .as_ref()
                .map_or(0, |migration| migration.table.capacity()),
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                dict.entries.shrink_to(old_capacity);
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        };
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                dict.entries.shrink_to(old_capacity);
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let old_receipt = receipt.clone();
        *receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        self.ledger.release(&old_receipt);
        Ok(())
    }

    pub(crate) fn begin_dict_resize(
        &mut self,
        handle: Handle,
        table_capacity: usize,
    ) -> Result<(), Error> {
        let (old_entry_capacity, old_table_capacity) = {
            let dict = self.heap.dict(handle)?;
            (dict.entries.capacity(), dict.table.capacity())
        };
        let required_entries = self
            .heap
            .dict(handle)?
            .entries
            .len()
            .checked_add(1)
            .ok_or_else(|| Error::internal("dict entry count overflow"))?;
        let new_entry_capacity = old_entry_capacity.max(required_entries);
        let requested_bytes =
            dict_allocation_with_migration(new_entry_capacity, old_table_capacity, table_capacity)?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut table = Vec::new();
        if table.try_reserve_exact(table_capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "dict migration table allocation failed",
            ));
        }
        let (dict, receipt) = match self.heap.dict_with_receipt_mut(handle) {
            Ok(parts) => parts,
            Err(error) => {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        };
        if dict.entries.capacity() < required_entries
            && dict
                .entries
                .try_reserve_exact(required_entries - dict.entries.len())
                .is_err()
        {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "dict entry allocation could not be reserved",
            ));
        }
        let actual_bytes = match dict_allocation_with_migration(
            dict.entries.capacity(),
            dict.table.capacity(),
            table.capacity(),
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                dict.entries.shrink_to(old_entry_capacity);
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        };
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                dict.entries.shrink_to(old_entry_capacity);
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let old_receipt = receipt.clone();
        *receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        dict.migration = Some(DictMigration {
            table,
            next_entry: 0,
        });
        self.ledger.release(&old_receipt);
        Ok(())
    }

    pub(crate) fn abort_dict_resize(&mut self, handle: Handle) -> Result<(), Error> {
        let (dict, receipt) = self.heap.dict_with_receipt_mut(handle)?;
        let Some(migration) = dict.migration.take() else {
            return Ok(());
        };
        let bytes = migration.table.capacity() as u64 * DICT_SLOT_BYTES;
        receipt.bytes -= bytes;
        let route = receipt.route.clone();
        self.ledger.release_bytes(&route, bytes);
        Ok(())
    }

    pub(crate) fn finish_dict_resize(&mut self, handle: Handle) -> Result<(), Error> {
        let (dict, receipt) = self.heap.dict_with_receipt_mut(handle)?;
        let migration = dict
            .migration
            .take()
            .ok_or_else(|| Error::internal("dict migration is missing"))?;
        let old = std::mem::replace(&mut dict.table, migration.table);
        let bytes = old.capacity() as u64 * DICT_SLOT_BYTES;
        receipt.bytes -= bytes;
        let route = receipt.route.clone();
        self.ledger.release_bytes(&route, bytes);
        Ok(())
    }

    pub(crate) fn commit_dict_replacement(
        &mut self,
        handle: Handle,
        entries: Vec<DictEntry>,
        table: Vec<Option<usize>>,
        replacement_receipt: AllocationReceipt,
    ) -> Result<(), Error> {
        let (dict, receipt) = self.heap.dict_with_receipt_mut(handle)?;
        let old_bytes = dict.entries.capacity() as u64 * DICT_ENTRY_BYTES
            + dict.table.capacity() as u64 * DICT_SLOT_BYTES;
        receipt.bytes = receipt.bytes - old_bytes + replacement_receipt.bytes;
        let route = receipt.route.clone();
        dict.entries = entries;
        dict.table = table;
        self.ledger.release_bytes(&route, old_bytes);
        Ok(())
    }

    fn allocate_workspace_with_attachment(
        &mut self,
        owner: AccountId,
        attachment: WorkspaceAttachment,
    ) -> Result<Handle, Error> {
        if owner != self.current_account() {
            return Err(Error::internal(
                "workspace owner must be the current account",
            ));
        }
        let requested = Charge::allocation(WORKSPACE_OVERHEAD_BYTES, 1);
        self.ledger.charge(&self.route, requested)?;
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: WORKSPACE_OVERHEAD_BYTES,
            objects: 1,
        };
        let workspace = VirtualFileSystem {
            attachment,
            ..VirtualFileSystem::default()
        };
        Ok(self.heap.insert(index, Object::Vfs(workspace), receipt))
    }

    pub fn allocate_workspace(&mut self, owner: AccountId) -> Result<Handle, Error> {
        self.allocate_workspace_with_attachment(
            owner,
            WorkspaceAttachment::Attached(WorkspaceOwner(owner)),
        )
    }

    pub fn allocate_detached_workspace(&mut self) -> Result<Handle, Error> {
        self.allocate_workspace_with_attachment(
            self.current_account(),
            WorkspaceAttachment::Detached,
        )
    }

    pub(crate) fn stage_detached_workspace(&mut self, source: Handle) -> Result<Handle, Error> {
        self.require_detached_workspace(source)?;
        let work = {
            let source_tree = self.heap.vfs(source)?;
            source_tree
                .storage_octets()
                .checked_add(source_tree.file_count() as u64)
                .and_then(|work| work.checked_add(source_tree.directory_count() as u64))
                .and_then(|work| work.checked_add(1))
                .ok_or_else(|| Error::internal("staged workspace work overflow"))?
        };
        self.work(work)?;
        let staged = self.heap.vfs(source)?.clone();
        let bytes = staged.staged_heap_bytes()?;
        let charge = Charge::allocation(bytes, 1);
        self.ledger.charge(&self.route, charge)?;
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger.rollback(&self.route, charge);
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes,
            objects: 1,
        };
        Ok(self.heap.insert(index, Object::Vfs(staged), receipt))
    }

    pub(crate) fn commit_detached_workspace(&mut self, source: Handle) -> Result<(), Error> {
        self.require_detached_workspace(source)?;
        let consumed = self.heap.vfs_with_receipt_mut(source)?.0.consume();
        drop(consumed);
        self.release(source)
    }

    pub fn require_detached_workspace(&self, handle: Handle) -> Result<(), Error> {
        if self.heap.vfs(handle)?.attachment() == WorkspaceAttachment::Detached {
            Ok(())
        } else {
            Err(Error::new(
                ErrorKind::RuntimeError,
                "VFS handle is not a valid detached workspace",
            ))
        }
    }

    pub fn workspace(&self, handle: Handle) -> Result<&VirtualFileSystem, Error> {
        self.workspace_for(
            handle,
            self.workspace_owner
                .unwrap_or_else(|| self.current_account()),
        )
    }

    pub(crate) fn workspace_for(
        &self,
        handle: Handle,
        owner: AccountId,
    ) -> Result<&VirtualFileSystem, Error> {
        let workspace = self.heap.vfs(handle)?;
        match workspace.attachment() {
            WorkspaceAttachment::Attached(WorkspaceOwner(attached))
                if attached == owner && self.route.accounts.contains(&owner) => {}
            WorkspaceAttachment::Detached => {}
            WorkspaceAttachment::Attached(_) | WorkspaceAttachment::Consumed => {
                return Err(Error::internal(
                    "workspace is not attached to the current VM",
                ));
            }
        }
        Ok(workspace)
    }

    pub fn consume_workspace_for_vm(
        &mut self,
        source: Handle,
        owner: AccountId,
    ) -> Result<Handle, Error> {
        self.require_detached_workspace(source)?;
        let mut target_route = self.ledger.route(&[owner])?;
        self.swap_route(&mut target_route);
        let result = (|| {
            let old_receipt = {
                let (workspace, receipt) = self.heap.vfs_with_receipt_mut(source)?;
                if workspace.attachment() != WorkspaceAttachment::Detached {
                    return Err(Error::new(
                        ErrorKind::RuntimeError,
                        "VFS handle is not a valid detached workspace",
                    ));
                }
                receipt.clone()
            };
            let index = self.heap.reserve_slot()?;
            if let Err(error) = self.ledger.migrate_allocation(
                &old_receipt,
                WORKSPACE_OVERHEAD_BYTES,
                1,
                &self.route,
                old_receipt.bytes,
                1,
                WORKSPACE_OVERHEAD_BYTES,
            ) {
                self.heap.cancel_reservation(index);
                return Err(error);
            }
            let mut workspace = {
                let (source, receipt) = self.heap.vfs_with_receipt_mut(source)?;
                receipt.bytes = WORKSPACE_OVERHEAD_BYTES;
                source.consume()
            };
            workspace.attachment = WorkspaceAttachment::Attached(WorkspaceOwner(owner));
            let receipt = AllocationReceipt {
                route: self.route.clone(),
                bytes: old_receipt.bytes,
                objects: 1,
            };
            Ok(self.heap.insert(index, Object::Vfs(workspace), receipt))
        })();
        self.swap_route(&mut target_route);
        result
    }

    pub fn check_workspace_growth(
        &self,
        current_files: u64,
        projected_files: u64,
        previous_file_octets: u64,
        file_octets: u64,
        current_storage: u64,
        projected_storage: u64,
    ) -> Result<(), Error> {
        let owner = self
            .workspace_owner
            .unwrap_or_else(|| self.current_account());
        let limits = self.ledger.account(owner)?.limits;
        let message =
            if projected_files > limits.max_workspace_files && projected_files > current_files {
                "workspace file count limit exceeded"
            } else if file_octets > limits.max_workspace_file_octets
                && file_octets > previous_file_octets
            {
                "workspace file size limit exceeded"
            } else if projected_storage > limits.max_workspace_octets
                && projected_storage > current_storage
            {
                "workspace storage limit exceeded"
            } else {
                return Ok(());
            };
        Err(Error::new(ErrorKind::FileLimitError, message))
    }

    pub(crate) fn reserve_workspace_file_slot(
        &mut self,
        handle: Handle,
        receipt: &mut AllocationReceipt,
    ) -> Result<usize, Error> {
        self.workspace(handle)?;
        let old_capacity = self.heap.vfs(handle)?.files.capacity();
        let requested = size_of::<WorkspaceFile>() as u64;
        self.grow_scratch(receipt, requested)?;
        let reserved = self
            .heap
            .vfs_with_receipt_mut(handle)?
            .0
            .files
            .try_reserve_exact(1);
        if reserved.is_err() {
            let error = Error::resource(
                ResourceKind::LiveHeapBytes,
                self.current_account(),
                "workspace file table allocation failed",
            );
            return with_cleanup(Err(error), self.release_scratch_bytes(receipt, requested));
        }
        let new_capacity = self.heap.vfs(handle)?.files.capacity();
        let actual = (new_capacity - old_capacity) as u64 * requested;
        if actual > requested
            && let Err(error) = self.grow_scratch(receipt, actual - requested)
        {
            self.heap
                .vfs_with_receipt_mut(handle)?
                .0
                .files
                .shrink_to(old_capacity);
            return with_cleanup(Err(error), self.release_scratch_bytes(receipt, requested));
        }
        Ok(old_capacity)
    }

    pub(crate) fn shrink_workspace_files(
        &mut self,
        handle: Handle,
        capacity: usize,
    ) -> Result<(), Error> {
        self.heap
            .vfs_with_receipt_mut(handle)?
            .0
            .files
            .shrink_to(capacity);
        Ok(())
    }

    fn adopt_workspace_allocation(
        &mut self,
        target_route: &AccountRoute,
        prepared: &AllocationReceipt,
    ) -> Result<(), Error> {
        self.ledger
            .migrate_allocation(prepared, 0, 0, target_route, prepared.bytes, 0, 0)
    }

    pub(crate) fn commit_workspace_file(
        &mut self,
        handle: Handle,
        index: Option<usize>,
        prepared: &mut Option<PreparedWorkspaceFile>,
        storage_octets: u64,
    ) -> Result<(), Error> {
        self.workspace(handle)?;
        let prepared_ref = prepared
            .as_ref()
            .ok_or_else(|| Error::internal("prepared workspace file is missing"))?;
        let (old_bytes, new_bytes, receipt_route) = {
            let (workspace, target_receipt) = self.heap.vfs_with_receipt_mut(handle)?;
            let old_bytes = index
                .map(|index| {
                    workspace
                        .files
                        .get(index)
                        .map(WorkspaceFile::heap_bytes)
                        .ok_or_else(|| Error::internal("workspace overwrite index is invalid"))
                })
                .transpose()?
                .unwrap_or(0);
            let new_bytes = target_receipt
                .bytes
                .checked_add(prepared_ref.receipt.bytes)
                .and_then(|bytes| bytes.checked_sub(old_bytes))
                .ok_or_else(|| Error::internal("workspace file receipt overflow"))?;
            (old_bytes, new_bytes, target_receipt.route.clone())
        };
        self.adopt_workspace_allocation(&receipt_route, &prepared_ref.receipt)?;
        let old = {
            let (workspace, target_receipt) = self.heap.vfs_with_receipt_mut(handle)?;
            target_receipt.bytes = new_bytes;
            let PreparedWorkspaceFile { file, .. } = prepared
                .take()
                .ok_or_else(|| Error::internal("prepared workspace file is missing"))?;
            let old = match index {
                Some(index) => Some(std::mem::replace(&mut workspace.files[index], file)),
                None => {
                    workspace.files.push(file);
                    None
                }
            };
            workspace.storage_octets = storage_octets;
            old
        };
        if old_bytes != 0 {
            self.ledger.release_bytes(&receipt_route, old_bytes);
        }
        drop(old);
        Ok(())
    }

    pub(crate) fn rename_workspace_file(
        &mut self,
        handle: Handle,
        index: usize,
        path: &mut Option<NormalizedPath>,
        storage_octets: u64,
    ) -> Result<(), Error> {
        self.workspace(handle)?;
        let new_receipt = path
            .as_ref()
            .ok_or_else(|| Error::internal("rename destination path is missing"))?
            .receipt
            .clone()
            .ok_or_else(|| Error::internal("rename destination receipt is missing"))?;
        let (route, old_path_bytes, new_bytes) = {
            let (workspace, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
            let file = workspace
                .files
                .get(index)
                .ok_or_else(|| Error::internal("workspace rename index is invalid"))?;
            let old_path_bytes = file.path.capacity() as u64;
            let new_bytes = receipt
                .bytes
                .checked_add(new_receipt.bytes)
                .and_then(|bytes| bytes.checked_sub(old_path_bytes))
                .ok_or_else(|| Error::internal("workspace rename receipt overflow"))?;
            (receipt.route.clone(), old_path_bytes, new_bytes)
        };
        self.adopt_workspace_allocation(&route, &new_receipt)?;
        let (workspace, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
        receipt.bytes = new_bytes;
        let mut path = path
            .take()
            .ok_or_else(|| Error::internal("rename destination path is missing"))?;
        let new_path = std::mem::take(&mut path.bytes);
        path.receipt.take();
        workspace.files[index].path = new_path;
        workspace.storage_octets = storage_octets;
        self.ledger.release_bytes(&route, old_path_bytes);
        Ok(())
    }

    pub(crate) fn delete_workspace_file(
        &mut self,
        handle: Handle,
        index: usize,
    ) -> Result<(), Error> {
        self.workspace(handle)?;
        let (route, bytes) = {
            let (workspace, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
            let file = workspace
                .files
                .get(index)
                .ok_or_else(|| Error::internal("workspace delete index is invalid"))?;
            let bytes = file.heap_bytes();
            let storage = file.storage_octets();
            receipt.bytes = receipt
                .bytes
                .checked_sub(bytes)
                .ok_or_else(|| Error::internal("workspace receipt is too small"))?;
            workspace.storage_octets = workspace
                .storage_octets
                .checked_sub(storage)
                .ok_or_else(|| Error::internal("workspace storage is inconsistent"))?;
            workspace.files.swap_remove(index);
            (receipt.route.clone(), bytes)
        };
        self.ledger.release_bytes(&route, bytes);
        Ok(())
    }

    pub(crate) fn reserve_workspace_directory_slot(
        &mut self,
        handle: Handle,
        receipt: &mut AllocationReceipt,
    ) -> Result<usize, Error> {
        self.workspace(handle)?;
        let old_capacity = self.heap.vfs(handle)?.directory_batches.capacity();
        let requested = size_of::<WorkspaceDirectoryBatch>() as u64;
        self.grow_scratch(receipt, requested)?;
        let reserved = self
            .heap
            .vfs_with_receipt_mut(handle)?
            .0
            .directory_batches
            .try_reserve_exact(1);
        if reserved.is_err() {
            let error = Error::resource(
                ResourceKind::LiveHeapBytes,
                self.current_account(),
                "workspace directory table allocation failed",
            );
            return with_cleanup(Err(error), self.release_scratch_bytes(receipt, requested));
        }
        let new_capacity = self.heap.vfs(handle)?.directory_batches.capacity();
        let actual = (new_capacity - old_capacity) as u64 * requested;
        if actual > requested
            && let Err(error) = self.grow_scratch(receipt, actual - requested)
        {
            self.heap
                .vfs_with_receipt_mut(handle)?
                .0
                .directory_batches
                .shrink_to(old_capacity);
            return with_cleanup(Err(error), self.release_scratch_bytes(receipt, requested));
        }
        Ok(old_capacity)
    }

    pub(crate) fn shrink_workspace_directory_batches(
        &mut self,
        handle: Handle,
        capacity: usize,
    ) -> Result<(), Error> {
        self.heap
            .vfs_with_receipt_mut(handle)?
            .0
            .directory_batches
            .shrink_to(capacity);
        Ok(())
    }

    pub(crate) fn commit_workspace_directories(
        &mut self,
        handle: Handle,
        prepared: &mut Option<PreparedWorkspaceDirectoryBatch>,
        storage_octets: u64,
    ) -> Result<(), Error> {
        self.workspace(handle)?;
        let prepared_ref = prepared
            .as_ref()
            .ok_or_else(|| Error::internal("prepared workspace directories are missing"))?;
        let (route, new_bytes) = {
            let (_, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
            let new_bytes = receipt
                .bytes
                .checked_add(prepared_ref.receipt.bytes)
                .ok_or_else(|| Error::internal("workspace directory receipt overflow"))?;
            (receipt.route.clone(), new_bytes)
        };
        self.adopt_workspace_allocation(&route, &prepared_ref.receipt)?;
        let (workspace, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
        receipt.bytes = new_bytes;
        let prepared = prepared
            .take()
            .ok_or_else(|| Error::internal("prepared workspace directories are missing"))?;
        workspace.directory_batches.push(prepared.batch);
        workspace.storage_octets = storage_octets;
        Ok(())
    }

    pub(crate) fn commit_workspace_tree(
        &mut self,
        handle: Handle,
        prepared: &mut Option<PreparedWorkspaceTree>,
    ) -> Result<(), Error> {
        self.workspace(handle)?;
        let prepared_ref = prepared
            .as_ref()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?;
        let (route, old_bytes, new_bytes) = {
            let (_, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
            let old_bytes = receipt
                .bytes
                .checked_sub(WORKSPACE_OVERHEAD_BYTES)
                .ok_or_else(|| Error::internal("workspace tree receipt is too small"))?;
            let new_bytes = WORKSPACE_OVERHEAD_BYTES
                .checked_add(prepared_ref.receipt.bytes)
                .ok_or_else(|| Error::internal("workspace tree receipt overflow"))?;
            (receipt.route.clone(), old_bytes, new_bytes)
        };
        self.adopt_workspace_allocation(&route, &prepared_ref.receipt)?;
        let (workspace, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
        receipt.bytes = new_bytes;
        let mut prepared = prepared
            .take()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?;
        std::mem::swap(&mut workspace.files, &mut prepared.files);
        std::mem::swap(
            &mut workspace.directory_batches,
            &mut prepared.directory_batches,
        );
        workspace.storage_octets = prepared.storage_octets;
        self.ledger.release_bytes(&route, old_bytes);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn seed_workspace_file(
        &mut self,
        handle: Handle,
        path: &str,
        text: &str,
    ) -> Result<(), Error> {
        let (files, storage) = {
            let workspace = self.workspace(handle)?;
            if workspace
                .files
                .iter()
                .any(|file| file.path == path.as_bytes())
            {
                return Err(Error::internal("test workspace file already exists"));
            }
            let storage = workspace
                .storage_octets
                .checked_add(WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES)
                .and_then(|value| value.checked_add(path.len() as u64))
                .and_then(|value| value.checked_add(text.len() as u64))
                .ok_or_else(|| Error::internal("test workspace storage overflow"))?;
            (workspace.files.len() as u64 + 1, storage)
        };
        self.check_workspace_growth(
            files - 1,
            files,
            0,
            text.len() as u64,
            storage - WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES - path.len() as u64 - text.len() as u64,
            storage,
        )?;
        let requested_bytes =
            size_of::<WorkspaceFile>() as u64 + path.len() as u64 + text.len() as u64;
        let requested = Charge::allocation(requested_bytes, 0);
        self.ledger.charge(&self.route, requested)?;
        let old_capacity = {
            let (workspace, _) = self.heap.vfs_with_receipt_mut(handle)?;
            workspace.files.capacity()
        };
        let mut path_bytes = Vec::new();
        let mut text_bytes = Vec::new();
        let reserved = {
            let (workspace, _) = self.heap.vfs_with_receipt_mut(handle)?;
            workspace.files.try_reserve_exact(1)
        };
        if reserved.is_err()
            || path_bytes.try_reserve_exact(path.len()).is_err()
            || text_bytes.try_reserve_exact(text.len()).is_err()
        {
            let (workspace, _) = self.heap.vfs_with_receipt_mut(handle)?;
            workspace.files.shrink_to(old_capacity);
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.current_account(),
                "test workspace file allocation failed",
            ));
        }
        path_bytes.extend_from_slice(path.as_bytes());
        text_bytes.extend_from_slice(text.as_bytes());
        let actual_bytes = {
            let (workspace, _) = self.heap.vfs_with_receipt_mut(handle)?;
            (workspace.files.capacity() - old_capacity) as u64 * size_of::<WorkspaceFile>() as u64
        } + path_bytes.capacity() as u64
            + text_bytes.capacity() as u64;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                let (workspace, _) = self.heap.vfs_with_receipt_mut(handle)?;
                workspace.files.shrink_to(old_capacity);
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let (workspace, receipt) = self.heap.vfs_with_receipt_mut(handle)?;
        receipt.bytes += actual_bytes;
        workspace.storage_octets = storage;
        workspace.files.push(WorkspaceFile {
            path: path_bytes,
            text: StringValue {
                bytes: text_bytes,
                codepoints: text.chars().count() as u64,
            },
        });
        Ok(())
    }

    pub(crate) fn allocate_home(
        &mut self,
        code: CodeIdentity,
        program: Option<ProgramId>,
        workspace: Option<Handle>,
        module_root: String,
    ) -> Result<HomeReference, Error> {
        let account = self.current_account();
        let root_receipt = self.allocate_scratch(module_root.capacity() as u64)?;
        let requested = Charge::allocation(HOME_OVERHEAD_BYTES, 1);
        if let Err(error) = self.ledger.charge(&self.route, requested) {
            self.release_scratch(root_receipt);
            return Err(error);
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger.rollback(&self.route, requested);
                self.release_scratch(root_receipt);
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: HOME_OVERHEAD_BYTES,
            objects: 1,
        };
        let state = std::rc::Rc::new(std::cell::RefCell::new(Home::new(
            account,
            code,
            program,
            workspace,
            module_root,
            Some(root_receipt),
        )));
        let handle = self.heap.insert(
            index,
            Object::Home(HomeObject::new(std::rc::Rc::clone(&state))),
            receipt,
        );
        Ok(HomeReference { handle, state })
    }

    pub(crate) fn detach_home(&mut self, handle: Handle) -> Result<HomeDisposalParts, Error> {
        let object = self.heap.remove(handle)?;
        let Object::Home(home) = object.object else {
            return Err(Error::internal("heap handle is not a home"));
        };
        self.ledger.release(&object.receipt);
        let state = home.state();
        let mut state = state.borrow_mut();
        if state.account != object.receipt.route.accounts[0] {
            return Err(Error::internal(
                "home account does not match its allocation",
            ));
        }
        if !state.alive {
            return Err(Error::internal("home is already detached"));
        }
        state.alive = false;
        state.program = None;
        let code = state.code;
        let (addon_values, addon_receipt) = std::mem::take(&mut state.addons).into_parts();
        let (owned_functions, receipt) = std::mem::take(&mut state.owned_functions).into_parts();
        let (owned_output, output_receipt) = std::mem::take(&mut state.owned_output).into_parts();
        let (modules, modules_receipt) = std::mem::take(&mut state.modules).into_parts();
        for receipt in [addon_receipt, receipt, output_receipt, modules_receipt]
            .into_iter()
            .flatten()
        {
            self.release_scratch(receipt);
        }
        Ok(HomeDisposalParts {
            addon_values,
            output_writer: state.output_writer.take(),
            owned_functions,
            owned_output,
            module: std::mem::replace(
                &mut state.module,
                crate::module::ModuleEnvironment::new(code),
            ),
            modules,
            module_root_receipt: state.module_root_receipt.take(),
            input: std::mem::take(&mut state.input),
            stdout: std::mem::take(&mut state.stdout),
            workspace: state.workspace.take(),
            released_bytes: object.receipt.bytes,
        })
    }

    pub fn allocate_module(
        &mut self,
        metadata: ModuleMetadata,
        code: CodeIdentity,
        program: Option<ProgramId>,
        parent: Option<Handle>,
        state: ModuleLoadState,
    ) -> Result<ModuleReference, Error> {
        let requested_bytes = MODULE_OVERHEAD_BYTES
            .checked_add(metadata.storage_bytes())
            .ok_or_else(|| Error::internal("module allocation size overflow"))?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: requested_bytes,
            objects: 1,
        };
        let state = std::rc::Rc::new(std::cell::RefCell::new(crate::module::ModuleObject::new(
            metadata, code, program, parent, state,
        )));
        let handle = self.heap.insert(
            index,
            Object::Module(ModuleHeapObject::new(std::rc::Rc::clone(&state))),
            receipt,
        );
        Ok(ModuleReference { handle, state })
    }

    pub fn register_module(
        &mut self,
        home_handle: Handle,
        module: ModuleReference,
    ) -> Result<(), Error> {
        let home = self.heap.home(home_handle)?.state();
        let code = module.state.borrow().code();
        let full_name = module
            .state
            .borrow()
            .metadata()
            .full_name()
            .map(str::to_owned);
        {
            let home = home.borrow();
            if home.code == code || home.module(code).is_some() {
                return Err(Error::internal("module code is already registered"));
            }
            if let Some(full_name) = &full_name
                && home.module_named(full_name).is_some()
            {
                return Err(Error::internal("module name is already registered"));
            }
        }
        home.borrow_mut().modules.push(module, self)
    }

    pub(crate) fn unregister_module(
        &mut self,
        home_handle: Handle,
        code: CodeIdentity,
    ) -> Result<ModuleDisposalParts, Error> {
        let home = self.heap.home(home_handle)?.state();
        let index = {
            let home = home.borrow();
            home.modules
                .iter()
                .position(|module| module.state.borrow().code() == code)
        };
        let Some(index) = index else {
            return Err(Error::internal("module is not registered"));
        };
        let module = home.borrow_mut().modules.remove(index);
        self.detach_module(module.handle)
    }

    pub fn module(&self, handle: Handle) -> Result<ModuleReference, Error> {
        Ok(ModuleReference {
            handle,
            state: self.heap.module(handle)?.state(),
        })
    }

    pub(crate) fn detach_module(&mut self, handle: Handle) -> Result<ModuleDisposalParts, Error> {
        let object = self.heap.remove(handle)?;
        let Object::Module(module) = object.object else {
            return Err(Error::internal("heap handle is not a module"));
        };
        self.ledger.release(&object.receipt);
        let state = module.state();
        let mut state = state.borrow_mut();
        let code = state.code();
        Ok(ModuleDisposalParts {
            environment: std::mem::replace(
                &mut state.environment,
                crate::module::ModuleEnvironment::new(code),
            ),
            program: state.program.take(),
            parent: state.parent.take(),
            released_bytes: object.receipt.bytes,
        })
    }

    pub fn allocate_vm(&mut self, source_capacity: usize) -> Result<Handle, Error> {
        let capacity = u64::try_from(source_capacity)
            .map_err(|_| Error::internal("VM source capacity overflow"))?;
        let requested_bytes = VM_OVERHEAD_BYTES
            .checked_add(capacity)
            .ok_or_else(|| Error::internal("VM object size overflow"))?;
        let requested = Charge::allocation(requested_bytes, 1);
        self.ledger.charge(&self.route, requested)?;
        let mut vm = VmObject {
            source: StringValue::default(),
            state: VmState::Allocated,
            child_account: None,
            program: None,
            execution: None,
            terminal_error: None,
            input: crate::input::VirtualInput::default(),
            workspace: None,
            buffer_output: true,
            addons: crate::metered::MeteredVec::default(),
            output_writer: None,
            stop_requested: false,
            debug_target: None,
            debug_owner: true,
        };
        if vm.source.bytes.try_reserve_exact(source_capacity).is_err() {
            self.ledger.rollback(&self.route, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                self.route.accounts[0],
                "VM source allocation could not be reserved",
            ));
        }
        let actual_bytes = VM_OVERHEAD_BYTES + vm.source.bytes.capacity() as u64;
        if actual_bytes > requested_bytes {
            let extra = Charge::allocation(actual_bytes - requested_bytes, 0);
            if let Err(error) = self.ledger.charge(&self.route, extra) {
                self.ledger.rollback(&self.route, requested);
                return Err(error);
            }
        }
        let index = match self.heap.reserve_slot() {
            Ok(index) => index,
            Err(error) => {
                self.ledger
                    .rollback(&self.route, Charge::allocation(actual_bytes, 1));
                return Err(error);
            }
        };
        let receipt = AllocationReceipt {
            route: self.route.clone(),
            bytes: actual_bytes,
            objects: 1,
        };
        let handle = self.heap.insert(index, Object::Vm(vm), receipt);
        self.heap.vm_with_receipt_mut(handle)?.0.debug_target = Some(handle);
        Ok(handle)
    }

    pub fn vm(&self, handle: Handle) -> Result<&VmObject, Error> {
        self.heap.vm(handle)
    }

    pub fn vm_register(&self, handle: Handle, name: &str) -> Result<Option<Value>, Error> {
        let vm = self.heap.vm(handle)?;
        let Some(program) = vm.program else {
            return Ok(None);
        };
        let Some(execution) = vm.execution.as_deref() else {
            return Ok(None);
        };
        Ok(execution.register(self.programs.get(program)?, name))
    }

    pub(crate) fn set_vm_buffer_output(
        &mut self,
        handle: Handle,
        buffer_output: bool,
    ) -> Result<(), Error> {
        self.heap.vm_with_receipt_mut(handle)?.0.buffer_output = buffer_output;
        Ok(())
    }

    pub(crate) fn set_vm_output_writer(
        &mut self,
        handle: Handle,
        writer: Option<crate::home::OutputWriter>,
    ) -> Result<(), Error> {
        self.heap.vm_with_receipt_mut(handle)?.0.output_writer = writer;
        Ok(())
    }

    pub(crate) fn take_vm_stdout(
        &mut self,
        handle: Handle,
    ) -> Result<crate::output::VirtualStdout, Error> {
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        if matches!(
            vm.state,
            VmState::Allocated | VmState::Running | VmState::Disposed
        ) {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM stdout is not available in its current state",
            ));
        }
        Ok(vm
            .execution
            .as_deref_mut()
            .map(|execution| execution.take_stdout())
            .unwrap_or_default())
    }

    pub(crate) fn restore_vm_stdout(
        &mut self,
        handle: Handle,
        stdout: crate::output::VirtualStdout,
    ) -> Result<(), Error> {
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        if let Some(execution) = vm.execution.as_deref_mut() {
            execution.restore_stdout(stdout);
            return Ok(());
        }
        if stdout.is_empty() {
            return Ok(());
        }
        Err(Error::internal("VM execution is missing"))
    }

    pub fn vm_source_mut(&mut self, handle: Handle) -> Result<&mut StringValue, Error> {
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        Ok(&mut vm.source)
    }

    pub fn take_vm_source(&mut self, handle: Handle) -> Result<StringValue, Error> {
        Ok(std::mem::take(self.vm_source_mut(handle)?))
    }

    pub(crate) fn complete_vm_create(
        &mut self,
        handle: Handle,
        source: StringValue,
        child: AccountId,
        program: crate::compiler::CompiledProgram,
        detached_workspace: Option<Handle>,
        grants: VmGrants,
    ) -> Result<(), Error> {
        let workspace = match detached_workspace {
            Some(workspace) => self.consume_workspace_for_vm(workspace, child),
            None => {
                let mut route = self.ledger.route(&[child])?;
                self.swap_route(&mut route);
                let workspace = self.allocate_workspace(child);
                self.swap_route(&mut route);
                workspace
            }
        };
        let workspace = match workspace {
            Ok(workspace) => workspace,
            Err(error) => {
                let disposed = program.dispose(self);
                disposed?;
                self.retire_nested_target(child)?;
                return Err(error);
            }
        };
        let program = self.programs.insert(program);
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        vm.source = source;
        vm.child_account = Some(child);
        vm.program = Some(program);
        vm.workspace = Some(workspace);
        vm.addons = grants.addons;
        vm.output_writer = grants.output_writer;
        vm.state = VmState::Ready;
        let parent = self.ledger.account(child)?.parent;
        let depth = self.ledger.account(child)?.nesting_level;
        let filename = self
            .programs
            .get(program)?
            .metadata()
            .logical_path()
            .to_owned();
        let limits = self.ledger.account(child)?.limits();
        let addon_handles: Vec<Handle> = vm.addons.iter().map(|(name, _)| *name).collect();
        let _ = vm;
        let mut addons: Vec<String> = addon_handles
            .iter()
            .filter_map(|name| String::from_utf8(self.string(*name).ok()?.bytes.clone()).ok())
            .collect();
        addons.sort();
        self.heap.observation.push(crate::observation::HostEvent {
            sequence: 0,
            account_id: child,
            parent_id: parent,
            depth,
            handle,
            data: crate::observation::HostEventData::Created {
                filename,
                limits,
                addons,
                state: VmState::Ready,
            },
        })?;
        Ok(())
    }

    pub(crate) fn vm_operation_route(&self, handle: Handle) -> Result<AccountRoute, Error> {
        let target = self
            .heap
            .vm(handle)?
            .child_account
            .ok_or_else(|| Error::internal("VM child account is missing"))?;
        let mut seeds = Vec::new();
        seeds
            .try_reserve_exact(self.route.accounts.len() + 1)
            .map_err(|_| Error::internal("VM operation route allocation failed"))?;
        seeds.push(target);
        seeds.extend(self.route.accounts.iter().copied());
        self.ledger.route(&seeds)
    }

    pub(crate) fn emit_vm_state(
        &mut self,
        handle: Handle,
        old_state: VmState,
        new_state: VmState,
        reason: StateReason,
        error_kind: Option<ErrorKind>,
        breakpoint: Option<DebugPosition>,
    ) -> Result<(), Error> {
        if old_state == new_state {
            return Ok(());
        }
        let account = self
            .heap
            .vm(handle)?
            .child_account
            .ok_or_else(|| Error::internal("VM child account is missing"))?;
        let parent = self.ledger.account(account)?.parent();
        let depth = self.ledger.account(account)?.nesting_level();
        self.heap.observation.push(HostEvent {
            sequence: 0,
            account_id: account,
            parent_id: parent,
            depth,
            handle,
            data: HostEventData::StateChanged {
                old_state,
                new_state,
                reason,
                error_kind,
                breakpoint,
            },
        })?;
        Ok(())
    }

    pub(crate) fn emit_vm_disposed(
        &mut self,
        account: AccountId,
        handle: Handle,
        state: VmState,
        reason: StateReason,
    ) -> Result<(), Error> {
        let parent = self.ledger.account(account)?.parent();
        let depth = self.ledger.account(account)?.nesting_level();
        self.heap.observation.push(HostEvent {
            sequence: 0,
            account_id: account,
            parent_id: parent,
            depth,
            handle,
            data: HostEventData::Disposed { reason, state },
        })?;
        Ok(())
    }

    pub(crate) fn feed_vm_input(
        &mut self,
        handle: Handle,
        line: &mut crate::input::InputLine,
    ) -> Result<(), Error> {
        let mut input = {
            let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
            if matches!(vm.state, VmState::Running | VmState::Disposed) {
                return Err(Error::new(
                    crate::error::ErrorKind::RuntimeError,
                    "VM cannot accept input in its current state",
                ));
            }
            std::mem::take(&mut vm.input)
        };
        let result = input.feed_metered(line, self);
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        vm.input = input;
        let changed = result.is_ok() && vm.state == VmState::WaitingInput;
        if changed {
            vm.state = VmState::Ready;
        }
        if changed {
            self.emit_vm_state(
                handle,
                VmState::WaitingInput,
                VmState::Ready,
                StateReason::Input,
                None,
                None,
            )?;
        }
        result
    }

    pub(crate) fn append_vm_input(
        &mut self,
        handle: Handle,
        lines: &mut crate::metered::MeteredVec<crate::input::InputLine>,
    ) -> Result<(), Error> {
        let mut input = {
            let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
            if matches!(vm.state, VmState::Running | VmState::Disposed) {
                return Err(Error::new(
                    crate::error::ErrorKind::RuntimeError,
                    "VM cannot accept input in its current state",
                ));
            }
            std::mem::take(&mut vm.input)
        };
        let result = input.append_metered(lines, self);
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        vm.input = input;
        let changed = result.is_ok() && vm.state == VmState::WaitingInput;
        if changed {
            vm.state = VmState::Ready;
        }
        if changed {
            self.emit_vm_state(
                handle,
                VmState::WaitingInput,
                VmState::Ready,
                StateReason::Input,
                None,
                None,
            )?;
        }
        result
    }

    pub(crate) fn begin_vm_run(&mut self, handle: Handle) -> Result<VmRunParts, Error> {
        self.begin_vm_operation(handle, false)
    }

    pub(crate) fn begin_vm_exec(&mut self, handle: Handle) -> Result<VmRunParts, Error> {
        self.begin_vm_operation(handle, true)
    }

    fn begin_vm_operation(&mut self, handle: Handle, exec: bool) -> Result<VmRunParts, Error> {
        let (old_state, initial_state, state_change, debug_target) = {
            let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
            let valid = matches!(
                vm.state,
                VmState::Ready | VmState::WaitingInput | VmState::Paused | VmState::Done
            ) || (exec
                && matches!(vm.state, VmState::Error | VmState::ResourceExhausted));
            if !valid {
                return Err(Error::new(
                    crate::error::ErrorKind::RuntimeError,
                    "VM is not runnable",
                ));
            }
            if vm.workspace.is_none() {
                return Err(Error::new(
                    ErrorKind::RuntimeError,
                    "VM does not have an attached workspace",
                ));
            }
            if vm.program.is_none() {
                return Err(Error::internal("VM program is missing"));
            }
            let old_state = vm.state;
            let debug_target = vm
                .debug_target
                .ok_or_else(|| Error::internal("VM debug target is missing"))?;
            let (initial_state, state_change) = if exec && old_state != VmState::Ready {
                (VmState::Ready, Some((old_state, StateReason::Exec)))
            } else if !exec && old_state == VmState::Paused {
                (VmState::Ready, Some((old_state, StateReason::Resume)))
            } else {
                (old_state, None)
            };
            (old_state, initial_state, state_change, debug_target)
        };
        let route = self.vm_operation_route(handle)?;
        if let Some((previous, reason)) = state_change {
            self.heap.vm_with_receipt_mut(handle)?.0.state = VmState::Ready;
            if let Err(error) =
                self.emit_vm_state(handle, previous, VmState::Ready, reason, None, None)
            {
                self.heap.vm_with_receipt_mut(handle)?.0.state = old_state;
                return Err(error);
            }
        }
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        let program = vm
            .program
            .ok_or_else(|| Error::internal("VM program disappeared during run commit"))?;
        let workspace = vm
            .workspace
            .ok_or_else(|| Error::internal("VM workspace disappeared during run commit"))?;
        let execution = vm.execution.take();
        let input = std::mem::take(&mut vm.input);
        vm.program = None;
        vm.workspace = None;
        vm.state = VmState::Running;
        let buffer_output = vm.buffer_output;
        let addons = std::mem::take(&mut vm.addons);
        let output_writer = vm.output_writer;
        Ok(VmRunParts {
            program,
            debug_target,
            execution,
            input,
            workspace,
            route,
            initial_state,
            buffer_output,
            addons,
            output_writer,
        })
    }

    pub fn finish_vm_run(
        &mut self,
        handle: Handle,
        program: ProgramId,
        execution: Option<Box<crate::vm::RegisterVm>>,
        workspace: Handle,
        state: VmState,
    ) -> Result<(), Error> {
        self.finish_vm_run_observed(
            handle,
            program,
            execution,
            workspace,
            state,
            state,
            StateReason::Return,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_vm_run_observed(
        &mut self,
        handle: Handle,
        program: ProgramId,
        mut execution: Option<Box<crate::vm::RegisterVm>>,
        workspace: Handle,
        state: VmState,
        initial_state: VmState,
        reason: StateReason,
        error_kind: Option<ErrorKind>,
    ) -> Result<(), Error> {
        let breakpoint = execution
            .as_deref()
            .and_then(|execution| execution.paused_position().cloned());
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        vm.program = Some(program);
        if let Some(execution) = execution.as_mut() {
            vm.input = execution.take_input();
        }
        vm.execution = execution;
        vm.workspace = Some(workspace);
        vm.state = state;
        self.emit_vm_state(handle, initial_state, state, reason, error_kind, breakpoint)
    }

    pub fn snapshot_vm(
        &mut self,
        handle: Handle,
        context: Option<&ProgramContext<'_>>,
    ) -> Result<SnapshotInput, Error> {
        let id = self
            .heap
            .vm(handle)?
            .program
            .ok_or_else(|| Error::internal("VM snapshot program is missing"))?;
        let snapshot = |fallback: &crate::compiler::CompiledProgram, meter: &mut Self| {
            let execution = match meter.heap.vm_with_receipt_mut(handle) {
                Ok((vm, _)) => vm.execution.take(),
                Err(error) => return Err(error),
            };
            let result = match execution.as_deref() {
                Some(execution) => execution.snapshot_with_context(fallback, context, meter),
                None => Err(Error::new(
                    ErrorKind::RuntimeError,
                    "VM has no execution state",
                )),
            };
            let restored = match meter.heap.vm_with_receipt_mut(handle) {
                Ok((vm, _)) => {
                    vm.execution = execution;
                    Ok(())
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(input) => {
                    restored?;
                    Ok(input)
                }
                Err(mut error) => {
                    if let Err(cleanup) = restored {
                        error = error.after_cleanup(cleanup);
                    }
                    Err(error)
                }
            }
        };
        match context.and_then(|context| context.get(id)) {
            Some(program) => snapshot(program, self),
            None => self.with_program(id, snapshot),
        }
    }

    pub fn take_vm_workspace(&mut self, handle: Handle) -> Result<Handle, Error> {
        let workspace = {
            let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
            if !matches!(
                vm.state,
                VmState::Done | VmState::Error | VmState::ResourceExhausted | VmState::Terminated
            ) {
                return Err(Error::new(
                    ErrorKind::RuntimeError,
                    "VM workspace can only be taken from a terminal VM",
                ));
            }
            let workspace = vm.workspace.ok_or_else(|| {
                Error::new(
                    ErrorKind::RuntimeError,
                    "VM does not have an attached workspace",
                )
            })?;
            if vm
                .execution
                .as_deref()
                .is_some_and(|execution| execution.workspace_handle() != Some(workspace))
            {
                return Err(Error::internal("VM execution workspace is inconsistent"));
            }
            workspace
        };
        let old_receipt = self.heap.vfs_with_receipt_mut(workspace)?.1.clone();
        let target_route = self.route.clone();
        self.ledger.migrate_allocation(
            &old_receipt,
            0,
            0,
            &target_route,
            old_receipt.bytes,
            old_receipt.objects,
            0,
        )?;
        let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
        vm.workspace = None;
        if let Some(execution) = vm.execution.as_mut() {
            let taken = execution.take_workspace();
            debug_assert_eq!(taken, Some(workspace));
        }
        let (vfs, receipt) = self.heap.vfs_with_receipt_mut(workspace)?;
        vfs.detach();
        receipt.route = target_route;
        Ok(workspace)
    }

    pub fn terminate_vm(&mut self, handle: Handle) -> Result<(), Error> {
        let old_state = {
            let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
            match vm.state {
                VmState::Disposed => {
                    return Err(Error::new(
                        crate::error::ErrorKind::RuntimeError,
                        "VM handle is disposed",
                    ));
                }
                VmState::Ready | VmState::WaitingInput | VmState::Paused => {
                    if let Some(execution) = vm.execution.as_deref_mut() {
                        execution.clear_paused_position();
                    }
                    let old_state = vm.state;
                    vm.state = VmState::Terminated;
                    old_state
                }
                _ => return Ok(()),
            }
        };
        self.emit_vm_state(
            handle,
            old_state,
            VmState::Terminated,
            StateReason::Terminate,
            None,
            None,
        )
    }

    pub fn dispose_vm(&mut self, handle: Handle) -> Result<(), Error> {
        if self.heap.vm(handle)?.state() == VmState::Running {
            self.heap.vm_with_receipt_mut(handle)?.0.stop_requested = true;
            return Ok(());
        }
        DisposalJob::new(handle, true).run(self).map(|_| ())
    }

    pub(crate) fn vm_stop_requested(&self, handle: Handle) -> Result<bool, Error> {
        Ok(self.heap.vm(handle)?.stop_requested)
    }

    pub(crate) fn detach_vm(&mut self, handle: Handle) -> Result<VmDisposalParts, Error> {
        let vm = self.heap.vm(handle)?;
        let debug_target = vm
            .debug_target
            .ok_or_else(|| Error::internal("VM debug target is missing"))?;
        if vm.debug_owner {
            self.dispose_debug_target(debug_target);
        }
        let (addon_values, addon_receipt) = {
            let (vm, _) = self.heap.vm_with_receipt_mut(handle)?;
            std::mem::take(&mut vm.addons).into_parts()
        };
        if let Some(receipt) = addon_receipt {
            self.release_scratch(receipt);
        }
        let (vm, receipt) = self.heap.vm_with_receipt_mut(handle)?;
        if vm.state == VmState::Disposed {
            return Err(Error::internal("VM is already detached"));
        }
        vm.state = VmState::Disposed;
        vm.source = StringValue::default();
        let released_bytes = receipt
            .bytes
            .checked_sub(VM_OVERHEAD_BYTES)
            .ok_or_else(|| Error::internal("VM receipt is smaller than its overhead"))?;
        self.ledger.release_bytes(&receipt.route, released_bytes);
        receipt.bytes = VM_OVERHEAD_BYTES;
        Ok(VmDisposalParts {
            addon_values,
            output_writer: vm.output_writer.take(),
            program: vm.program.take(),
            execution: vm.execution.take(),
            input: std::mem::take(&mut vm.input),
            workspace: vm.workspace.take(),
            child_account: vm.child_account.take(),
            released_bytes,
        })
    }

    pub(crate) fn remove_detached(&mut self, handle: Handle) -> Result<u64, Error> {
        let object = self.heap.remove(handle)?;
        let bytes = object.receipt.bytes;
        self.ledger.release(&object.receipt);
        Ok(bytes)
    }

    pub fn bigint(&self, handle: Handle) -> Result<&BigInt, Error> {
        self.heap.bigint(handle)
    }

    pub fn string(&self, handle: Handle) -> Result<&StringValue, Error> {
        self.heap.string(handle)
    }

    pub fn string_mut(&mut self, handle: Handle) -> Result<&mut StringValue, Error> {
        self.heap.string_mut(handle)
    }

    pub fn bigint_mut(&mut self, handle: Handle) -> Result<&mut BigInt, Error> {
        self.heap.bigint_mut(handle)
    }

    pub fn sequence(&self, handle: Handle) -> Result<&SequenceValue, Error> {
        self.heap.sequence(handle)
    }

    pub fn sequence_mut(&mut self, handle: Handle) -> Result<&mut SequenceValue, Error> {
        self.heap.sequence_mut(handle)
    }

    pub fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        self.ledger
            .charge(&self.route, Charge::allocation(bytes, 0))?;
        Ok(AllocationReceipt {
            route: self.route.clone(),
            bytes,
            objects: 0,
        })
    }

    pub(crate) fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error> {
        let bytes = receipt
            .bytes
            .checked_add(additional)
            .ok_or_else(|| Error::internal("scratch allocation size overflow"))?;
        self.ledger
            .charge(&receipt.route, Charge::allocation(additional, 0))?;
        receipt.bytes = bytes;
        Ok(())
    }

    pub(crate) fn release_scratch_bytes(
        &mut self,
        receipt: &mut AllocationReceipt,
        bytes: u64,
    ) -> Result<(), Error> {
        if self.deferred.is_some() {
            return Err(Error::internal(
                "partial scratch release is unavailable during deferred disposal",
            ));
        }
        receipt.bytes = receipt.bytes.checked_sub(bytes).ok_or_else(|| {
            Error::internal("scratch receipt is smaller than the released allocation")
        })?;
        self.ledger.release_bytes(&receipt.route, bytes);
        Ok(())
    }

    pub fn release_scratch(&mut self, receipt: AllocationReceipt) {
        if let Some(queue) = &mut self.deferred {
            queue.defer_receipt(receipt);
            return;
        }
        self.ledger.release(&receipt);
    }

    pub fn live_heap_bytes(&self, id: AccountId) -> Result<u64, Error> {
        Ok(self.ledger.account(id)?.live_heap_bytes)
    }

    pub fn release_value(&mut self, value: Value) -> Result<(), Error> {
        if let Some(handle) = value.as_handle() {
            self.release(handle)?;
        }
        Ok(())
    }

    pub fn is_live(&self, handle: Handle) -> bool {
        self.heap.is_live(handle)
    }

    pub fn release(&mut self, handle: Handle) -> Result<(), Error> {
        if let Some(queue) = &mut self.deferred {
            queue.object(handle)?;
            return Ok(());
        }
        let passive = matches!(
            self.heap.object(handle)?,
            Object::BigInt(_)
                | Object::String(_)
                | Object::Sequence(_)
                | Object::Dict(_)
                | Object::Function(_)
                | Object::Cell(_)
                | Object::Schema(_)
                | Object::Record(_)
                | Object::Module(_)
        );
        if passive && self.disposal_mode == DisposalMode::Deferred {
            self.heap.request_collection();
            return Ok(());
        }
        if matches!(
            self.heap.object(handle)?,
            Object::Vm(_) | Object::Home(_) | Object::Module(_)
        ) {
            return DisposalJob::new(handle, false)
                .with_reason(self.disposal_reason)
                .run(self)
                .map(|_| ());
        }
        let object = self.heap.remove(handle)?;
        self.ledger.release(&object.receipt);
        Ok(())
    }
}

impl ScratchContext for Meter<'_> {
    fn current_account(&self) -> AccountId {
        Meter::current_account(self)
    }

    fn work(&mut self, amount: u64) -> Result<(), Error> {
        Meter::work(self, amount)
    }

    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        Meter::allocate_scratch(self, bytes)
    }

    fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error> {
        Meter::grow_scratch(self, receipt, additional)
    }

    fn release_scratch_bytes(
        &mut self,
        receipt: &mut AllocationReceipt,
        bytes: u64,
    ) -> Result<(), Error> {
        Meter::release_scratch_bytes(self, receipt, bytes)
    }

    fn release_scratch(&mut self, receipt: AllocationReceipt) {
        Meter::release_scratch(self, receipt);
    }
}

pub trait PrimitiveContext {
    fn current_account(&self) -> AccountId;
    fn work(&mut self, amount: u64) -> Result<(), Error>;
    fn allocate_bigint(&mut self, capacity: usize) -> Result<Handle, Error>;
    fn bigint(&self, handle: Handle) -> Result<&BigInt, Error>;
    fn bigint_mut(&mut self, handle: Handle) -> Result<&mut BigInt, Error>;
    fn allocate_string(&mut self, capacity: usize) -> Result<Handle, Error>;
    fn string(&self, handle: Handle) -> Result<&StringValue, Error>;
    fn string_mut(&mut self, handle: Handle) -> Result<&mut StringValue, Error>;
    fn check_integer_bits(&self, bits: u32) -> Result<(), Error>;
    fn check_integer_power_bits(&self, base_bits: u32, exponent: &BigInt) -> Result<(), Error>;
    fn check_text_codepoints(&self, codepoints: u64) -> Result<(), Error>;
    fn check_sequence_length(&self, length: u64) -> Result<(), Error>;
    fn check_sequence_repeat(&self, length: u64, count: &BigInt) -> Result<(), Error>;
    fn allocate_sequence(&mut self, kind: SequenceKind, capacity: usize) -> Result<Handle, Error>;
    fn sequence(&self, handle: Handle) -> Result<&SequenceValue, Error>;
    fn sequence_mut(&mut self, handle: Handle) -> Result<&mut SequenceValue, Error>;
    fn release(&mut self, handle: Handle) -> Result<(), Error>;
    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error>;
    fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error>;
    fn release_scratch_bytes(
        &mut self,
        receipt: &mut AllocationReceipt,
        bytes: u64,
    ) -> Result<(), Error>;
    fn release_scratch(&mut self, receipt: AllocationReceipt);
}

impl PrimitiveContext for Meter<'_> {
    fn current_account(&self) -> AccountId {
        Meter::current_account(self)
    }

    fn work(&mut self, amount: u64) -> Result<(), Error> {
        Meter::work(self, amount)
    }

    fn allocate_bigint(&mut self, capacity: usize) -> Result<Handle, Error> {
        Meter::allocate_bigint(self, capacity)
    }

    fn bigint(&self, handle: Handle) -> Result<&BigInt, Error> {
        Meter::bigint(self, handle)
    }

    fn bigint_mut(&mut self, handle: Handle) -> Result<&mut BigInt, Error> {
        Meter::bigint_mut(self, handle)
    }

    fn allocate_string(&mut self, capacity: usize) -> Result<Handle, Error> {
        Meter::allocate_string(self, capacity)
    }

    fn string(&self, handle: Handle) -> Result<&StringValue, Error> {
        Meter::string(self, handle)
    }

    fn string_mut(&mut self, handle: Handle) -> Result<&mut StringValue, Error> {
        Meter::string_mut(self, handle)
    }

    fn check_integer_bits(&self, bits: u32) -> Result<(), Error> {
        Meter::check_integer_bits(self, bits)
    }

    fn check_integer_power_bits(&self, base_bits: u32, exponent: &BigInt) -> Result<(), Error> {
        if base_bits < 2 {
            return Err(Error::internal(
                "power precheck requires a base of at least two",
            ));
        }
        for &id in &self.route.accounts {
            let limit = self.ledger.account(id)?.limits.max_integer_bits;
            let exceeds = if limit == 0 {
                true
            } else {
                let maximum_exponent = (limit - 1) / (base_bits - 1);
                exponent.bit_length() > 32
                    || exponent.limbs.first().copied().unwrap_or(0) > maximum_exponent
            };
            if exceeds {
                return Err(Error::resource(
                    ResourceKind::IntegerBits,
                    id,
                    "integer size limit exceeded",
                ));
            }
        }
        Ok(())
    }

    fn check_text_codepoints(&self, codepoints: u64) -> Result<(), Error> {
        Meter::check_text_codepoints(self, codepoints)
    }

    fn check_sequence_length(&self, length: u64) -> Result<(), Error> {
        Meter::check_sequence_length(self, length)
    }

    fn check_sequence_repeat(&self, length: u64, count: &BigInt) -> Result<(), Error> {
        Meter::check_sequence_repeat(self, length, count)
    }

    fn allocate_sequence(&mut self, kind: SequenceKind, capacity: usize) -> Result<Handle, Error> {
        Meter::allocate_sequence(self, kind, capacity)
    }

    fn sequence(&self, handle: Handle) -> Result<&SequenceValue, Error> {
        Meter::sequence(self, handle)
    }

    fn sequence_mut(&mut self, handle: Handle) -> Result<&mut SequenceValue, Error> {
        Meter::sequence_mut(self, handle)
    }

    fn release(&mut self, handle: Handle) -> Result<(), Error> {
        Meter::release(self, handle)
    }

    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        Meter::allocate_scratch(self, bytes)
    }

    fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error> {
        Meter::grow_scratch(self, receipt, additional)
    }

    fn release_scratch_bytes(
        &mut self,
        receipt: &mut AllocationReceipt,
        bytes: u64,
    ) -> Result<(), Error> {
        Meter::release_scratch_bytes(self, receipt, bytes)
    }

    fn release_scratch(&mut self, receipt: AllocationReceipt) {
        Meter::release_scratch(self, receipt);
    }
}

impl Meter<'_> {
    pub fn vm_debug_target(&self, target: Handle) -> Result<Handle, Error> {
        let vm = self.heap.vm(target)?;
        if vm.state() == VmState::Disposed {
            return Err(Error::new(ErrorKind::RuntimeError, "VM handle is disposed"));
        }
        vm.debug_target
            .ok_or_else(|| Error::internal("VM debug target is missing"))
    }

    pub fn add_breakpoint(&mut self, target: Handle, position: DebugPosition) -> Result<(), Error> {
        let mut debug = std::mem::take(self.debug);
        let result = debug.add(target, position, self);
        *self.debug = debug;
        result
    }

    pub fn remove_breakpoint(
        &mut self,
        target: Handle,
        position: &DebugPosition,
    ) -> Result<(), Error> {
        let mut debug = std::mem::take(self.debug);
        let result = debug.remove(target, position, self);
        *self.debug = debug;
        result
    }

    pub fn breakpoints(&mut self, target: Handle) -> Result<Vec<DebugPosition>, Error> {
        let debug = std::mem::take(self.debug);
        let result = debug.positions(target, self);
        *self.debug = debug;
        result
    }

    pub fn dispose_debug_target(&mut self, target: Handle) {
        let mut debug = std::mem::take(self.debug);
        debug.dispose_target(target, self);
        *self.debug = debug;
    }

    pub fn debug_hit(
        &self,
        target: Handle,
        main: Option<ProgramId>,
        active: ProgramId,
        metadata_path: &str,
        line: u32,
    ) -> Option<DebugPosition> {
        self.debug.hit(target, main, active, metadata_path, line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kernel;

    #[test]
    fn invalid_partial_scratch_release_preserves_the_receipt_and_ledger() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut receipt = meter.allocate_scratch(16).unwrap();
        let before = meter.live_heap_bytes(root).unwrap();

        let error = meter.release_scratch_bytes(&mut receipt, 17).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InternalError);
        assert_eq!(receipt.bytes, 16);
        assert_eq!(meter.live_heap_bytes(root).unwrap(), before);

        meter.release_scratch(receipt);
        assert_eq!(meter.live_heap_bytes(root).unwrap(), before - 16);
    }

    #[test]
    fn nested_program_checkout_restores_the_outer_program_on_inner_failure() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let outer = kernel
            .compile_root(root, "pass", CompileLimits::default())
            .unwrap();
        let missing = kernel
            .compile_root(root, "pass", CompileLimits::default())
            .unwrap();
        let missing_id = missing.identity();
        let mut meter = kernel.meter(kernel.route(&[root]).unwrap());
        let outer_id = meter.insert_program(outer);
        let result = meter.with_program(outer_id, |_, meter| {
            meter.take_program(missing_id).map(|_| ())
        });
        assert_eq!(result.unwrap_err().kind, ErrorKind::InternalError);
        assert!(meter.programs.contains(outer_id));
        missing.dispose(&mut meter).unwrap();
        meter.dispose_program(outer_id).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn growth_receipts_follow_the_committing_route() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let left = kernel
            .create_child(root, ResourceLimits::default())
            .unwrap();
        let right = kernel
            .create_child(root, ResourceLimits::default())
            .unwrap();

        let sequence = kernel
            .meter(kernel.route(&[left]).unwrap())
            .allocate_sequence(SequenceKind::List, 3)
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[right]).unwrap());
        let (elements, receipt) = meter.reserve_sequence_growth(6).unwrap();
        meter
            .commit_sequence_replacement(sequence, elements, receipt)
            .unwrap();
        assert_eq!(meter.live_heap_bytes(left).unwrap(), 0);
        assert_eq!(meter.ledger.account(left).unwrap().heap_objects(), 0);
        assert!(meter.live_heap_bytes(right).unwrap() > 0);
        assert_eq!(meter.ledger.account(right).unwrap().heap_objects(), 1);
        drop(meter);
        kernel.release(right, sequence).unwrap();
        assert_eq!(kernel.account(left).unwrap().live_heap_bytes(), 0);
        assert_eq!(kernel.account(right).unwrap().live_heap_bytes(), 0);

        let dict = kernel
            .meter(kernel.route(&[left]).unwrap())
            .allocate_dict(2, 2)
            .unwrap();
        let mut meter = kernel.meter(kernel.route(&[right]).unwrap());
        meter.reserve_dict_entries(dict, 8).unwrap();
        assert_eq!(meter.live_heap_bytes(left).unwrap(), 0);
        assert_eq!(meter.ledger.account(left).unwrap().heap_objects(), 0);
        assert!(meter.live_heap_bytes(right).unwrap() > 0);
        assert_eq!(meter.ledger.account(right).unwrap().heap_objects(), 1);
        drop(meter);
        kernel.release(right, dict).unwrap();
        assert_eq!(kernel.account(left).unwrap().live_heap_bytes(), 0);
        assert_eq!(kernel.account(right).unwrap().live_heap_bytes(), 0);
    }
}
