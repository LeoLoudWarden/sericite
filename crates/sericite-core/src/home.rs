use std::cell::RefCell;
use std::rc::Rc;

use crate::accounting::{AccountId, AllocationReceipt};
use crate::heap::Handle;
use crate::input::VirtualInput;
use crate::metered::MeteredVec;
use crate::module::{CodeIdentity, ModuleEnvironment, ModuleReference};
use crate::output::VirtualStdout;
use crate::program::{ProgramId, ProgramStore};
use crate::trace::Trace;
use crate::value::Value;

pub const HOME_OVERHEAD_BYTES: u64 = 64;

#[derive(Debug, Clone, Copy)]
pub(crate) struct OutputWriter {
    pub(crate) function: Handle,
    pub(crate) name: Handle,
    pub(crate) host_io: bool,
}

#[derive(Debug)]
pub(crate) struct Home {
    pub(crate) account: AccountId,
    pub(crate) code: CodeIdentity,
    pub(crate) program: Option<ProgramId>,
    pub(crate) module: ModuleEnvironment,
    pub(crate) modules: MeteredVec<ModuleReference>,
    pub(crate) module_root: String,
    pub(crate) module_root_receipt: Option<AllocationReceipt>,
    pub(crate) addons: MeteredVec<(Handle, Value)>,
    pub(crate) output_writer: Option<OutputWriter>,
    pub(crate) owned_functions: MeteredVec<Handle>,
    pub(crate) owned_output: MeteredVec<Handle>,
    pub(crate) input: VirtualInput,
    pub(crate) stdout: VirtualStdout,
    pub(crate) workspace: Option<Handle>,
    pub(crate) alive: bool,
    pub(crate) module_shared: bool,
    pub(crate) module_dirty: bool,
}

impl Home {
    pub(crate) fn new(
        account: AccountId,
        code: CodeIdentity,
        program: Option<ProgramId>,
        workspace: Option<Handle>,
        module_root: String,
        module_root_receipt: Option<AllocationReceipt>,
    ) -> Self {
        Self {
            account,
            code,
            program,
            module: ModuleEnvironment::new(code),
            modules: MeteredVec::default(),
            module_root,
            module_root_receipt,
            addons: MeteredVec::default(),
            output_writer: None,
            owned_functions: MeteredVec::default(),
            owned_output: MeteredVec::default(),
            input: VirtualInput::default(),
            stdout: VirtualStdout::default(),
            workspace,
            alive: true,
            module_shared: false,
            module_dirty: false,
        }
    }

    pub(crate) fn module(&self, code: CodeIdentity) -> Option<ModuleReference> {
        self.modules
            .iter()
            .find(|module| module.state.borrow().code() == code)
            .cloned()
    }

    pub(crate) fn module_named(&self, full_name: &str) -> Option<ModuleReference> {
        self.modules
            .iter()
            .find(|module| module.state.borrow().metadata().full_name() == Some(full_name))
            .cloned()
    }

    pub(crate) fn module_root(&self) -> &str {
        &self.module_root
    }
}

#[derive(Debug, Clone)]
pub(crate) struct HomeReference {
    pub(crate) handle: Handle,
    pub(crate) state: Rc<RefCell<Home>>,
}

impl Trace for HomeReference {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        if self.state.borrow().alive {
            visitor(self.handle);
        }
    }
}

#[derive(Debug)]
pub struct HomeObject {
    state: Rc<RefCell<Home>>,
}

impl HomeObject {
    pub(crate) fn new(state: Rc<RefCell<Home>>) -> Self {
        Self { state }
    }

    pub fn module_root(&self) -> String {
        self.state.borrow().module_root().to_owned()
    }

    pub(crate) fn state(&self) -> Rc<RefCell<Home>> {
        Rc::clone(&self.state)
    }

    pub(crate) fn trace_handles_with(
        &self,
        programs: &ProgramStore,
        visitor: &mut dyn FnMut(Handle),
    ) {
        let home = self.state.borrow();
        if let Some(id) = home.program {
            if programs.contains(id) {
                let _ = programs.trace(id, visitor);
            } else if let Ok(program) = programs.get(id) {
                program.trace_handles(visitor);
            }
        }
        home.module.trace_handles(visitor);
        for module in home.modules.iter() {
            module.trace_handles(visitor);
            module.state.borrow().trace_handles_with(programs, visitor);
        }
        for (name, value) in home.addons.iter() {
            name.trace_handles(visitor);
            value.trace_handles(visitor);
        }
        if let Some(writer) = home.output_writer {
            writer.function.trace_handles(visitor);
            writer.name.trace_handles(visitor);
        }
        for function in home.owned_functions.iter() {
            function.trace_handles(visitor);
        }
        home.workspace.trace_handles(visitor);
    }
}

impl Trace for HomeObject {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        let home = self.state.borrow();
        home.module.trace_handles(visitor);
        for module in home.modules.iter() {
            module.trace_handles(visitor);
        }
        for (name, value) in home.addons.iter() {
            name.trace_handles(visitor);
            value.trace_handles(visitor);
        }
        if let Some(writer) = home.output_writer {
            writer.function.trace_handles(visitor);
            writer.name.trace_handles(visitor);
        }
        for function in home.owned_functions.iter() {
            function.trace_handles(visitor);
        }
        home.workspace.trace_handles(visitor);
    }
}
