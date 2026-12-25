use super::*;

struct Sequence {
    statements: Vec<StatementId>,
    index: usize,
}

#[derive(Default)]
struct Driver {
    sequences: Vec<Sequence>,
    tasks: Vec<StatementTask>,
}

struct IfState {
    statement: StatementId,
    branch: usize,
    entry_labels: Vec<Option<u32>>,
    outcomes: Vec<Vec<Option<u32>>>,
    exits: Vec<usize>,
}

struct LoopState {
    statement: StatementId,
    entry_labels: Vec<Option<u32>>,
    head_labels: Vec<Option<u32>>,
    start: u32,
    exit: usize,
    iterator: Option<u32>,
}

enum PreparedAssignment {
    Pattern(TargetId),
    Name(String),
    Index {
        target: u32,
        index: u32,
    },
    Attribute {
        target: u32,
        attribute: u32,
        diagnostic_label: Option<u32>,
    },
}

struct TryState {
    statement: StatementId,
    entry_labels: Vec<Option<u32>>,
    error_slot: u32,
    body_start: u32,
    body_labels: Option<Vec<Option<u32>>>,
    body_end: Option<u32>,
    body_exit: Option<usize>,
    handler_exits: Vec<usize>,
    handler: usize,
    handler_target: Option<u32>,
    after_else: Option<u32>,
    else_exit: Option<usize>,
    finally_target: Option<u32>,
}

enum StatementTask {
    AssignmentElse(IfState),
    IfBody(IfState, usize),
    IfElse(IfState),
    WhileBody(LoopState),
    WhileElse(LoopState, LoopContext),
    ForBody(LoopState),
    ForElse(LoopState, LoopContext),
    TryBody(TryState),
    TryHandler(TryState),
    TryElse(TryState),
    TryFinally(TryState),
}

struct FunctionBuild {
    statement: StatementId,
    definition: u32,
    parameter_labels: Vec<Option<u32>>,
    decorator_registers: Vec<u32>,
    return_contract: ContractOperand,
    defaults_start: u32,
    defaults_len: usize,
    contracts_start: u32,
    contracts_len: u32,
}

struct GeneratorStorage {
    code: CodeUnit,
    receipts: Vec<AllocationReceipt>,
    loops: Vec<LoopContext>,
    comprehension_scopes: Vec<ComprehensionScope>,
    globals: Option<Vec<(String, u32, Option<u32>)>>,
    outer_scopes: Vec<OuterScope>,
    global_declarations: Vec<String>,
    nonlocal_declarations: Vec<String>,
    captures: Vec<String>,
    labels: Vec<Option<u32>>,
    capture_labels: Vec<Option<u32>>,
    in_function: bool,
    current_line: u32,
    current_statement_line: Option<u32>,
    statement_pending: bool,
    error_scopes: Vec<u32>,
}

struct Suspended {
    storage: GeneratorStorage,
    driver: Driver,
    function: FunctionBuild,
}

impl Driver {
    fn new(statements: &[StatementId], session: &mut CompileSession<'_>) -> Result<Self, Error> {
        let mut driver = Self::default();
        driver.push_body(statements, session)?;
        Ok(driver)
    }

    fn push_body(
        &mut self,
        statements: &[StatementId],
        session: &mut CompileSession<'_>,
    ) -> Result<(), Error> {
        let mut owned = Vec::new();
        for statement in statements.iter().copied() {
            session.push_temporary(&mut owned, statement)?;
        }
        session.push_temporary(
            &mut self.sequences,
            Sequence {
                statements: owned,
                index: 0,
            },
        )
    }

    fn task(&mut self, task: StatementTask, session: &mut CompileSession<'_>) -> Result<(), Error> {
        session.push_temporary(&mut self.tasks, task)
    }

    fn next_statement(&mut self) -> Result<Option<StatementId>, Error> {
        let Some(sequence) = self.sequences.last_mut() else {
            return Ok(None);
        };
        if sequence.index == sequence.statements.len() {
            return Ok(None);
        }
        let statement = sequence.statements[sequence.index];
        sequence.index += 1;
        Ok(Some(statement))
    }
}

