use std::cell::RefCell;
use std::rc::Rc;

use crate::accounting::AccountId;
use crate::heap::Handle;
use crate::input::VirtualInput;
use crate::module::{CodeIdentity, ModuleEnvironment};
use crate::output::VirtualStdout;
use crate::trace::Trace;

pub const HOME_OVERHEAD_BYTES: u64 = 64;

#[derive(Debug)]
pub(crate) struct Home {
    pub(crate) account: AccountId,
    pub(crate) code: CodeIdentity,
    pub(crate) module: ModuleEnvironment,
    pub(crate) input: VirtualInput,
    pub(crate) stdout: VirtualStdout,
    pub(crate) workspace: Option<Handle>,
    pub(crate) alive: bool,
}

impl Home {
    pub(crate) fn new(account: AccountId, code: CodeIdentity, workspace: Option<Handle>) -> Self {
        Self {
            account,
            code,
            module: ModuleEnvironment::new(code),
            input: VirtualInput::default(),
            stdout: VirtualStdout::default(),
            workspace,
            alive: true,
        }
    }
}

#[derive(Debug)]
pub(crate) struct HomeReference {
    pub(crate) handle: Handle,
    pub(crate) state: Rc<RefCell<Home>>,
}

#[derive(Debug)]
pub struct HomeObject {
    state: Rc<RefCell<Home>>,
}

impl HomeObject {
    pub(crate) fn new(state: Rc<RefCell<Home>>) -> Self {
        Self { state }
    }

    pub(crate) fn state(&self) -> Rc<RefCell<Home>> {
        Rc::clone(&self.state)
    }
}

impl Trace for HomeObject {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        let home = self.state.borrow();
        home.module.trace_handles(visitor);
        home.workspace.trace_handles(visitor);
    }
}
