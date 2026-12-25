use super::*;

impl CodeGenerator<'_, '_, '_> {
    fn copy_scope_string(session: &mut CompileSession<'_>, name: &str) -> Result<String, Error> {
        session.copy_temporary_string(name)
    }

    fn push_scope_name(
        session: &mut CompileSession<'_>,
        names: &mut Vec<String>,
        name: &str,
    ) -> Result<(), Error> {
        session.reserve_temporary(names)?;
        names.push(Self::copy_scope_string(session, name)?);
        Ok(())
    }

    fn copy_scope_names(
        session: &mut CompileSession<'_>,
        names: &[String],
    ) -> Result<Vec<String>, Error> {
        let mut copied = Vec::new();
        for name in names {
            Self::push_scope_name(session, &mut copied, name)?;
        }
        Ok(copied)
    }

    pub(super) fn predeclare_target(&mut self, target: impl TargetOperand) -> Result<(), Error> {
        let mut targets = Vec::new();
        self.session
            .push_temporary(&mut targets, target.target_id())?;
        while let Some(target) = targets.pop() {
            match self.syntax.target(target) {
                Target::Name(name) => self.declare_variable(name)?,
                Target::Tuple(children) => {
                    for child in children.iter().rev().copied() {
                        self.session.push_temporary(&mut targets, child)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn scope_read(&mut self, usage: &mut ScopeUse, name: &str) -> Result<(), Error> {
        self.session.work(1)?;
        if !usage.loaded.iter().any(|candidate| candidate == name) {
            Self::push_scope_name(self.session, &mut usage.loaded, name)?;
        }
        Ok(())
    }

    fn scope_contract(
        &mut self,
        usage: &mut ScopeUse,
        annotation: &ContractExpr,
    ) -> Result<(), Error> {
        if let ContractExpr::Schema(name) | ContractExpr::NullableSchema(name) = annotation {
            self.scope_read(usage, name)?;
        }
        Ok(())
    }

    pub(super) fn scope_write(&mut self, usage: &mut ScopeUse, name: &str) -> Result<(), Error> {
        self.session.work(1)?;
        if !usage.assigned.iter().any(|candidate| candidate == name) {
            Self::push_scope_name(self.session, &mut usage.assigned, name)?;
        }
        Ok(())
    }

    pub(super) fn scope_target(
        &mut self,
        usage: &mut ScopeUse,
        target: impl TargetOperand,
    ) -> Result<(), Error> {
        let mut targets = Vec::new();
        self.session
            .push_temporary(&mut targets, target.target_id())?;
        while let Some(target) = targets.pop() {
            match self.syntax.target(target) {
                Target::Name(name) => self.scope_write(usage, name)?,
                Target::Tuple(children) => {
                    for child in children.iter().rev().copied() {
                        self.session.push_temporary(&mut targets, child)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn predeclare_assignment_target(&mut self, target: &AssignmentTarget) -> Result<(), Error> {
        match target {
            AssignmentTarget::Pattern(target) => self.predeclare_target(*target),
            AssignmentTarget::Place(Place::Name(name)) => self.declare_variable(name),
            AssignmentTarget::Place(Place::Index { .. } | Place::Attribute { .. }) => Ok(()),
        }
    }

    fn scope_place(&mut self, usage: &mut ScopeUse, place: &Place) -> Result<(), Error> {
        match place {
            Place::Name(name) => self.scope_write(usage, name),
            Place::Index { target, index } => {
                self.scope_expression(usage, *target)?;
                self.scope_expression(usage, *index)
            }
            Place::Attribute { target, .. } => self.scope_expression(usage, *target),
        }
    }

    fn scope_assignment_target(
        &mut self,
        usage: &mut ScopeUse,
        target: &AssignmentTarget,
    ) -> Result<(), Error> {
        match target {
            AssignmentTarget::Pattern(target) => self.scope_target(usage, *target),
            AssignmentTarget::Place(place) => self.scope_place(usage, place),
        }
    }

    pub(super) fn scope_expression(
        &mut self,
        usage: &mut ScopeUse,
        expression: impl ExpressionOperand,
    ) -> Result<(), Error> {
        let mut tasks = Vec::new();
        self.session.push_temporary(
            &mut tasks,
            ScopeExpressionTask::Expression(expression.expression_id()),
        )?;
        while let Some(task) = tasks.pop() {
            let id = match task {
                ScopeExpressionTask::Expression(id) => id,
                ScopeExpressionTask::FString(id) => {
                    for part in self.syntax.fstring_parts(id).iter().rev() {
                        if let FStringPart::Expression(part) = part {
                            if let Some(spec) = part.spec {
                                self.session.push_temporary(
                                    &mut tasks,
                                    ScopeExpressionTask::FString(spec),
                                )?;
                            }
                            self.session.push_temporary(
                                &mut tasks,
                                ScopeExpressionTask::Expression(part.value),
                            )?;
                        }
                    }
                    continue;
                }
            };
            match self.syntax.expression(id) {
                Expression::Name(name) => self.scope_read(usage, name)?,
                Expression::Sequence { elements, .. } => {
                    for element in elements.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ScopeExpressionTask::Expression(element))?;
                    }
                }
                Expression::FString(parts) => self
                    .session
                    .push_temporary(&mut tasks, ScopeExpressionTask::FString(*parts))?,
                Expression::Dict { entries } => {
                    for (key, value) in entries.iter().rev() {
                        self.session
                            .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*value))?;
                        self.session
                            .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*key))?;
                    }
                }
                Expression::ListComprehension { element, clauses } => {
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*element))?;
                    for clause in clauses.iter().rev() {
                        for condition in clause.conditions.iter().rev().copied() {
                            self.session.push_temporary(
                                &mut tasks,
                                ScopeExpressionTask::Expression(condition),
                            )?;
                        }
                        self.session.push_temporary(
                            &mut tasks,
                            ScopeExpressionTask::Expression(clause.iterable),
                        )?;
                    }
                }
                Expression::DictComprehension {
                    key,
                    value,
                    clauses,
                } => {
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*value))?;
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*key))?;
                    for clause in clauses.iter().rev() {
                        for condition in clause.conditions.iter().rev().copied() {
                            self.session.push_temporary(
                                &mut tasks,
                                ScopeExpressionTask::Expression(condition),
                            )?;
                        }
                        self.session.push_temporary(
                            &mut tasks,
                            ScopeExpressionTask::Expression(clause.iterable),
                        )?;
                    }
                }
                Expression::Index { target, index } => {
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*index))?;
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*target))?;
                }
                Expression::GetAttribute { target, .. }
                | Expression::Len(target)
                | Expression::Not(target)
                | Expression::Negate(target) => self
                    .session
                    .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*target))?,
                Expression::Slice {
                    target,
                    start,
                    stop,
                    step,
                } => {
                    for bound in [step, stop, start].into_iter().flatten() {
                        self.session
                            .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*bound))?;
                    }
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*target))?;
                }
                Expression::NativeCall { arguments, .. } | Expression::Print { arguments } => {
                    for argument in arguments.iter().rev() {
                        self.session.push_temporary(
                            &mut tasks,
                            ScopeExpressionTask::Expression(argument.value),
                        )?;
                    }
                }
                Expression::Call { target, arguments } => {
                    for argument in arguments.iter().rev() {
                        self.session.push_temporary(
                            &mut tasks,
                            ScopeExpressionTask::Expression(argument.value),
                        )?;
                    }
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*target))?;
                }
                Expression::ResultElse { value, fallback } => {
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*fallback))?;
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*value))?;
                }
                Expression::Conditional {
                    value,
                    condition,
                    fallback,
                } => {
                    for expression in [*fallback, *value, *condition] {
                        self.session.push_temporary(
                            &mut tasks,
                            ScopeExpressionTask::Expression(expression),
                        )?;
                    }
                }
                Expression::And(left, right)
                | Expression::Or(left, right)
                | Expression::Add(left, right)
                | Expression::Subtract(left, right)
                | Expression::Multiply(left, right)
                | Expression::FloorDivide(left, right)
                | Expression::Divide(left, right)
                | Expression::Modulo(left, right)
                | Expression::Power(left, right)
                | Expression::Compare(left, right, _) => {
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*right))?;
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*left))?;
                }
                Expression::Contains {
                    item, container, ..
                } => {
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*container))?;
                    self.session
                        .push_temporary(&mut tasks, ScopeExpressionTask::Expression(*item))?;
                }
                Expression::None
                | Expression::Bool(_)
                | Expression::Integer(_)
                | Expression::Float(_)
                | Expression::String(_) => {}
            }
        }
        Ok(())
    }

    pub(super) fn validate_declaration_order(
        &mut self,
        statements: &[StatementId],
        parameters: &[String],
    ) -> Result<(), Error> {
        let mut usage = ScopeUse::default();
        self.validate_declaration_statements(statements, parameters, &mut usage)?;
        if self.session.exec_mode && !self.in_function {
            for name in usage.loaded {
                self.declare_variable(&name)?;
            }
        }
        Ok(())
    }

    pub(super) fn validate_declaration_statements(
        &mut self,
        statements: &[StatementId],
        parameters: &[String],
        usage: &mut ScopeUse,
    ) -> Result<(), Error> {
        let mut tasks = Vec::new();
        let mut usages = Vec::new();
        self.session
            .push_temporary(&mut usages, std::mem::take(usage))?;
        let mut parameter_scopes = Vec::new();
        let parameters = Self::copy_scope_names(self.session, parameters)?;
        self.session
            .push_temporary(&mut parameter_scopes, parameters)?;
        for statement in statements.iter().rev().copied() {
            self.session
                .push_temporary(&mut tasks, DeclarationTask::Statement(statement))?;
        }
        while let Some(task) = tasks.pop() {
            match task {
                DeclarationTask::Expression(expression) => {
                    let usage = usages
                        .last_mut()
                        .ok_or_else(|| Error::internal("declaration usage frame is missing"))?;
                    self.scope_expression(usage, expression)?;
                }
                DeclarationTask::Target(target) => {
                    let usage = usages
                        .last_mut()
                        .ok_or_else(|| Error::internal("declaration usage frame is missing"))?;
                    self.scope_target(usage, target)?;
                }
                DeclarationTask::Write(name) => {
                    let usage = usages
                        .last_mut()
                        .ok_or_else(|| Error::internal("declaration usage frame is missing"))?;
                    self.scope_write(usage, &name)?;
                }
                DeclarationTask::BeginFunction(statement) => {
                    let body = match &self.syntax.statement(statement).kind {
                        StatementKind::Function { body, .. } => body,
                        _ => return Err(Error::internal("function declaration task is invalid")),
                    };
                    self.session
                        .push_temporary(&mut tasks, DeclarationTask::FinishFunction)?;
                    self.session
                        .push_temporary(&mut usages, ScopeUse::default())?;
                    self.session
                        .push_temporary(&mut parameter_scopes, Vec::new())?;
                    for child in body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, DeclarationTask::Statement(child))?;
                    }
                }
                DeclarationTask::FinishFunction => {
                    let function_usage = usages
                        .pop()
                        .ok_or_else(|| Error::internal("function usage frame is missing"))?;
                    parameter_scopes
                        .pop()
                        .ok_or_else(|| Error::internal("function parameter frame is missing"))?;
                    let usage = usages
                        .last_mut()
                        .ok_or_else(|| Error::internal("parent usage frame is missing"))?;
                    for loaded in function_usage.loaded {
                        self.scope_read(usage, &loaded)?;
                    }
                }
                DeclarationTask::Statement(statement_id) => {
                    let statement = self.syntax.statement(statement_id);
                    let usage = usages
                        .last_mut()
                        .ok_or_else(|| Error::internal("declaration usage frame is missing"))?;
                    match &statement.kind {
                        StatementKind::ImportAddon(bindings) => {
                            for (_, local) in bindings {
                                self.scope_write(usage, local)?;
                            }
                        }
                        StatementKind::ImportModule { local, .. } => {
                            self.scope_write(usage, local)?;
                        }
                        StatementKind::ImportFrom { bindings, .. } => {
                            for (_, local) in bindings {
                                self.scope_write(usage, local)?;
                            }
                        }
                        StatementKind::Assignment {
                            target,
                            value,
                            else_body,
                        } => {
                            self.scope_expression(usage, value)?;
                            self.scope_assignment_target(usage, target)?;
                            if let Some(body) = else_body {
                                for child in body.iter().rev().copied() {
                                    self.session.push_temporary(
                                        &mut tasks,
                                        DeclarationTask::Statement(child),
                                    )?;
                                }
                            }
                        }
                        StatementKind::ChainAssignment { targets, value } => {
                            self.scope_expression(usage, value)?;
                            for target in targets {
                                self.scope_target(usage, target)?;
                            }
                        }
                        StatementKind::AugmentedAssignment { target, value, .. } => {
                            self.scope_place(usage, target)?;
                            self.scope_expression(usage, value)?;
                        }
                        StatementKind::Expression(value)
                        | StatementKind::Return(Some(value))
                        | StatementKind::Raise(Some(value)) => {
                            self.scope_expression(usage, value)?;
                        }
                        StatementKind::AnnotatedAssignment {
                            name,
                            annotation,
                            value,
                        } => {
                            if usage.globals.contains(name) || usage.nonlocals.contains(name) {
                                return Err(Error::syntax(
                                    "annotated assignment conflicts with a scope declaration",
                                ));
                            }
                            self.scope_contract(usage, annotation)?;
                            self.scope_expression(usage, value)?;
                            self.scope_write(usage, name)?;
                        }
                        StatementKind::Schema {
                            name,
                            factory,
                            fields,
                        } => {
                            for field in fields {
                                if let Some(annotation) = &field.annotation {
                                    self.scope_contract(usage, annotation)?;
                                }
                            }
                            for field in fields {
                                if let Some(default) = &field.default {
                                    self.scope_expression(usage, default)?;
                                }
                            }
                            self.scope_write(usage, name)?;
                            if let Some(factory) = factory {
                                self.scope_write(usage, factory)?;
                            }
                        }
                        StatementKind::Function {
                            name,
                            parameters: function_parameters,
                            decorators,
                            return_annotation,
                            ..
                        } => {
                            for decorator in decorators {
                                self.scope_expression(usage, decorator)?;
                            }
                            for parameter in &function_parameters.ordinary {
                                if let Some(annotation) = &parameter.annotation {
                                    self.scope_contract(usage, annotation)?;
                                }
                                if let Some(default) = &parameter.default {
                                    self.scope_expression(usage, default)?;
                                }
                            }
                            for parameter in
                                [&function_parameters.varargs, &function_parameters.kwargs]
                                    .into_iter()
                                    .flatten()
                            {
                                if let Some(annotation) = &parameter.annotation {
                                    self.scope_contract(usage, annotation)?;
                                }
                            }
                            if let Some(annotation) = return_annotation {
                                self.scope_contract(usage, annotation)?;
                            }
                            self.scope_write(usage, name)?;
                            if self.session.exec_mode && !self.in_function {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::BeginFunction(statement_id),
                                )?;
                            }
                        }
                        StatementKind::Scope { global, names } => {
                            let parameters = parameter_scopes.last().ok_or_else(|| {
                                Error::internal("parameter scope frame is missing")
                            })?;
                            for name in names {
                                if parameters.contains(name)
                                    || usage.assigned.contains(name)
                                    || usage.loaded.contains(name)
                                    || usage.globals.contains(name)
                                    || usage.nonlocals.contains(name)
                                {
                                    return Err(Error::syntax(
                                        "scope declaration conflicts with an earlier binding or use",
                                    ));
                                }
                                self.session.work(1)?;
                                if *global {
                                    Self::push_scope_name(self.session, &mut usage.globals, name)?;
                                } else {
                                    Self::push_scope_name(
                                        self.session,
                                        &mut usage.nonlocals,
                                        name,
                                    )?;
                                }
                            }
                        }
                        StatementKind::If {
                            branches,
                            else_body,
                        } => {
                            for child in else_body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                            for (test, body) in branches.iter().rev() {
                                for child in body.iter().rev().copied() {
                                    self.session.push_temporary(
                                        &mut tasks,
                                        DeclarationTask::Statement(child),
                                    )?;
                                }
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Expression(*test),
                                )?;
                            }
                        }
                        StatementKind::While {
                            test,
                            body,
                            else_body,
                        } => {
                            for child in else_body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                            for child in body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                            self.session
                                .push_temporary(&mut tasks, DeclarationTask::Expression(*test))?;
                        }
                        StatementKind::For {
                            target,
                            source,
                            body,
                            else_body,
                        } => {
                            for child in else_body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                            for child in body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                            self.session
                                .push_temporary(&mut tasks, DeclarationTask::Target(*target))?;
                            self.session.push_temporary(
                                &mut tasks,
                                DeclarationTask::Expression(source.expression()),
                            )?;
                        }
                        StatementKind::Try {
                            body,
                            handlers,
                            else_body,
                            finally_body,
                        } => {
                            for child in finally_body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                            for child in else_body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                            for handler in handlers.iter().rev() {
                                for child in handler.body.iter().rev().copied() {
                                    self.session.push_temporary(
                                        &mut tasks,
                                        DeclarationTask::Statement(child),
                                    )?;
                                }
                                if let Some(name) = &handler.binding {
                                    let name = Self::copy_scope_string(self.session, name)?;
                                    self.session
                                        .push_temporary(&mut tasks, DeclarationTask::Write(name))?;
                                }
                            }
                            for child in body.iter().rev().copied() {
                                self.session.push_temporary(
                                    &mut tasks,
                                    DeclarationTask::Statement(child),
                                )?;
                            }
                        }
                        StatementKind::Return(None)
                        | StatementKind::Raise(None)
                        | StatementKind::Break
                        | StatementKind::Continue
                        | StatementKind::Pass => {}
                    }
                }
            }
        }
        *usage = usages
            .pop()
            .ok_or_else(|| Error::internal("root declaration usage is missing"))?;
        if !usages.is_empty() || parameter_scopes.len() != 1 {
            return Err(Error::internal("declaration scope frames are inconsistent"));
        }
        Ok(())
    }

    pub(super) fn predeclare_declarations(
        &mut self,
        statements: &[StatementId],
    ) -> Result<(), Error> {
        let mut tasks = Vec::new();
        for statement in statements.iter().rev().copied() {
            self.session.push_temporary(&mut tasks, statement)?;
        }
        while let Some(statement) = tasks.pop() {
            match &self.syntax.statement(statement).kind {
                StatementKind::Scope { global, names } => {
                    for name in names {
                        if !self.in_function && !global {
                            return Err(Error::syntax("nonlocal used outside a function"));
                        }
                        if (*global && self.declared_nonlocal(name))
                            || (!*global && self.declared_global(name))
                            || self.global_declarations.contains(name)
                            || self.nonlocal_declarations.contains(name)
                        {
                            return Err(Error::syntax("conflicting scope declaration"));
                        }
                        if !global && self.outer_binding(name)? != OuterBinding::Local {
                            return Err(Error::syntax("nonlocal binding was not found"));
                        }
                        self.session.work(1)?;
                        if *global {
                            Self::push_scope_name(
                                self.session,
                                &mut self.global_declarations,
                                name,
                            )?;
                        } else {
                            Self::push_scope_name(
                                self.session,
                                &mut self.nonlocal_declarations,
                                name,
                            )?;
                        }
                    }
                }
                StatementKind::Assignment {
                    else_body: Some(body),
                    ..
                } => {
                    for child in body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                }
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for (_, body) in branches.iter().rev() {
                        for child in body.iter().rev().copied() {
                            self.session.push_temporary(&mut tasks, child)?;
                        }
                    }
                }
                StatementKind::While {
                    body, else_body, ..
                }
                | StatementKind::For {
                    body, else_body, ..
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for child in body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    for child in finally_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for child in else_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for handler in handlers.iter().rev() {
                        for child in handler.body.iter().rev().copied() {
                            self.session.push_temporary(&mut tasks, child)?;
                        }
                    }
                    for child in body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn predeclare_root_globals(
        &mut self,
        statements: &[StatementId],
    ) -> Result<(), Error> {
        let mut tasks = Vec::new();
        for statement in statements.iter().rev().copied() {
            self.session.push_temporary(&mut tasks, statement)?;
        }
        while let Some(statement) = tasks.pop() {
            match &self.syntax.statement(statement).kind {
                StatementKind::Scope {
                    global: true,
                    names,
                } => {
                    for name in names {
                        self.declare_variable(name)?;
                    }
                }
                StatementKind::Function { body, .. } => {
                    for child in body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                }
                StatementKind::Assignment {
                    else_body: Some(body),
                    ..
                } => {
                    for child in body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                }
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for (_, body) in branches.iter().rev() {
                        for child in body.iter().rev().copied() {
                            self.session.push_temporary(&mut tasks, child)?;
                        }
                    }
                }
                StatementKind::While {
                    body, else_body, ..
                }
                | StatementKind::For {
                    body, else_body, ..
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for child in body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    for child in finally_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for child in else_body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                    for handler in handlers.iter().rev() {
                        for child in handler.body.iter().rev().copied() {
                            self.session.push_temporary(&mut tasks, child)?;
                        }
                    }
                    for child in body.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, child)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn predeclare_statements(
        &mut self,
        statements: &[StatementId],
    ) -> Result<(), Error> {
        enum Task {
            Statement(StatementId),
            Name(String),
        }
        let mut tasks = Vec::new();
        for statement in statements.iter().rev().copied() {
            self.session
                .push_temporary(&mut tasks, Task::Statement(statement))?;
        }
        while let Some(task) = tasks.pop() {
            let statement = match task {
                Task::Name(name) => {
                    self.declare_variable(&name)?;
                    continue;
                }
                Task::Statement(statement) => statement,
            };
            match &self.syntax.statement(statement).kind {
                StatementKind::ImportAddon(bindings) => {
                    for (_, local) in bindings {
                        self.declare_variable(local)?;
                    }
                }
                StatementKind::ImportModule { local, .. } => self.declare_variable(local)?,
                StatementKind::ImportFrom { bindings, .. } => {
                    for (_, local) in bindings {
                        self.declare_variable(local)?;
                    }
                }
                StatementKind::Assignment {
                    target, else_body, ..
                } => {
                    self.predeclare_assignment_target(target)?;
                    if let Some(body) = else_body {
                        for child in body.iter().rev().copied() {
                            self.session
                                .push_temporary(&mut tasks, Task::Statement(child))?;
                        }
                    }
                }
                StatementKind::ChainAssignment { targets, .. } => {
                    for target in targets {
                        self.predeclare_target(target)?;
                    }
                }
                StatementKind::Function { name, .. } => {
                    self.declare_variable(name)?;
                }
                StatementKind::Schema { name, factory, .. } => {
                    self.declare_variable(name)?;
                    if let Some(factory) = factory {
                        self.declare_variable(factory)?;
                    }
                }
                StatementKind::AnnotatedAssignment { name, .. } => self.declare_variable(name)?,
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                    for (_, body) in branches.iter().rev() {
                        for child in body.iter().rev().copied() {
                            self.session
                                .push_temporary(&mut tasks, Task::Statement(child))?;
                        }
                    }
                }
                StatementKind::While {
                    body, else_body, ..
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                    for child in body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                }
                StatementKind::For {
                    target,
                    body,
                    else_body,
                    ..
                } => {
                    self.predeclare_target(target)?;
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                    for child in body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    for child in finally_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                    for handler in handlers.iter().rev() {
                        for child in handler.body.iter().rev().copied() {
                            self.session
                                .push_temporary(&mut tasks, Task::Statement(child))?;
                        }
                        if let Some(name) = &handler.binding {
                            let name = Self::copy_scope_string(self.session, name)?;
                            self.session.push_temporary(&mut tasks, Task::Name(name))?;
                        }
                    }
                    for child in body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, Task::Statement(child))?;
                    }
                }
                StatementKind::AugmentedAssignment { target, .. } => {
                    if let Place::Name(name) = target {
                        let name = Self::copy_scope_string(self.session, name)?;
                        self.declare_variable(&name)?;
                    }
                }
                StatementKind::Pass
                | StatementKind::Scope { .. }
                | StatementKind::Expression(_)
                | StatementKind::Return(_)
                | StatementKind::Raise(_)
                | StatementKind::Break
                | StatementKind::Continue => {}
            }
        }
        Ok(())
    }
}