impl CodeGenerator<'_, '_, '_> {
    fn take_storage(&mut self) -> GeneratorStorage {
        GeneratorStorage {
            code: std::mem::take(&mut self.code),
            receipts: std::mem::take(&mut self.receipts),
            loops: std::mem::take(&mut self.loops),
            comprehension_scopes: std::mem::take(&mut self.comprehension_scopes),
            globals: std::mem::take(&mut self.globals),
            outer_scopes: std::mem::take(&mut self.outer_scopes),
            global_declarations: std::mem::take(&mut self.global_declarations),
            nonlocal_declarations: std::mem::take(&mut self.nonlocal_declarations),
            captures: std::mem::take(&mut self.captures),
            labels: std::mem::take(&mut self.labels),
            capture_labels: std::mem::take(&mut self.capture_labels),
            in_function: std::mem::replace(&mut self.in_function, false),
            current_line: std::mem::replace(&mut self.current_line, 0),
            current_statement_line: self.current_statement_line.take(),
            statement_pending: std::mem::replace(&mut self.statement_pending, false),
            error_scopes: std::mem::take(&mut self.error_scopes),
        }
    }

    fn restore_storage(&mut self, storage: GeneratorStorage) {
        self.code = storage.code;
        self.receipts = storage.receipts;
        self.loops = storage.loops;
        self.comprehension_scopes = storage.comprehension_scopes;
        self.globals = storage.globals;
        self.outer_scopes = storage.outer_scopes;
        self.global_declarations = storage.global_declarations;
        self.nonlocal_declarations = storage.nonlocal_declarations;
        self.captures = storage.captures;
        self.labels = storage.labels;
        self.capture_labels = storage.capture_labels;
        self.in_function = storage.in_function;
        self.current_line = storage.current_line;
        self.current_statement_line = storage.current_statement_line;
        self.statement_pending = storage.statement_pending;
        self.error_scopes = storage.error_scopes;
    }

    fn statement_context(&mut self, statement: StatementId) {
        self.current_line = self.syntax.statement(statement).line;
        self.current_statement_line = Some(self.current_line);
        self.statement_pending = true;
    }

    pub(super) fn end_statement(&mut self) {
        self.current_statement_line = None;
        self.statement_pending = false;
    }

    fn copy_labels(
        session: &mut CompileSession<'_>,
        labels: &[Option<u32>],
    ) -> Result<Vec<Option<u32>>, Error> {
        let mut copied = Vec::new();
        for label in labels.iter().copied() {
            session.push_temporary(&mut copied, label)?;
        }
        Ok(copied)
    }

    fn copy_string(session: &mut CompileSession<'_>, name: &str) -> Result<String, Error> {
        session.copy_temporary_string(name)
    }

    fn copy_strings(
        session: &mut CompileSession<'_>,
        names: &[String],
    ) -> Result<Vec<String>, Error> {
        let mut copied = Vec::new();
        for name in names {
            session.reserve_temporary(&mut copied)?;
            copied.push(Self::copy_string(session, name)?);
        }
        Ok(copied)
    }

    fn copy_outer_scope(
        session: &mut CompileSession<'_>,
        locals: &[String],
        labels: &[Option<u32>],
        globals: &[String],
    ) -> Result<OuterScope, Error> {
        Ok(OuterScope {
            locals: Self::copy_strings(session, locals)?,
            labels: Self::copy_labels(session, labels)?,
            globals: Self::copy_strings(session, globals)?,
        })
    }

    fn schedule_if_branch(&mut self, driver: &mut Driver, state: IfState) -> Result<(), Error> {
        let (test, body) = {
            let StatementKind::If { branches, .. } = &self.syntax.statement(state.statement).kind
            else {
                return Err(Error::internal("if continuation is invalid"));
            };
            branches
                .get(state.branch)
                .ok_or_else(|| Error::internal("if branch is missing"))?
        };
        self.labels = Self::copy_labels(self.session, &state.entry_labels)?;
        let source = self.expression(*test)?;
        let next = self.emit(Instruction::JumpIfFalse {
            src: source,
            target: 0,
        })?;
        driver.task(StatementTask::IfBody(state, next), self.session)?;
        driver.push_body(body, self.session)
    }

    fn finish_if(&mut self, mut state: IfState) -> Result<(), Error> {
        let outcome = Self::copy_labels(self.session, &self.labels)?;
        self.session.push_temporary(&mut state.outcomes, outcome)?;
        let labels = Self::join_labels(&state.outcomes);
        let bytes = (labels.capacity() as u64)
            .checked_mul(size_of::<Option<u32>>() as u64)
            .ok_or_else(|| Error::internal("joined label buffer size overflow"))?;
        if bytes != 0 {
            self.session.allocate_temporary(bytes)?;
        }
        if self.in_function && !self.global_declarations.is_empty() {
            self.clear_assigned_labels(&[state.statement])?;
        }
        self.labels = labels;
        let target = self.current_target()?;
        for jump in state.exits {
            self.patch_jump(jump, target)?;
        }
        Ok(())
    }

    fn finish_loop(&mut self, state: LoopState, context: LoopContext) -> Result<(), Error> {
        self.labels = state.entry_labels;
        self.clear_assigned_labels(&[state.statement])?;
        let drop = self.current_target()?;
        if let Some(iterator) = state.iterator {
            self.emit_synthetic(Instruction::IterDrop { iterator })?;
        }
        let end = self.current_target()?;
        for jump in context.break_jumps {
            self.patch_jump(jump, drop)?;
        }
        if state.iterator.is_some() && end != drop + 1 {
            return Err(Error::internal("iterator drop target is inconsistent"));
        }
        Ok(())
    }

    fn begin_try_handler(&mut self, driver: &mut Driver, mut state: TryState) -> Result<(), Error> {
        let (body, binding, handler_body) = {
            let StatementKind::Try { body, handlers, .. } =
                &self.syntax.statement(state.statement).kind
            else {
                return Err(Error::internal("try continuation is invalid"));
            };
            let handler = handlers
                .get(state.handler)
                .ok_or_else(|| Error::internal("exception handler is missing"))?;
            (body, handler.binding.as_deref(), &handler.body)
        };
        self.labels = Self::copy_labels(self.session, &state.entry_labels)?;
        self.clear_assigned_labels(body)?;
        if let Some(name) = binding {
            self.set_label(name, None)?;
        }
        let target = self.current_target()?;
        state.handler_target = Some(target);
        if let Some(name) = binding {
            let binding = self.exception_binding(name)?;
            self.emit_synthetic(Instruction::BindException {
                error_slot: state.error_slot,
                binding,
            })?;
        }
        self.session
            .push_temporary(&mut self.error_scopes, state.error_slot)?;
        driver.task(StatementTask::TryHandler(state), self.session)?;
        driver.push_body(handler_body, self.session)
    }

    fn finish_try(&mut self, state: TryState) -> Result<(), Error> {
        let StatementKind::Try {
            body,
            handlers,
            else_body,
            finally_body,
        } = &self.syntax.statement(state.statement).kind
        else {
            return Err(Error::internal("try continuation is invalid"));
        };
        self.labels = state.entry_labels;
        self.clear_assigned_labels(body)?;
        for handler in handlers {
            if let Some(name) = &handler.binding {
                self.set_label(name, None)?;
            }
            self.clear_assigned_labels(&handler.body)?;
        }
        self.clear_assigned_labels(else_body)?;
        self.clear_assigned_labels(finally_body)?;
        Ok(())
    }

    fn begin_try_end(&mut self, driver: &mut Driver, mut state: TryState) -> Result<(), Error> {
        let (else_body, finally_body) = {
            let StatementKind::Try {
                else_body,
                finally_body,
                ..
            } = &self.syntax.statement(state.statement).kind
            else {
                return Err(Error::internal("try continuation is invalid"));
            };
            (else_body, finally_body)
        };
        if !finally_body.is_empty() {
            let finally_target = self.current_target()?;
            state.finally_target = Some(finally_target);
            if else_body.is_empty() {
                let body_exit = state
                    .body_exit
                    .ok_or_else(|| Error::internal("try body exit is missing"))?;
                self.patch_jump(body_exit, finally_target)?;
            }
            if let Some(exit) = state.else_exit {
                self.patch_jump(exit, finally_target)?;
            }
            for exit in state.handler_exits.iter().copied() {
                self.patch_jump(exit, finally_target)?;
            }
            self.labels = Self::copy_labels(self.session, &state.entry_labels)?;
            let StatementKind::Try {
                body,
                handlers,
                else_body,
                ..
            } = &self.syntax.statement(state.statement).kind
            else {
                return Err(Error::internal("try continuation is invalid"));
            };
            self.clear_assigned_labels(body)?;
            for handler in handlers {
                self.clear_assigned_labels(&handler.body)?;
            }
            self.clear_assigned_labels(else_body)?;
            self.session
                .push_temporary(&mut self.error_scopes, state.error_slot)?;
            driver.task(StatementTask::TryFinally(state), self.session)?;
            driver.push_body(finally_body, self.session)
        } else {
            let end = self.current_target()?;
            for exit in state.handler_exits.iter().copied() {
                self.patch_jump(exit, end)?;
            }
            if else_body.is_empty() {
                let body_exit = state
                    .body_exit
                    .ok_or_else(|| Error::internal("try body exit is missing"))?;
                self.patch_jump(body_exit, end)?;
            }
            self.finish_try(state)
        }
    }

    fn begin_try_else(&mut self, driver: &mut Driver, mut state: TryState) -> Result<(), Error> {
        let else_body = {
            let StatementKind::Try { else_body, .. } = &self.syntax.statement(state.statement).kind
            else {
                return Err(Error::internal("try continuation is invalid"));
            };
            else_body
        };
        let else_target = self.current_target()?;
        let body_exit = state
            .body_exit
            .ok_or_else(|| Error::internal("try body exit is missing"))?;
        self.patch_jump(body_exit, else_target)?;
        self.labels = state
            .body_labels
            .take()
            .ok_or_else(|| Error::internal("try body labels are missing"))?;
        if else_body.is_empty() {
            state.after_else = Some(self.current_target()?);
            self.begin_try_end(driver, state)
        } else {
            driver.task(StatementTask::TryElse(state), self.session)?;
            driver.push_body(else_body, self.session)
        }
    }

    fn complete_body(&mut self, driver: &mut Driver, task: StatementTask) -> Result<(), Error> {
        match task {
            StatementTask::AssignmentElse(state) => self.finish_if(state),
            StatementTask::IfBody(mut state, next_branch) => {
                let outcome = Self::copy_labels(self.session, &self.labels)?;
                self.session.push_temporary(&mut state.outcomes, outcome)?;
                let (branch_count, has_else) = {
                    let StatementKind::If {
                        branches,
                        else_body,
                    } = &self.syntax.statement(state.statement).kind
                    else {
                        return Err(Error::internal("if continuation is invalid"));
                    };
                    (branches.len(), !else_body.is_empty())
                };
                if state.branch + 1 < branch_count || has_else {
                    let exit = self.emit_synthetic(Instruction::Jump { target: 0 })?;
                    self.session.push_temporary(&mut state.exits, exit)?;
                }
                let target = self.current_target()?;
                self.patch_jump(next_branch, target)?;
                state.branch += 1;
                if state.branch < branch_count {
                    self.schedule_if_branch(driver, state)
                } else {
                    self.labels = Self::copy_labels(self.session, &state.entry_labels)?;
                    if has_else {
                        let else_body = {
                            let StatementKind::If { else_body, .. } =
                                &self.syntax.statement(state.statement).kind
                            else {
                                return Err(Error::internal("if continuation is invalid"));
                            };
                            else_body
                        };
                        driver.task(StatementTask::IfElse(state), self.session)?;
                        driver.push_body(else_body, self.session)
                    } else {
                        self.labels = Self::copy_labels(self.session, &state.entry_labels)?;
                        self.finish_if(state)
                    }
                }
            }
            StatementTask::IfElse(state) => self.finish_if(state),
            StatementTask::WhileBody(state) => {
                let context = self
                    .loops
                    .pop()
                    .ok_or_else(|| Error::internal("loop context is missing"))?;
                self.emit_synthetic(Instruction::Jump {
                    target: state.start,
                })?;
                let normal_exit = self.current_target()?;
                self.patch_jump(state.exit, normal_exit)?;
                self.labels = Self::copy_labels(self.session, &state.head_labels)?;
                let else_body = {
                    let StatementKind::While { else_body, .. } =
                        &self.syntax.statement(state.statement).kind
                    else {
                        return Err(Error::internal("while continuation is invalid"));
                    };
                    else_body
                };
                if else_body.is_empty() {
                    self.finish_loop(state, context)
                } else {
                    driver.task(StatementTask::WhileElse(state, context), self.session)?;
                    driver.push_body(else_body, self.session)
                }
            }
            StatementTask::WhileElse(state, context) => self.finish_loop(state, context),
            StatementTask::ForBody(state) => {
                let context = self
                    .loops
                    .pop()
                    .ok_or_else(|| Error::internal("loop context is missing"))?;
                self.emit_synthetic(Instruction::Jump {
                    target: state.start,
                })?;
                let normal_exit = self.current_target()?;
                self.patch_loop_no_value(state.exit, normal_exit)?;
                self.labels = Self::copy_labels(self.session, &state.head_labels)?;
                let else_body = {
                    let StatementKind::For { else_body, .. } =
                        &self.syntax.statement(state.statement).kind
                    else {
                        return Err(Error::internal("for continuation is invalid"));
                    };
                    else_body
                };
                if else_body.is_empty() {
                    self.finish_loop(state, context)
                } else {
                    driver.task(StatementTask::ForElse(state, context), self.session)?;
                    driver.push_body(else_body, self.session)
                }
            }
            StatementTask::ForElse(state, context) => self.finish_loop(state, context),
            StatementTask::TryBody(mut state) => {
                let (handlers, else_body, finally_body) = {
                    let StatementKind::Try {
                        handlers,
                        else_body,
                        finally_body,
                        ..
                    } = &self.syntax.statement(state.statement).kind
                    else {
                        return Err(Error::internal("try continuation is invalid"));
                    };
                    (handlers, else_body, finally_body)
                };
                state.body_labels = Some(Self::copy_labels(self.session, &self.labels)?);
                let body_end = self.current_target()?;
                state.body_end = Some(body_end);
                state.body_exit = Some(if !finally_body.is_empty() && else_body.is_empty() {
                    self.emit_synthetic(Instruction::EnterFinally {
                        target: 0,
                        error_slot: state.error_slot,
                    })?
                } else {
                    self.emit_synthetic(Instruction::Jump { target: 0 })?
                });
                if handlers.is_empty() {
                    self.begin_try_else(driver, state)
                } else {
                    self.begin_try_handler(driver, state)
                }
            }
            StatementTask::TryHandler(mut state) => {
                self.error_scopes.pop();
                let filters = {
                    let StatementKind::Try { handlers, .. } =
                        &self.syntax.statement(state.statement).kind
                    else {
                        return Err(Error::internal("try continuation is invalid"));
                    };
                    handlers
                        .get(state.handler)
                        .ok_or_else(|| Error::internal("exception handler is missing"))?
                        .filters
                        .as_deref()
                };
                let target = state
                    .handler_target
                    .ok_or_else(|| Error::internal("exception handler target is missing"))?;
                let body_start = state.body_start;
                let body_end = state
                    .body_end
                    .ok_or_else(|| Error::internal("try body end is missing"))?;
                match filters {
                    Some(filters) => {
                        for kind in filters.iter().copied() {
                            self.add_exception_handler(
                                body_start,
                                body_end,
                                target,
                                state.error_slot,
                                ExceptionFilter::Kind(kind),
                                false,
                            )?;
                        }
                    }
                    None => self.add_exception_handler(
                        body_start,
                        body_end,
                        target,
                        state.error_slot,
                        ExceptionFilter::Any,
                        false,
                    )?,
                }
                let has_finally = match &self.syntax.statement(state.statement).kind {
                    StatementKind::Try { finally_body, .. } => !finally_body.is_empty(),
                    _ => return Err(Error::internal("try continuation is invalid")),
                };
                let exit = if has_finally {
                    self.emit_synthetic(Instruction::EnterFinally {
                        target: 0,
                        error_slot: state.error_slot,
                    })?
                } else {
                    self.emit_synthetic(Instruction::Jump { target: 0 })?
                };
                self.session
                    .push_temporary(&mut state.handler_exits, exit)?;
                self.labels = Self::copy_labels(self.session, &state.entry_labels)?;
                let handler_body = {
                    let StatementKind::Try { handlers, .. } =
                        &self.syntax.statement(state.statement).kind
                    else {
                        return Err(Error::internal("try continuation is invalid"));
                    };
                    &handlers
                        .get(state.handler)
                        .ok_or_else(|| Error::internal("exception handler is missing"))?
                        .body
                };
                self.clear_assigned_labels(handler_body)?;
                state.handler += 1;
                let handler_count = match &self.syntax.statement(state.statement).kind {
                    StatementKind::Try { handlers, .. } => handlers.len(),
                    _ => return Err(Error::internal("try continuation is invalid")),
                };
                if state.handler < handler_count {
                    self.begin_try_handler(driver, state)
                } else {
                    self.begin_try_else(driver, state)
                }
            }
            StatementTask::TryElse(mut state) => {
                state.after_else = Some(self.current_target()?);
                let finally_body = match &self.syntax.statement(state.statement).kind {
                    StatementKind::Try { finally_body, .. } => finally_body,
                    _ => return Err(Error::internal("try continuation is invalid")),
                };
                if !finally_body.is_empty() {
                    state.else_exit = Some(self.emit_synthetic(Instruction::EnterFinally {
                        target: 0,
                        error_slot: state.error_slot,
                    })?);
                }
                self.begin_try_end(driver, state)
            }
            StatementTask::TryFinally(state) => {
                self.error_scopes.pop();
                let finish = self.emit_synthetic(Instruction::FinishFinally { next: 0 })?;
                let end = self.current_target()?;
                self.patch_jump(finish, end)?;
                let finally_target = state
                    .finally_target
                    .ok_or_else(|| Error::internal("finally target is missing"))?;
                let after_else = state
                    .after_else
                    .ok_or_else(|| Error::internal("try else boundary is missing"))?;
                self.add_exception_handler(
                    state.body_start,
                    after_else,
                    finally_target,
                    state.error_slot,
                    ExceptionFilter::Any,
                    true,
                )?;
                self.finish_try(state)
            }
        }
    }

    fn start_result_else_assignment(
        &mut self,
        driver: &mut Driver,
        statement: StatementId,
    ) -> Result<(), Error> {
        self.statement_context(statement);
        let (target, value, else_body) = {
            let StatementKind::Assignment {
                target,
                value,
                else_body: Some(body),
            } = &self.syntax.statement(statement).kind
            else {
                return Err(Error::internal("result-else assignment is invalid"));
            };
            (target, *value, body)
        };
        let label = self.expression_label(value)?;
        let entry_labels = Self::copy_labels(self.session, &self.labels)?;
        let prepared = match target {
            AssignmentTarget::Pattern(target) => PreparedAssignment::Pattern(*target),
            AssignmentTarget::Place(Place::Name(name)) => {
                PreparedAssignment::Name(Self::copy_string(self.session, name)?)
            }
            AssignmentTarget::Place(Place::Index { target, index }) => {
                let target = self.expression(*target)?;
                let index = self.expression(*index)?;
                PreparedAssignment::Index { target, index }
            }
            AssignmentTarget::Place(Place::Attribute { target, name }) => {
                let diagnostic_label = self.expression_label(*target)?;
                let target = self.expression(*target)?;
                let attribute = self.call_keyword(name)?;
                PreparedAssignment::Attribute {
                    target,
                    attribute,
                    diagnostic_label,
                }
            }
        };
        let generated = self.codegen_result_else(value)?;
        let value = generated.register;
        match prepared {
            PreparedAssignment::Pattern(target) => {
                self.bind_target(target, value)?;
                if let Target::Name(name) = self.syntax.target(target) {
                    self.set_label(name, label)?;
                }
            }
            PreparedAssignment::Name(name) => {
                self.store_name(&name, value, false)?;
                self.set_label(&name, label)?;
            }
            PreparedAssignment::Index { target, index } => {
                self.emit(Instruction::SetIndex {
                    target,
                    index,
                    value,
                })?;
            }
            PreparedAssignment::Attribute {
                target,
                attribute,
                diagnostic_label,
            } => {
                self.emit(Instruction::SetAttribute {
                    target,
                    attribute,
                    value,
                    diagnostic_label,
                })?;
            }
        }
        let normal_labels = Self::copy_labels(self.session, &self.labels)?;
        let normal_exit = self.emit_synthetic(Instruction::Jump { target: 0 })?;
        let vacuum_target = self.current_target()?;
        let terminal_call = generated
            .terminal_call
            .ok_or_else(|| Error::internal("terminal result call is missing"))?;
        self.update_call_continuation(terminal_call, |continuation| {
            continuation.on_vacuum = VacuumAction::Branch {
                next: vacuum_target,
            };
        })?;
        let mut state = IfState {
            statement,
            branch: 0,
            entry_labels,
            outcomes: Vec::new(),
            exits: Vec::new(),
        };
        self.session
            .push_temporary(&mut state.outcomes, normal_labels)?;
        self.session.push_temporary(&mut state.exits, normal_exit)?;
        self.labels = Self::copy_labels(self.session, &state.entry_labels)?;
        driver.task(StatementTask::AssignmentElse(state), self.session)?;
        driver.push_body(else_body, self.session)
    }

    fn start_if(&mut self, driver: &mut Driver, statement: StatementId) -> Result<(), Error> {
        self.statement_context(statement);
        let state = IfState {
            statement,
            branch: 0,
            entry_labels: Self::copy_labels(self.session, &self.labels)?,
            outcomes: Vec::new(),
            exits: Vec::new(),
        };
        self.schedule_if_branch(driver, state)
    }

    fn start_while(&mut self, driver: &mut Driver, statement: StatementId) -> Result<(), Error> {
        self.statement_context(statement);
        let StatementKind::While { test, body, .. } = &self.syntax.statement(statement).kind else {
            return Err(Error::internal("while statement is invalid"));
        };
        let entry_labels = Self::copy_labels(self.session, &self.labels)?;
        self.clear_assigned_labels(body)?;
        let head_labels = Self::copy_labels(self.session, &self.labels)?;
        let start = self.current_target()?;
        let source = self.expression(*test)?;
        let exit = self.emit(Instruction::JumpIfFalse {
            src: source,
            target: 0,
        })?;
        self.session.push_temporary(
            &mut self.loops,
            LoopContext {
                continue_target: start,
                break_jumps: Vec::new(),
            },
        )?;
        driver.task(
            StatementTask::WhileBody(LoopState {
                statement,
                entry_labels,
                head_labels,
                start,
                exit,
                iterator: None,
            }),
            self.session,
        )?;
        driver.push_body(body, self.session)
    }

    fn start_for(&mut self, driver: &mut Driver, statement: StatementId) -> Result<(), Error> {
        self.statement_context(statement);
        let StatementKind::For {
            target,
            source,
            body,
            ..
        } = &self.syntax.statement(statement).kind
        else {
            return Err(Error::internal("for statement is invalid"));
        };
        let source = *source;
        let diagnostic_label = match source {
            ForSource::In(_) => None,
            ForSource::By(expression) => self.expression_label(expression)?,
        };
        let entry_labels = Self::copy_labels(self.session, &self.labels)?;
        self.clear_target_labels(*target)?;
        self.clear_assigned_labels(body)?;
        let head_labels = Self::copy_labels(self.session, &self.labels)?;
        let evaluated = self.expression(source.expression())?;
        let (source, iterator) = match source {
            ForSource::In(_) => {
                let iterator = self.code.iterator_count;
                self.code.iterator_count = self
                    .code
                    .iterator_count
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("iterator index overflow"))?;
                self.emit(Instruction::IterReset { iterator })?;
                (evaluated, Some(iterator))
            }
            ForSource::By(_) => {
                let producer = self.temporary()?;
                self.emit(Instruction::Move {
                    dst: producer,
                    src: evaluated,
                })?;
                self.emit(Instruction::CheckProducer { source: producer })?;
                (producer, None)
            }
        };
        let start = self.current_target()?;
        let destination = match self.syntax.target(*target) {
            Target::Name(name) if !self.in_function => match self.variable(name)? {
                Some(index) => index,
                None => self.define_variable(name)?,
            },
            Target::Name(_) | Target::Tuple(_) => self.temporary()?,
        };
        let continuation = CallContinuation {
            on_value: ValueRoute {
                destination,
                next: 0,
            },
            on_vacuum: VacuumAction::Branch { next: 0 },
        };
        let next = match iterator {
            Some(iterator) => self.emit(Instruction::IterNext {
                iterator,
                source,
                continuation,
            })?,
            None => {
                let arguments_start = u32::try_from(self.code.call_operands.len())
                    .map_err(|_| Error::internal("producer argument index overflow"))?;
                self.emit(Instruction::Call {
                    continuation,
                    target: source,
                    arguments_start,
                    arguments_len: 0,
                    diagnostic_label,
                })?
            }
        };
        let item_target = self.current_target()?;
        self.patch_loop_value(next, item_target)?;
        if self.in_function || matches!(self.syntax.target(*target), Target::Tuple(_)) {
            self.bind_target(*target, destination)?;
        }
        self.session.push_temporary(
            &mut self.loops,
            LoopContext {
                continue_target: start,
                break_jumps: Vec::new(),
            },
        )?;
        driver.task(
            StatementTask::ForBody(LoopState {
                statement,
                entry_labels,
                head_labels,
                start,
                exit: next,
                iterator,
            }),
            self.session,
        )?;
        driver.push_body(body, self.session)
    }

    fn start_try(&mut self, driver: &mut Driver, statement: StatementId) -> Result<(), Error> {
        self.statement_context(statement);
        let body = match &self.syntax.statement(statement).kind {
            StatementKind::Try { body, .. } => body,
            _ => return Err(Error::internal("try statement is invalid")),
        };
        let entry_labels = Self::copy_labels(self.session, &self.labels)?;
        let error_slot = self.code.error_count;
        self.code.error_count = self
            .code
            .error_count
            .checked_add(1)
            .ok_or_else(|| Error::internal("exception slot index overflow"))?;
        let body_start = self.current_target()?;
        driver.task(
            StatementTask::TryBody(TryState {
                statement,
                entry_labels,
                error_slot,
                body_start,
                body_labels: None,
                body_end: None,
                body_exit: None,
                handler_exits: Vec::new(),
                handler: 0,
                handler_target: None,
                after_else: None,
                else_exit: None,
                finally_target: None,
            }),
            self.session,
        )?;
        driver.push_body(body, self.session)
    }

    fn start_function(
        &mut self,
        driver: Driver,
        suspended: &mut Vec<Suspended>,
        statement: StatementId,
    ) -> Result<Driver, Error> {
        self.statement_context(statement);
        let (parameters, decorators, return_annotation, body, nodes, name) = {
            let StatementKind::Function {
                name,
                parameters,
                decorators,
                return_annotation,
                body,
                nodes,
                ..
            } = &self.syntax.statement(statement).kind
            else {
                return Err(Error::internal("function statement is invalid"));
            };
            (
                parameters,
                decorators,
                return_annotation,
                body,
                *nodes,
                name,
            )
        };
        let mut decorator_registers = Vec::new();
        for decorator in decorators {
            let register = self.expression(*decorator)?;
            self.session
                .push_temporary(&mut decorator_registers, register)?;
            self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
        }
        let contracts_start = self.code.contract_operands.len() as u32;
        for parameter in &parameters.ordinary {
            let contract = match &parameter.annotation {
                Some(annotation) => self.contract_operand(annotation)?,
                None => Self::omitted_contract(),
            };
            self.session
                .allocate_temporary(size_of::<ContractOperand>() as u64)?;
            self.code.contract_operands.push(contract);
        }
        for parameter in [&parameters.varargs, &parameters.kwargs]
            .into_iter()
            .flatten()
        {
            let contract = match &parameter.annotation {
                Some(annotation) => self.contract_operand(annotation)?,
                None => Self::omitted_contract(),
            };
            self.session
                .allocate_temporary(size_of::<ContractOperand>() as u64)?;
            self.code.contract_operands.push(contract);
        }
        let return_contract = match return_annotation {
            Some(annotation) => self.contract_operand(annotation)?,
            None => Self::omitted_contract(),
        };
        self.code.contract_operands.push(return_contract);
        let contracts_len = self.code.contract_operands.len() as u32 - contracts_start;
        let mut defaults = Vec::new();
        for parameter in &parameters.ordinary {
            if let Some(default) = parameter.default {
                let register = self.expression(default)?;
                self.session.push_temporary(&mut defaults, register)?;
                self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
            }
        }
        let defaults_start = self.code.native_arguments.len() as u32;
        for register in defaults.iter().copied() {
            self.session.work(1)?;
            self.code.native_arguments.push(register);
        }
        let defaults_len = defaults.len();
        let definition = self.session.functions.len() as u32;
        self.session
            .functions
            .try_reserve(1)
            .map_err(|_| Error::internal("function definition allocation failed"))?;
        let placeholder_name = Self::copy_string(self.session, name)?;
        self.session.functions.push(FunctionDefinition {
            name: placeholder_name,
            parameters: Vec::new(),
            parameter_labels: Vec::new(),
            required: 0,
            varargs: None,
            varargs_name: None,
            kwargs: None,
            kwargs_name: None,
            captures: Vec::new(),
            return_label: None,
            code: CodeUnit::default(),
        });
        let mut parameter_labels = Vec::new();
        for parameter in &parameters.ordinary {
            let label = parameter
                .annotation
                .as_ref()
                .map(|annotation| self.session.intern_diagnostic_label(annotation.source()))
                .transpose()?;
            self.session.push_temporary(&mut parameter_labels, label)?;
        }
        for parameter in [&parameters.varargs, &parameters.kwargs]
            .into_iter()
            .flatten()
        {
            let label = parameter
                .annotation
                .as_ref()
                .map(|annotation| self.session.intern_diagnostic_label(annotation.source()))
                .transpose()?;
            self.session.push_temporary(&mut parameter_labels, label)?;
        }
        let mut globals = Vec::new();
        if let Some(root_globals) = &self.globals {
            for (name, register, label) in root_globals {
                if self.code.variables.contains(name) {
                    continue;
                }
                let name = Self::copy_string(self.session, name)?;
                self.session
                    .push_temporary(&mut globals, (name, *register, *label))?;
            }
        }
        for (index, (name, register)) in self
            .code
            .variables
            .iter()
            .zip(self.code.variable_registers.iter().copied())
            .enumerate()
        {
            let name = Self::copy_string(self.session, name)?;
            self.session
                .push_temporary(&mut globals, (name, register, self.labels[index]))?;
        }
        let mut outer_scopes = Vec::new();
        if self.in_function {
            let scope = Self::copy_outer_scope(
                self.session,
                &self.code.variables,
                &self.labels,
                &self.global_declarations,
            )?;
            self.session.push_temporary(&mut outer_scopes, scope)?;
            for scope in &self.outer_scopes {
                let copied = Self::copy_outer_scope(
                    self.session,
                    &scope.locals,
                    &scope.labels,
                    &scope.globals,
                )?;
                self.session.push_temporary(&mut outer_scopes, copied)?;
            }
        }
        self.session.reserve_temporary(suspended)?;
        let (code, receipts) = reserve_code(nodes, self.session)?;
        let build = FunctionBuild {
            statement,
            definition,
            parameter_labels,
            decorator_registers,
            return_contract,
            defaults_start,
            defaults_len,
            contracts_start,
            contracts_len,
        };
        let parent = self.take_storage();
        suspended.push(Suspended {
            storage: parent,
            driver,
            function: build,
        });
        self.restore_storage(GeneratorStorage {
            code,
            receipts,
            loops: Vec::new(),
            comprehension_scopes: Vec::new(),
            globals: Some(globals),
            outer_scopes,
            global_declarations: Vec::new(),
            nonlocal_declarations: Vec::new(),
            captures: Vec::new(),
            labels: Vec::new(),
            capture_labels: Vec::new(),
            in_function: true,
            current_line: 0,
            current_statement_line: None,
            statement_pending: false,
            error_scopes: Vec::new(),
        });
        self.predeclare_declarations(body)?;
        let parameters = match &self.syntax.statement(statement).kind {
            StatementKind::Function { parameters, .. } => parameters,
            _ => return Err(Error::internal("function statement is invalid")),
        };
        for parameter in &parameters.ordinary {
            if self.declared_global(&parameter.name) || self.declared_nonlocal(&parameter.name) {
                return Err(Error::syntax(
                    "parameter conflicts with a scope declaration",
                ));
            }
            self.define_variable(&parameter.name)?;
        }
        for parameter in [&parameters.varargs, &parameters.kwargs]
            .into_iter()
            .flatten()
        {
            if self.declared_global(&parameter.name) || self.declared_nonlocal(&parameter.name) {
                return Err(Error::syntax(
                    "parameter conflicts with a scope declaration",
                ));
            }
            self.define_variable(&parameter.name)?;
        }
        let labels = &suspended
            .last()
            .ok_or_else(|| Error::internal("suspended function is missing"))?
            .function
            .parameter_labels;
        for (index, label) in labels.iter().copied().enumerate() {
            self.labels[index] = label;
        }
        let parameter_names = Self::copy_strings(self.session, &self.code.variables)?;
        self.validate_declaration_order(body, &parameter_names)?;
        self.predeclare_statements(body)?;
        Driver::new(body, self.session)
    }

    pub(super) fn schema_statement(
        &mut self,
        name: &str,
        factory: Option<&str>,
        fields: &[SchemaFieldNode],
    ) -> Result<(), Error> {
        let fields_start = self.code.field_operands.len() as u32;
        let mut label_fields = Vec::new();
        for field in fields {
            let name_register = self.text_operand(&field.name)?;
            let contract = match &field.annotation {
                Some(annotation) => self.contract_operand(annotation)?,
                None => ContractOperand {
                    kind: ContractOperandKind::Atom(ContractTag::Any),
                    label: None,
                },
            };
            self.session
                .allocate_temporary(size_of::<FieldOperand>() as u64)?;
            if let Some(label) = contract.label {
                label_fields.push((field.name.clone(), label));
            }
            self.code.field_operands.push(FieldOperand {
                name: name_register,
                contract,
            });
        }
        let fields_len = self.code.field_operands.len() as u32 - fields_start;
        let schema = self.temporary()?;
        self.emit(Instruction::MakeSchema {
            dst: schema,
            fields_start,
            fields_len,
        })?;
        let label = self.session.intern_schema_label(name, label_fields)?;
        let Some(factory) = factory else {
            self.store_name(name, schema, false)?;
            self.set_label(name, Some(label))?;
            return Ok(());
        };

        let mut defaults = Vec::new();
        for field in fields {
            if let Some(default) = field.default {
                let register = self.expression(default)?;
                self.session.push_temporary(&mut defaults, register)?;
                self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
            }
        }
        let defaults_start = self.code.native_arguments.len() as u32;
        for register in defaults.iter().copied() {
            self.session.work(1)?;
            self.code.native_arguments.push(register);
        }
        let defaults_len = defaults.len();
        let contracts_start = self.code.contract_operands.len() as u32;
        for _ in 0..fields.len() + 1 {
            self.session
                .allocate_temporary(size_of::<ContractOperand>() as u64)?;
            self.code.contract_operands.push(Self::omitted_contract());
        }
        let contracts_len = self.code.contract_operands.len() as u32 - contracts_start;
        let definition_index = u32::try_from(self.session.functions.len())
            .map_err(|_| Error::internal("function definition index overflow"))?;
        self.session
            .functions
            .try_reserve(1)
            .map_err(|_| Error::internal("function definition allocation failed"))?;
        let definition = self.build_via_factory(factory, fields, Some(label))?;
        self.session.functions.push(definition);
        let captures_start = u32::try_from(self.code.cell_operands.len())
            .map_err(|_| Error::internal("capture operand index overflow"))?;
        self.session.work(1)?;
        self.code.cell_operands.push(CaptureOperand::Value(schema));
        let value = self.temporary()?;
        self.emit(Instruction::MakeFunction {
            dst: value,
            definition: definition_index,
            defaults_start,
            defaults_len: defaults_len as u32,
            captures_start,
            captures_len: 1,
            contracts_start,
            contracts_len,
        })?;
        self.store_name(name, schema, false)?;
        self.set_label(name, Some(label))?;
        self.store_name(factory, value, false)?;
        Ok(())
    }

    fn build_via_factory(
        &mut self,
        factory: &str,
        fields: &[SchemaFieldNode],
        diagnostic_label: Option<u32>,
    ) -> Result<FunctionDefinition, Error> {
        let nodes = fields
            .len()
            .checked_add(1)
            .ok_or_else(|| Error::internal("factory node count overflow"))?;
        let (code, receipts) = reserve_code(nodes, self.session)?;
        let mut child = CodeGenerator {
            session: &mut *self.session,
            syntax: self.syntax,
            code,
            receipts,
            loops: Vec::new(),
            comprehension_scopes: Vec::new(),
            globals: None,
            outer_scopes: Vec::new(),
            global_declarations: Vec::new(),
            nonlocal_declarations: Vec::new(),
            captures: Vec::new(),
            labels: Vec::new(),
            capture_labels: Vec::new(),
            in_function: true,
            current_line: self.current_line,
            current_statement_line: None,
            statement_pending: false,
            error_scopes: Vec::new(),
        };
        let built = (|| {
            let mut parameters = Vec::new();
            parameters
                .try_reserve_exact(fields.len())
                .map_err(|_| Error::internal("factory parameter metadata allocation failed"))?;
            for field in fields {
                child.define_variable(&field.name)?;
                parameters.push(field.name.clone());
            }
            let entries_start = u32::try_from(child.code.native_arguments.len())
                .map_err(|_| Error::internal("factory dict operand index overflow"))?;
            for (index, field) in fields.iter().enumerate() {
                let name = child.text_operand(&field.name)?;
                let value = child.temporary()?;
                child.emit_synthetic(Instruction::LoadCell {
                    dst: value,
                    cell: index as u32,
                })?;
                child.session.work(1)?;
                child.code.native_arguments.push(name);
                child.session.work(1)?;
                child.code.native_arguments.push(value);
            }
            let data = child.temporary()?;
            child.emit_synthetic(Instruction::BuildDict {
                dst: data,
                entries_start,
                entries_len: fields.len() as u32,
            })?;
            let schema = child.temporary()?;
            child.emit_synthetic(Instruction::LoadCell {
                dst: schema,
                cell: fields.len() as u32,
            })?;
            let arguments_start = u32::try_from(child.code.native_arguments.len())
                .map_err(|_| Error::internal("factory native argument index overflow"))?;
            for register in [schema, data] {
                child.session.work(1)?;
                child.code.native_arguments.push(register);
            }
            let output = child.temporary()?;
            let continuation = child.ordinary_continuation(output)?;
            child.emit_synthetic(Instruction::NativeCall {
                continuation,
                function: NativeFunction::Record,
                arguments_start,
                arguments_len: 2,
                arguments_valid: true,
                diagnostic_label,
            })?;
            child.emit_synthetic(Instruction::Return {
                source: Some(output),
            })?;
            let receipt = compute_liveness(&mut child.code, child.session)?;
            child.receipts.push(receipt);

            let required = fields
                .iter()
                .filter(|field| field.default.is_none())
                .count();
            let mut parameter_labels = Vec::new();
            parameter_labels
                .try_reserve_exact(fields.len())
                .map_err(|_| Error::internal("factory label metadata allocation failed"))?;
            parameter_labels.resize(fields.len(), None);
            let mut captures = Vec::new();
            captures
                .try_reserve_exact(1)
                .map_err(|_| Error::internal("factory capture metadata allocation failed"))?;
            captures.push(String::new());
            let metadata_bytes = size_of::<FunctionDefinition>() as u64
                + (fields.len() + 1) as u64 * VARIABLE_SLOT_BYTES
                + fields.len() as u64 * size_of::<Option<u32>>() as u64
                + VARIABLE_SLOT_BYTES
                + NATIVE_ARGUMENT_BYTES
                + factory.len() as u64
                + parameters.iter().map(|name| name.len() as u64).sum::<u64>();
            let receipt = child.session.allocate_persistent(metadata_bytes)?;
            child.receipts.push(receipt);
            Ok(FunctionDefinition {
                name: factory.to_owned(),
                parameters,
                parameter_labels,
                required,
                varargs: None,
                varargs_name: None,
                kwargs: None,
                kwargs_name: None,
                captures,
                return_label: None,
                code: std::mem::take(&mut child.code),
            })
        })();
        match built {
            Ok(function) => {
                self.receipts.extend(child.receipts);
                Ok(function)
            }
            Err(error) => {
                for value in child.code.constants.drain(..) {
                    child.session.meter.release_value(value)?;
                }
                for receipt in child.receipts.drain(..) {
                    child.session.meter.release_scratch(receipt);
                }
                Err(error)
            }
        }
    }

    fn finish_function(&mut self, suspended: &mut Vec<Suspended>) -> Result<Driver, Error> {
        let frame = suspended
            .pop()
            .ok_or_else(|| Error::internal("suspended function is missing"))?;
        let build = frame.function;
        let child = (|| {
            let StatementKind::Function {
                name, parameters, ..
            } = &self.syntax.statement(build.statement).kind
            else {
                return Err(Error::internal("function statement is invalid"));
            };
            self.emit_synthetic(Instruction::Return { source: None })?;
            let receipt = compute_liveness(&mut self.code, self.session)?;
            self.receipts.push(receipt);
            let parameter_count = parameters.ordinary.len()
                + usize::from(parameters.varargs.is_some())
                + usize::from(parameters.kwargs.is_some());
            let metadata_bytes = size_of::<FunctionDefinition>() as u64
                + (parameter_count + 1) as u64 * VARIABLE_SLOT_BYTES
                + parameter_count as u64 * size_of::<Option<u32>>() as u64
                + name.len() as u64
                + parameters
                    .ordinary
                    .iter()
                    .map(|parameter| parameter.name.len() as u64)
                    .sum::<u64>()
                + parameters
                    .varargs
                    .as_ref()
                    .map_or(0, |parameter| parameter.name.len()) as u64
                + parameters
                    .kwargs
                    .as_ref()
                    .map_or(0, |parameter| parameter.name.len()) as u64;
            let receipt = self.session.allocate_persistent(metadata_bytes)?;
            self.receipts.push(receipt);
            let mut names = Vec::new();
            names
                .try_reserve_exact(parameters.ordinary.len())
                .map_err(|_| Error::internal("function parameter metadata allocation failed"))?;
            for parameter in &parameters.ordinary {
                names.push(parameter.name.clone());
            }
            let required = parameters
                .ordinary
                .iter()
                .filter(|parameter| parameter.default.is_none())
                .count();
            let varargs = parameters
                .varargs
                .as_ref()
                .map(|_| parameters.ordinary.len());
            let kwargs = parameters
                .kwargs
                .as_ref()
                .map(|_| parameters.ordinary.len() + usize::from(parameters.varargs.is_some()));
            let function = FunctionDefinition {
                name: name.clone(),
                parameters: names,
                parameter_labels: build.parameter_labels,
                required,
                varargs,
                varargs_name: parameters
                    .varargs
                    .as_ref()
                    .map(|parameter| parameter.name.clone()),
                kwargs,
                kwargs_name: parameters
                    .kwargs
                    .as_ref()
                    .map(|parameter| parameter.name.clone()),
                captures: std::mem::take(&mut self.captures),
                return_label: build.return_contract.label,
                code: std::mem::take(&mut self.code),
            };
            Ok((function, std::mem::take(&mut self.receipts)))
        })();
        let (function, child_receipts) = match child {
            Ok(child) => child,
            Err(error) => {
                let cleanup = (|| {
                    for value in self.code.constants.drain(..) {
                        self.session.meter.release_value(value)?;
                    }
                    for receipt in self.receipts.drain(..) {
                        self.session.meter.release_scratch(receipt);
                    }
                    Ok::<(), Error>(())
                })();
                self.restore_storage(frame.storage);
                cleanup?;
                return Err(error);
            }
        };
        self.restore_storage(frame.storage);
        self.receipts.extend(child_receipts);
        let captures_start = self.code.cell_operands.len() as u32;
        let captures = (|| {
            for capture in &function.captures {
                let cell = self
                    .local_or_captured_cell(capture)?
                    .ok_or_else(|| Error::internal("closure capture source is missing"))?;
                self.session.work(1)?;
                self.code.cell_operands.push(CaptureOperand::Cell(cell));
            }
            Ok::<u32, Error>(function.captures.len() as u32)
        })();
        let captures_len = match captures {
            Ok(captures_len) => captures_len,
            Err(error) => {
                for value in function.code.constants.into_iter() {
                    self.session.meter.release_value(value)?;
                }
                return Err(error);
            }
        };
        self.session.functions[build.definition as usize] = function;
        let mut value = self.temporary()?;
        self.emit(Instruction::MakeFunction {
            dst: value,
            definition: build.definition,
            defaults_start: build.defaults_start,
            defaults_len: build.defaults_len as u32,
            captures_start,
            captures_len,
            contracts_start: build.contracts_start,
            contracts_len: build.contracts_len,
        })?;
        for decorator in build.decorator_registers.iter().rev().copied() {
            let arguments_start = self.code.call_operands.len() as u32;
            self.code.call_operands.push(CallOperand {
                register: value,
                kind: CallArgumentKind::Positional,
            });
            let dst = self.temporary()?;
            let continuation = self.ordinary_continuation(dst)?;
            self.emit(Instruction::Call {
                continuation,
                target: decorator,
                arguments_start,
                arguments_len: 1,
                diagnostic_label: None,
            })?;
            value = dst;
        }
        let name = match &self.syntax.statement(build.statement).kind {
            StatementKind::Function { name, .. } => name,
            _ => return Err(Error::internal("function statement is invalid")),
        };
        self.store_name(name, value, false)?;
        Ok(frame.driver)
    }

    fn cleanup_suspended(
        &mut self,
        mut suspended: Vec<Suspended>,
        error: Error,
    ) -> Result<(), Error> {
        loop {
            for value in self.code.constants.drain(..) {
                self.session.meter.release_value(value)?;
            }
            for receipt in self.receipts.drain(..) {
                self.session.meter.release_scratch(receipt);
            }
            let Some(frame) = suspended.pop() else {
                break;
            };
            self.restore_storage(frame.storage);
        }
        Err(error)
    }

    pub(super) fn statements(&mut self, statements: &[StatementId]) -> Result<(), Error> {
        let mut driver = Driver::new(statements, self.session)?;
        let mut suspended = Vec::new();
        let result = (|| {
            loop {
                if let Some(statement) = driver.next_statement()? {
                    match &self.syntax.statement(statement).kind {
                        StatementKind::Assignment {
                            else_body: Some(_), ..
                        } => self.start_result_else_assignment(&mut driver, statement)?,
                        StatementKind::If { .. } => self.start_if(&mut driver, statement)?,
                        StatementKind::While { .. } => self.start_while(&mut driver, statement)?,
                        StatementKind::For { .. } => self.start_for(&mut driver, statement)?,
                        StatementKind::Try { .. } => self.start_try(&mut driver, statement)?,
                        StatementKind::Function { .. } => {
                            driver = self.start_function(driver, &mut suspended, statement)?;
                        }
                        _ => self.statement(statement)?,
                    }
                    continue;
                }
                if driver
                    .sequences
                    .last()
                    .is_some_and(|sequence| sequence.index == sequence.statements.len())
                {
                    self.end_statement();
                    driver.sequences.pop();
                }
                if let Some(task) = driver.tasks.pop() {
                    self.complete_body(&mut driver, task)?;
                    continue;
                }
                if driver.sequences.is_empty() {
                    if suspended.is_empty() {
                        return Ok(());
                    }
                    driver = self.finish_function(&mut suspended)?;
                    self.end_statement();
                    continue;
                }
                return Err(Error::internal("statement driver is inconsistent"));
            }
        })();
        match result {
            Ok(()) => Ok(()),
            Err(error) => self.cleanup_suspended(suspended, error),
        }
    }
}
