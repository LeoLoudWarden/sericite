#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

pub mod accounting;
#[cfg(target_arch = "wasm32")]
mod analysis_codec;
pub mod arithmetic;
mod call_arguments;
pub mod compare;
pub mod compiler;
pub mod conversion;
pub mod debug;
pub mod decimal;
pub mod deep;
pub mod diagnostic;
pub mod dict;
pub mod disposal;
pub mod engine;
pub mod error;
pub mod exception;
pub mod float;
mod float_exponent;
pub mod float_parse;
pub mod float_render;
pub mod format;
pub mod format_float;
pub mod format_integer;
mod format_layout;
pub mod format_spec;
mod fstring;
pub mod function;
pub mod gc;
pub mod heap;
pub mod home;
pub mod host_value;
pub mod import;
pub mod input;
pub mod isa;
pub mod iteration;
pub mod job;
pub mod key;
pub mod metered;
pub mod module;
pub mod native;
pub mod observation;
pub mod output;
pub mod program;
pub mod range;
pub mod record;
pub mod scaled_decimal;
pub mod sequence;
pub mod session;
pub mod snapshot;
#[cfg(target_arch = "wasm32")]
mod snapshot_codec;
pub mod text;
pub mod text_method;
pub mod trace;
mod unicode_identifiers;
pub mod value;
pub mod vfs;
pub mod vm;

#[cfg(target_arch = "wasm32")]
mod wasm;

#[cfg(test)]
mod import_test;
#[cfg(test)]
mod module_registry_test;

use accounting::{Account, AccountId, AccountRoute, Ledger, Meter, ResourceLimits};
use debug::DebugRegistry;
use engine::EngineLedger;
use error::Error;
use gc::CollectionPolicy;
use heap::{BigInt, Handle, Heap, Object, StringValue};
use program::ProgramStore;

#[derive(Debug)]
pub struct Kernel {
    ledger: Ledger,
    heap: Heap,
    programs: ProgramStore,
    pub(crate) debug: DebugRegistry,
    engine: EngineLedger,
    collection_policy: CollectionPolicy,
    last_collection_allocation: u64,
    pub(crate) rooted_disposal: bool,
}

impl Default for Kernel {
    fn default() -> Self {
        Self::new(ResourceLimits::default())
    }
}

impl Kernel {
    pub fn new(limits: ResourceLimits) -> Self {
        Self {
            ledger: Ledger::new(limits),
            heap: Heap::default(),
            programs: ProgramStore::default(),
            debug: DebugRegistry::default(),
            engine: EngineLedger::default(),
            collection_policy: CollectionPolicy::default(),
            last_collection_allocation: 0,
            rooted_disposal: false,
        }
    }

    pub fn enable_rooted_disposal(&mut self) {
        self.rooted_disposal = true;
    }

    pub fn root(&self) -> AccountId {
        self.ledger.root()
    }

    pub fn create_child(
        &mut self,
        parent: AccountId,
        limits: ResourceLimits,
    ) -> Result<AccountId, Error> {
        self.ledger.create_child(parent, limits)
    }

    pub fn account(&self, id: AccountId) -> Result<&Account, Error> {
        self.ledger.account(id)
    }

    pub fn route(&self, seeds: &[AccountId]) -> Result<AccountRoute, Error> {
        self.ledger.route(seeds)
    }

    pub fn meter(&mut self, route: AccountRoute) -> Meter<'_> {
        Meter::new(
            &mut self.ledger,
            &mut self.heap,
            &mut self.programs,
            &mut self.debug,
            route,
            self.rooted_disposal,
        )
    }

    pub fn object(&self, handle: Handle) -> Result<&Object, Error> {
        self.heap.object(handle)
    }

    pub fn bigint(&self, handle: Handle) -> Result<&BigInt, Error> {
        self.heap.bigint(handle)
    }

    pub fn string(&self, handle: Handle) -> Result<&StringValue, Error> {
        self.heap.string(handle)
    }

    pub fn dict(&self, handle: Handle) -> Result<&crate::heap::DictValue, Error> {
        self.heap.dict(handle)
    }

    pub fn take_events(&mut self) -> Result<Vec<crate::observation::HostEvent>, Error> {
        self.heap.observation.take()
    }

    pub fn release(&mut self, account: AccountId, handle: Handle) -> Result<(), Error> {
        let route = self.route(&[account])?;
        self.meter(route).release(handle)
    }
}
