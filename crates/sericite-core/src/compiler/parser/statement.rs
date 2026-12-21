use super::*;

struct BlockBuilder {
    statements: Vec<StatementId>,
    simple_only: bool,
}

enum StatementTask {
    If {
        line: u32,
        test: ExpressionId,
        branches: Vec<(ExpressionId, Vec<StatementId>)>,
    },
    IfElse {
        line: u32,
        branches: Vec<(ExpressionId, Vec<StatementId>)>,
    },
    While {
        line: u32,
        test: ExpressionId,
    },
    WhileElse {
        line: u32,
        test: ExpressionId,
        body: Vec<StatementId>,
    },
    For {
        line: u32,
        target: TargetId,
        iterable: ExpressionId,
    },
    ForElse {
        line: u32,
        target: TargetId,
        iterable: ExpressionId,
        body: Vec<StatementId>,
    },
    Function {
        line: u32,
        name: String,
        parameters: Parameters,
        decorators: Vec<ExpressionId>,
        return_annotation: Option<String>,
        nodes: usize,
        header_nodes: usize,
        loop_depth: u32,
    },
    Try {
        line: u32,
        body: Vec<StatementId>,
        handlers: Vec<ExceptClause>,
        pending: Option<ExceptClause>,
    },
    TryElse {
        line: u32,
        body: Vec<StatementId>,
        handlers: Vec<ExceptClause>,
    },
    TryFinally {
        line: u32,
        body: Vec<StatementId>,
        handlers: Vec<ExceptClause>,
        else_body: Vec<StatementId>,
    },
}

impl Parser<'_, '_, '_, '_> {
    fn finish_statement(&self) -> Result<(), Error> {
        if matches!(
            self.token().kind,
            TokenKind::Semicolon | TokenKind::Newline | TokenKind::Dedent | TokenKind::End
        ) {
            Ok(())
        } else {
            Err(Error::syntax("expected the end of a statement"))
        }
    }

    fn statement_id(&mut self, kind: StatementKind, line: u32) -> Result<StatementId, Error> {
        self.syntax
            .push_statement(Statement { kind, line }, self.session)
    }

    fn parse_assignment_with_target(&mut self, target: TargetId) -> Result<StatementKind, Error> {
        if self.token().kind != TokenKind::Equal {
            return Err(Error::syntax("expected '=' after an unpack target"));
        }
        self.advance();
        let mut targets = Vec::new();
        self.session.push_temporary(&mut targets, target)?;
        let mut value = self.parse_expression_list()?;
        while self.token().kind == TokenKind::Equal {
            let target = self.chain_target(value)?;
            self.session.push_temporary(&mut targets, target)?;
            self.advance();
            value = self.parse_expression_list()?;
        }
        self.finish_statement()?;
        self.allocate_node(0)?;
        if targets.len() == 1 {
            Ok(StatementKind::Assignment {
                target: targets
                    .pop()
                    .ok_or_else(|| Error::internal("assignment target is missing"))?,
                value,
            })
        } else {
            Ok(StatementKind::ChainAssignment { targets, value })
        }
    }

    fn parenthesized_assignment(&mut self) -> Result<bool, Error> {
        let mut depth = 0_usize;
        let tokens = if let Some(context) = self.embedded.last() {
            &context.tokens[context.position..]
        } else {
            &self.tokens[self.position..]
        };
        for (offset, token) in tokens.iter().enumerate() {
            self.session.work(1)?;
            match token.kind {
                TokenKind::LeftParen => depth += 1,
                TokenKind::RightParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Ok(self
                            .peek(offset + 1)
                            .is_some_and(|token| token.kind == TokenKind::Equal));
                    }
                }
                TokenKind::Newline | TokenKind::End => return Ok(false),
                _ => {}
            }
        }
        Ok(false)
    }

    fn unparenthesized_assignment(&mut self) -> Result<bool, Error> {
        let mut depth = 0_usize;
        let tokens = if let Some(context) = self.embedded.last() {
            &context.tokens[context.position..]
        } else {
            &self.tokens[self.position..]
        };
        for token in tokens {
            self.session.work(1)?;
            match token.kind {
                TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => depth += 1,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                    depth = depth.saturating_sub(1);
                }
                TokenKind::Equal if depth == 0 => return Ok(true),
                TokenKind::Semicolon | TokenKind::Newline | TokenKind::Dedent | TokenKind::End => {
                    return Ok(false);
                }
                _ => {}
            }
        }
        Ok(false)
    }

    fn parse_annotation(&mut self) -> Result<String, Error> {
        let token = self.token();
        if token.kind != TokenKind::Name && token.kind != TokenKind::Integer {
            return Err(Error::syntax("expected a contract name"));
        }
        if self.text(token) == "None" {
            return Err(Error::syntax("None is not a contract"));
        }
        let name = self.text(token).to_owned();
        self.advance();
        self.allocate_node(token.end - token.start)?;
        Ok(name)
    }

    fn parse_def(&mut self, decorators: Vec<ExpressionId>) -> Result<StatementKind, Error> {
        self.advance();
        self.allocate_node(0)?;
        let name = self.token();
        if name.kind != TokenKind::Name || !Self::target_name_allowed(self.text(name)) {
            return Err(Error::syntax("expected a function name"));
        }
        let name = self.text(name).to_owned();
        self.advance();
        self.allocate_node(name.len())?;
        if self.token().kind != TokenKind::LeftParen {
            return Err(Error::syntax("expected '(' after a function name"));
        }
        self.advance();
        self.enter_delimiter()?;
        let mut parameters = Parameters::default();
        let mut saw_default = false;
        if self.token().kind != TokenKind::RightParen {
            loop {
                let parameter_kind = if self.token().kind == TokenKind::Star {
                    self.advance();
                    self.allocate_node(0)?;
                    1
                } else if self.token().kind == TokenKind::DoubleStar {
                    self.advance();
                    self.allocate_node(0)?;
                    2
                } else {
                    0
                };
                let parameter = self.token();
                if parameter.kind != TokenKind::Name
                    || !Self::target_name_allowed(self.text(parameter))
                {
                    return Err(Error::syntax("expected a parameter name"));
                }
                let parameter_name = self.text(parameter).to_owned();
                for existing in &parameters.ordinary {
                    self.session.work(1)?;
                    if existing.name == parameter_name {
                        return Err(Error::syntax("duplicate parameter name"));
                    }
                }
                if parameters.varargs.as_ref().map(|parameter| &parameter.name)
                    == Some(&parameter_name)
                    || parameters.kwargs.as_ref().map(|parameter| &parameter.name)
                        == Some(&parameter_name)
                {
                    return Err(Error::syntax("duplicate parameter name"));
                }
                self.advance();
                self.allocate_node(parameter.end - parameter.start)?;
                let annotation = if self.token().kind == TokenKind::Colon {
                    self.advance();
                    Some(self.parse_annotation()?)
                } else {
                    None
                };
                if matches!(self.token().kind, TokenKind::Star | TokenKind::DoubleStar) {
                    return Err(Error::syntax("invalid variadic parameter"));
                }
                if parameters.kwargs.is_some() {
                    return Err(Error::syntax("parameter follows **kwargs"));
                }
                if parameter_kind == 0 && parameters.varargs.is_some() {
                    return Err(Error::syntax("keyword-only parameters are not supported"));
                }
                if parameter_kind == 1 {
                    if parameters.varargs.is_some() {
                        return Err(Error::syntax("duplicate *args parameter"));
                    }
                    if self.token().kind == TokenKind::Equal {
                        return Err(Error::syntax("*args cannot have a default"));
                    }
                    parameters.varargs = Some(VariadicParameter {
                        name: parameter_name,
                        annotation,
                    });
                } else if parameter_kind == 2 {
                    if parameters.kwargs.is_some() {
                        return Err(Error::syntax("duplicate **kwargs parameter"));
                    }
                    if self.token().kind == TokenKind::Equal {
                        return Err(Error::syntax("**kwargs cannot have a default"));
                    }
                    parameters.kwargs = Some(VariadicParameter {
                        name: parameter_name,
                        annotation,
                    });
                } else if self.token().kind == TokenKind::Equal {
                    self.advance();
                    saw_default = true;
                    let default = Some(self.parse_expression()?);
                    self.session.push_temporary(
                        &mut parameters.ordinary,
                        Parameter {
                            name: parameter_name,
                            annotation,
                            default,
                        },
                    )?;
                } else {
                    if saw_default {
                        return Err(Error::syntax("required parameter follows a default"));
                    }
                    self.session.push_temporary(
                        &mut parameters.ordinary,
                        Parameter {
                            name: parameter_name,
                            annotation,
                            default: None,
                        },
                    )?;
                }
                if self.token().kind != TokenKind::Comma {
                    break;
                }
                self.advance();
                if self.token().kind == TokenKind::RightParen {
                    break;
                }
            }
        }
        if self.token().kind != TokenKind::RightParen {
            return Err(Error::syntax("expected ')' after parameters"));
        }
        self.advance();
        self.leave_delimiter();
        let return_annotation = if self.token().kind == TokenKind::Arrow {
            self.advance();
            Some(self.parse_annotation()?)
        } else {
            None
        };
        if !self.defer_bodies {
            return Err(Error::internal(
                "function body parser called outside the block driver",
            ));
        }
        Ok(StatementKind::Function {
            name,
            parameters,
            decorators,
            return_annotation,
            body: Vec::new(),
            nodes: 0,
            body_nodes: 0,
        })
    }

    fn parse_decorated(&mut self) -> Result<StatementKind, Error> {
        let mut decorators = Vec::new();
        while self.token().kind == TokenKind::At {
            self.advance();
            let decorator = self.parse_expression()?;
            self.session.push_temporary(&mut decorators, decorator)?;
            self.finish_statement()?;
            if self.token().kind == TokenKind::Newline {
                self.advance();
            }
            self.allocate_node(0)?;
        }
        if !self.keyword("def") {
            return Err(Error::syntax(
                "decorators must precede a function definition",
            ));
        }
        self.parse_def(decorators)
    }

    fn parse_schema(&mut self) -> Result<StatementKind, Error> {
        self.advance();
        self.allocate_node(0)?;
        let name = self.token();
        if name.kind != TokenKind::Name || !Self::target_name_allowed(self.text(name)) {
            return Err(Error::syntax("expected a schema name"));
        }
        let name = self.text(name).to_owned();
        self.advance();
        self.allocate_node(name.len())?;
        if self.token().kind == TokenKind::LeftParen {
            return Err(Error::syntax("schema inheritance is not supported"));
        }
        if self.token().kind != TokenKind::Colon {
            return Err(Error::syntax("expected ':' after a schema name"));
        }
        self.advance();
        if self.token().kind != TokenKind::Newline {
            return Err(Error::syntax("an indented schema body is required"));
        }
        while self.token().kind == TokenKind::Newline {
            self.advance();
        }
        if self.token().kind != TokenKind::Indent {
            return Err(Error::syntax("an indented schema body is required"));
        }
        self.advance();
        let mut fields: Vec<SchemaFieldNode> = Vec::new();
        while self.token().kind != TokenKind::Dedent {
            if self.token().kind == TokenKind::Newline {
                self.advance();
                continue;
            }
            if self.keyword("pass") {
                self.advance();
                self.finish_statement()?;
                self.allocate_node(0)?;
                continue;
            }
            let field = self.token();
            if field.kind != TokenKind::Name {
                return Err(Error::syntax(
                    "schema bodies only contain field declarations",
                ));
            }
            let field_name = self.text(field).to_owned();
            if field_name.starts_with("__") {
                return Err(Error::syntax("dunder field names are not available"));
            }
            for existing in &fields {
                self.session.work(1)?;
                if existing.name == field_name {
                    return Err(Error::syntax("duplicate schema field"));
                }
            }
            self.advance();
            self.allocate_node(field.end - field.start)?;
            let annotation = if self.token().kind == TokenKind::Colon {
                self.advance();
                Some(self.parse_annotation()?)
            } else {
                None
            };
            if self.token().kind == TokenKind::Equal {
                return Err(Error::syntax("schema field defaults are not supported"));
            }
            self.finish_statement()?;
            self.session.push_temporary(
                &mut fields,
                SchemaFieldNode {
                    name: field_name,
                    annotation,
                },
            )?;
        }
        self.advance();
        Ok(StatementKind::Schema { name, fields })
    }

    fn append_filter(filters: &mut Vec<ErrorKind>, name: &str) -> Result<(), Error> {
        match name {
            "file_error" => filters.extend([
                ErrorKind::FileNotFound,
                ErrorKind::FileExists,
                ErrorKind::IsDirectory,
                ErrorKind::NotDirectory,
                ErrorKind::FileLimitError,
            ]),
            "lookup_error" => filters.extend([ErrorKind::IndexError, ErrorKind::KeyError]),
            _ => filters.push(
                ErrorKind::from_filter(name)
                    .ok_or_else(|| Error::syntax("unknown or uncatchable exception filter"))?,
            ),
        }
        Ok(())
    }

    fn parse_except(&mut self) -> Result<ExceptClause, Error> {
        self.advance();
        self.allocate_node(0)?;
        let mut filters = Some(Vec::new());
        if self.token().kind == TokenKind::Colon {
            filters = None;
        } else if self.token().kind == TokenKind::Dot
            && self.peek(1).map(|token| token.kind) == Some(TokenKind::Dot)
            && self.peek(2).map(|token| token.kind) == Some(TokenKind::Dot)
        {
            self.advance();
            self.advance();
            self.advance();
            self.allocate_node(0)?;
            filters = None;
        } else if self.token().kind == TokenKind::LeftParen {
            self.advance();
            if self.token().kind == TokenKind::RightParen {
                return Err(Error::syntax("exception filter list cannot be empty"));
            }
            loop {
                let name = self.token();
                if name.kind != TokenKind::Name {
                    return Err(Error::syntax("exception filters must be static names"));
                }
                Self::append_filter(
                    filters
                        .as_mut()
                        .ok_or_else(|| Error::internal("exception filter list is missing"))?,
                    self.text(name),
                )?;
                self.advance();
                self.allocate_node(name.end - name.start)?;
                if self.token().kind != TokenKind::Comma {
                    break;
                }
                self.advance();
                if self.token().kind == TokenKind::RightParen {
                    break;
                }
            }
            if self.token().kind != TokenKind::RightParen {
                return Err(Error::syntax("expected ')' after exception filters"));
            }
            self.advance();
        } else {
            let name = self.token();
            if name.kind != TokenKind::Name {
                return Err(Error::syntax("exception filters must be static names"));
            }
            Self::append_filter(
                filters
                    .as_mut()
                    .ok_or_else(|| Error::internal("exception filter list is missing"))?,
                self.text(name),
            )?;
            self.advance();
            self.allocate_node(name.end - name.start)?;
        }
        let binding = if self.keyword("as") {
            if filters.is_none()
                && self.tokens[self.current_position() - 1].kind == TokenKind::Colon
            {
                return Err(Error::syntax("bare except cannot bind an error"));
            }
            self.advance();
            let name = self.token();
            if name.kind != TokenKind::Name || !Self::target_name_allowed(self.text(name)) {
                return Err(Error::syntax("expected an exception binding name"));
            }
            let name = self.text(name).to_owned();
            self.advance();
            self.allocate_node(name.len())?;
            Some(name)
        } else {
            None
        };
        if !self.defer_bodies {
            return Err(Error::internal(
                "except body parser called outside the block driver",
            ));
        }
        Ok(ExceptClause {
            filters,
            binding,
            body: Vec::new(),
        })
    }

    fn augmented_operator(kind: TokenKind) -> Option<AugmentedOperator> {
        match kind {
            TokenKind::PlusEqual => Some(AugmentedOperator::Add),
            TokenKind::MinusEqual => Some(AugmentedOperator::Subtract),
            TokenKind::StarEqual => Some(AugmentedOperator::Multiply),
            TokenKind::DoubleSlashEqual => Some(AugmentedOperator::FloorDivide),
            TokenKind::SlashEqual => Some(AugmentedOperator::Divide),
            TokenKind::PercentEqual => Some(AugmentedOperator::Modulo),
            TokenKind::DoubleStarEqual => Some(AugmentedOperator::Power),
            _ => None,
        }
    }

    fn parse_augmented(
        &mut self,
        target: ExpressionId,
        operator: AugmentedOperator,
    ) -> Result<StatementKind, Error> {
        self.advance();
        let value = self.parse_expression_list()?;
        self.finish_statement()?;
        self.allocate_node(0)?;
        Ok(StatementKind::AugmentedAssignment {
            target,
            operator,
            value,
        })
    }

    fn parse_scope(&mut self, global: bool) -> Result<StatementKind, Error> {
        self.advance();
        let mut names = Vec::new();
        loop {
            let name = self.token();
            if name.kind != TokenKind::Name || !Self::target_name_allowed(self.text(name)) {
                return Err(Error::syntax("expected a name after a scope declaration"));
            }
            self.session
                .push_temporary(&mut names, self.text(name).to_owned())?;
            self.advance();
            self.allocate_node(name.end - name.start)?;
            if self.token().kind != TokenKind::Comma {
                break;
            }
            self.advance();
        }
        self.finish_statement()?;
        Ok(StatementKind::Scope { global, names })
    }

    fn parse_statement(&mut self, simple_only: bool) -> Result<StatementId, Error> {
        if simple_only
            && (self.token().kind == TokenKind::At
                || self.keyword("def")
                || self.keyword("schema")
                || self.keyword("if")
                || self.keyword("while")
                || self.keyword("for")
                || self.keyword("try"))
        {
            return Err(Error::syntax("expected a simple statement after ';'"));
        }
        let line = self.token().line;
        let kind = self.parse_statement_kind()?;
        self.statement_id(kind, line)
    }

    fn parse_module_path(&mut self) -> Result<String, Error> {
        let mut source = String::new();
        loop {
            let segment = self.token();
            if segment.kind != TokenKind::Name {
                return Err(Error::syntax("expected a module name segment"));
            }
            let segment = self.text(segment);
            if !Self::target_name_allowed(segment) {
                return Err(Error::syntax("invalid module name"));
            }
            source.push_str(segment);
            self.advance();
            if self.token().kind != TokenKind::Dot {
                break;
            }
            self.advance();
            source.push('.');
        }
        Ok(source)
    }

    fn parse_absolute_import(&mut self) -> Result<StatementKind, Error> {
        self.advance();
        let source = self.parse_module_path()?;
        let mut local = source.split('.').next().unwrap_or(&source).to_owned();
        let mut aliased = false;
        if self.keyword("as") {
            aliased = true;
            self.advance();
            if self.token().kind != TokenKind::Name {
                return Err(Error::syntax("expected a module import alias"));
            }
            local = self.text(self.token()).to_owned();
            if !Self::target_name_allowed(&local) {
                return Err(Error::syntax("invalid module import alias"));
            }
            self.advance();
        }
        self.finish_statement()?;
        self.allocate_node(0)?;
        Ok(StatementKind::ImportModule {
            source,
            local,
            aliased,
        })
    }

    fn parse_from_import(&mut self) -> Result<StatementKind, Error> {
        if self
            .peek(1)
            .is_some_and(|token| token.kind == TokenKind::Name && self.text(token) == "__addon__")
        {
            return self.parse_addon_import();
        }
        self.advance();
        let mut level = 0_u32;
        while self.token().kind == TokenKind::Dot {
            level = level
                .checked_add(1)
                .ok_or_else(|| Error::syntax("relative import level is too large"))?;
            self.advance();
        }
        let source = if self.token().kind == TokenKind::Name && !self.keyword("import") {
            self.parse_module_path()?
        } else if level == 0 {
            return Err(Error::syntax("expected a module name after from"));
        } else {
            String::new()
        };
        if !self.keyword("import") {
            return Err(Error::syntax("expected import after a module name"));
        }
        self.advance();
        let mut bindings = Vec::new();
        loop {
            if self.token().kind != TokenKind::Name {
                return Err(Error::syntax("expected a module export name"));
            }
            let exported = self.text(self.token()).to_owned();
            if !Self::target_name_allowed(&exported) {
                return Err(Error::syntax("invalid module export name"));
            }
            self.advance();
            let mut local = Self::temporary_string(self.session, &exported)?;
            if self.keyword("as") {
                self.advance();
                if self.token().kind != TokenKind::Name {
                    return Err(Error::syntax("expected a module import alias"));
                }
                local = self.text(self.token()).to_owned();
                if !Self::target_name_allowed(&local) {
                    return Err(Error::syntax("invalid module import alias"));
                }
                self.advance();
            }
            self.session
                .push_temporary(&mut bindings, (exported, local))?;
            if self.token().kind != TokenKind::Comma {
                break;
            }
            self.advance();
        }
        self.finish_statement()?;
        self.allocate_node(0)?;
        Ok(StatementKind::ImportFrom {
            source,
            level,
            bindings,
        })
    }

    fn parse_addon_import(&mut self) -> Result<StatementKind, Error> {
        self.advance();
        if !self.keyword("__addon__") {
            return Err(Error::syntax("only from __addon__ imports are supported"));
        }
        self.advance();
        if !self.keyword("import") {
            return Err(Error::syntax("expected import after from __addon__"));
        }
        self.advance();
        let mut bindings = Vec::new();
        loop {
            if self.token().kind != TokenKind::Name {
                return Err(Error::syntax("expected an addon export name"));
            }
            let exported = self.text(self.token()).to_owned();
            if exported.starts_with("__") {
                return Err(Error::syntax("invalid addon export name"));
            }
            self.advance();
            let mut local = Self::temporary_string(self.session, &exported)?;
            if self.keyword("as") {
                self.advance();
                if self.token().kind != TokenKind::Name {
                    return Err(Error::syntax("expected an addon import alias"));
                }
                local = self.text(self.token()).to_owned();
                if !Self::target_name_allowed(&local) {
                    return Err(Error::syntax("invalid addon import alias"));
                }
                self.advance();
            } else if !Self::target_name_allowed(&local) {
                return Err(Error::syntax("invalid addon import name"));
            }
            self.session
                .push_temporary(&mut bindings, (exported, local))?;
            if self.token().kind != TokenKind::Comma {
                break;
            }
            self.advance();
        }
        if bindings.is_empty() {
            return Err(Error::syntax("addon import requires at least one name"));
        }
        self.finish_statement()?;
        self.allocate_node(0)?;
        Ok(StatementKind::ImportAddon(bindings))
    }

    fn parse_expression_statement(&mut self, target: ExpressionId) -> Result<StatementKind, Error> {
        if let Some(operator) = Self::augmented_operator(self.token().kind) {
            if !matches!(
                self.syntax.expression(target),
                Expression::Index { .. } | Expression::GetAttribute { .. }
            ) {
                return Err(Error::syntax(
                    "augmented assignment needs a name, index or field",
                ));
            }
            return self.parse_augmented(target, operator);
        }
        if self.token().kind == TokenKind::Equal {
            self.advance();
            let value = self.parse_expression_list()?;
            self.finish_statement()?;
            self.allocate_node(0)?;
            enum AssignmentTarget {
                Index(ExpressionId, ExpressionId),
                Attribute(ExpressionId, String),
            }
            let target = match self.syntax.expression(target) {
                Expression::Index { target, index } => AssignmentTarget::Index(*target, *index),
                Expression::GetAttribute { target, name } => AssignmentTarget::Attribute(
                    *target,
                    Self::temporary_string(self.session, name)?,
                ),
                _ => {
                    return Err(Error::syntax(
                        "assignment target must be a name, index or field",
                    ));
                }
            };
            return Ok(match target {
                AssignmentTarget::Index(target, index) => StatementKind::IndexAssignment {
                    target,
                    index,
                    value,
                },
                AssignmentTarget::Attribute(target, name) => StatementKind::AttributeAssignment {
                    target,
                    name,
                    value,
                },
            });
        }
        self.finish_statement()?;
        self.allocate_node(0)?;
        Ok(StatementKind::Expression(target))
    }

    fn parse_statement_kind(&mut self) -> Result<StatementKind, Error> {
        let name = self.token();
        if name.kind == TokenKind::At {
            return self.parse_decorated();
        }
        if name.kind == TokenKind::LeftParen && self.parenthesized_assignment()? {
            let target = self.parse_target_list()?;
            return self.parse_assignment_with_target(target);
        }
        if name.kind != TokenKind::Name {
            let expression = self.parse_expression_list()?;
            return self.parse_expression_statement(expression);
        }
        if self.keyword("from") {
            return self.parse_from_import();
        }
        if self.keyword("import") {
            return self.parse_absolute_import();
        }
        if self.keyword("def") {
            return self.parse_def(Vec::new());
        }
        if self.keyword("schema") {
            return self.parse_schema();
        }
        if self.keyword("class") {
            return Err(Error::syntax(
                "class declarations have been renamed; use 'schema' instead",
            ));
        }
        if self.keyword("pass") {
            self.advance();
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(StatementKind::Pass);
        }
        if self.keyword("global") || self.keyword("nonlocal") {
            let global = self.keyword("global");
            return self.parse_scope(global);
        }
        if self.keyword("return") {
            if self.function_depth == 0 {
                return Err(Error::syntax("return used outside a function"));
            }
            self.advance();
            let value = if matches!(
                self.token().kind,
                TokenKind::Semicolon | TokenKind::Newline | TokenKind::Dedent | TokenKind::End
            ) {
                None
            } else {
                Some(self.parse_expression_list()?)
            };
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(StatementKind::Return(value));
        }
        if self.keyword("try") {
            return Err(Error::internal(
                "compound statement used outside the block driver",
            ));
        }
        if self.keyword("raise") {
            self.advance();
            let value = if matches!(
                self.token().kind,
                TokenKind::Semicolon | TokenKind::Newline | TokenKind::Dedent | TokenKind::End
            ) {
                None
            } else {
                Some(self.parse_expression()?)
            };
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(StatementKind::Raise(value));
        }
        if self.keyword("if") {
            return Err(Error::internal(
                "compound statement used outside the block driver",
            ));
        }
        if self.keyword("while") {
            return Err(Error::internal(
                "compound statement used outside the block driver",
            ));
        }
        if self.keyword("for") {
            return Err(Error::internal(
                "compound statement used outside the block driver",
            ));
        }
        if self.keyword("break") || self.keyword("continue") {
            if self.loop_depth == 0 {
                return Err(Error::syntax("loop control used outside a loop"));
            }
            let is_break = self.keyword("break");
            self.advance();
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(if is_break {
                StatementKind::Break
            } else {
                StatementKind::Continue
            });
        }
        if self
            .peek(1)
            .is_some_and(|token| token.kind == TokenKind::Comma)
            && self.unparenthesized_assignment()?
        {
            let target = self.parse_target_list()?;
            return self.parse_assignment_with_target(target);
        }
        if self.peek(1).map(|token| token.kind) == Some(TokenKind::Colon) {
            let name = self.text(name).to_owned();
            if !Self::target_name_allowed(&name) {
                return Err(Error::syntax("cannot annotate a keyword"));
            }
            self.advance();
            self.advance();
            let annotation = self.parse_annotation()?;
            if self.token().kind != TokenKind::Equal {
                return Err(Error::syntax("annotated assignment requires a value"));
            }
            self.advance();
            let value = self.parse_expression_list()?;
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(StatementKind::AnnotatedAssignment {
                name,
                annotation,
                value,
            });
        }
        if let Some(operator) = Self::augmented_operator(
            self.peek(1)
                .map(|token| token.kind)
                .unwrap_or(TokenKind::End),
        ) {
            let target =
                self.expression_without_node(Expression::Name(self.text(name).to_owned()))?;
            self.advance();
            return self.parse_augmented(target, operator);
        }
        if self.peek(1).map(|token| token.kind) != Some(TokenKind::Equal) {
            let target = self.parse_expression_list()?;
            return self.parse_expression_statement(target);
        }
        if !Self::target_name_allowed(self.text(name)) {
            return Err(Error::syntax("cannot assign to a keyword"));
        }
        self.advance();
        if self.token().kind != TokenKind::Equal {
            return Err(Error::syntax("expected '=' after a name"));
        }
        self.advance();
        let first = self
            .syntax
            .push_target(Target::Name(self.text(name).to_owned()), self.session)?;
        let mut targets = Vec::new();
        self.session.push_temporary(&mut targets, first)?;
        let mut value = self.parse_expression_list()?;
        while self.token().kind == TokenKind::Equal {
            let target = self.chain_target(value)?;
            self.session.push_temporary(&mut targets, target)?;
            self.advance();
            value = self.parse_expression_list()?;
        }
        self.finish_statement()?;
        self.allocate_node(name.end - name.start)?;
        if targets.len() == 1 {
            Ok(StatementKind::Assignment {
                target: targets
                    .pop()
                    .ok_or_else(|| Error::internal("assignment target is missing"))?,
                value,
            })
        } else {
            Ok(StatementKind::ChainAssignment { targets, value })
        }
    }

    fn start_deferred_block(
        &mut self,
        tasks: &mut Vec<StatementTask>,
        blocks: &mut Vec<BlockBuilder>,
        task: StatementTask,
    ) -> Result<(), Error> {
        self.session.push_temporary(tasks, task)?;
        if self.token().kind != TokenKind::Colon {
            return Err(Error::syntax("expected ':' after a block header"));
        }
        self.advance();
        if self.token().kind != TokenKind::Newline {
            return Err(Error::syntax("an indented block is required"));
        }
        while self.token().kind == TokenKind::Newline {
            self.advance();
        }
        if self.token().kind != TokenKind::Indent {
            return Err(Error::syntax("an indented block is required"));
        }
        self.advance();
        self.enter_delimiter()?;
        self.session.push_temporary(
            blocks,
            BlockBuilder {
                statements: Vec::new(),
                simple_only: false,
            },
        )
    }

    fn append_parsed_statement(
        &mut self,
        blocks: &mut [BlockBuilder],
        kind: StatementKind,
        line: u32,
    ) -> Result<(), Error> {
        let statement = self.statement_id(kind, line)?;
        let block = blocks
            .last_mut()
            .ok_or_else(|| Error::internal("statement block is missing"))?;
        self.session
            .push_temporary(&mut block.statements, statement)
    }

    fn nested_function_body_nodes(&mut self, body: &[StatementId]) -> Result<usize, Error> {
        let mut tasks = Vec::new();
        let mut nodes = 0_usize;
        for statement in body.iter().rev().copied() {
            self.session.push_temporary(&mut tasks, statement)?;
        }
        while let Some(statement) = tasks.pop() {
            match &self.syntax.statement(statement).kind {
                StatementKind::Function { body_nodes, .. } => {
                    nodes = nodes
                        .checked_add(*body_nodes)
                        .ok_or_else(|| Error::internal("function node count overflow"))?;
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
        Ok(nodes)
    }

    fn finish_deferred_body(
        &mut self,
        task: StatementTask,
        completed: Vec<StatementId>,
        tasks: &mut Vec<StatementTask>,
        blocks: &mut Vec<BlockBuilder>,
    ) -> Result<(), Error> {
        match task {
            StatementTask::If {
                line,
                test,
                mut branches,
            } => {
                self.session
                    .push_temporary(&mut branches, (test, completed))?;
                if self.keyword("elif") {
                    self.advance();
                    let test = self.parse_expression()?;
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::If {
                            line,
                            test,
                            branches,
                        },
                    )?;
                } else if self.keyword("else") {
                    self.advance();
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::IfElse { line, branches },
                    )?;
                } else {
                    self.append_parsed_statement(
                        blocks,
                        StatementKind::If {
                            branches,
                            else_body: Vec::new(),
                        },
                        line,
                    )?;
                }
            }
            StatementTask::IfElse { line, branches } => {
                self.append_parsed_statement(
                    blocks,
                    StatementKind::If {
                        branches,
                        else_body: completed,
                    },
                    line,
                )?;
            }
            StatementTask::While { line, test } => {
                self.loop_depth = self.loop_depth.saturating_sub(1);
                if self.keyword("else") {
                    self.advance();
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::WhileElse {
                            line,
                            test,
                            body: completed,
                        },
                    )?;
                } else {
                    self.append_parsed_statement(
                        blocks,
                        StatementKind::While {
                            test,
                            body: completed,
                            else_body: Vec::new(),
                        },
                        line,
                    )?;
                }
            }
            StatementTask::WhileElse { line, test, body } => {
                self.append_parsed_statement(
                    blocks,
                    StatementKind::While {
                        test,
                        body,
                        else_body: completed,
                    },
                    line,
                )?;
            }
            StatementTask::For {
                line,
                target,
                iterable,
            } => {
                self.loop_depth = self.loop_depth.saturating_sub(1);
                if self.keyword("else") {
                    self.advance();
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::ForElse {
                            line,
                            target,
                            iterable,
                            body: completed,
                        },
                    )?;
                } else {
                    self.append_parsed_statement(
                        blocks,
                        StatementKind::For {
                            target,
                            iterable,
                            body: completed,
                            else_body: Vec::new(),
                        },
                        line,
                    )?;
                }
            }
            StatementTask::ForElse {
                line,
                target,
                iterable,
                body,
            } => {
                self.append_parsed_statement(
                    blocks,
                    StatementKind::For {
                        target,
                        iterable,
                        body,
                        else_body: completed,
                    },
                    line,
                )?;
            }
            StatementTask::Function {
                line,
                name,
                parameters,
                decorators,
                return_annotation,
                nodes: nodes_start,
                header_nodes,
                loop_depth,
            } => {
                self.function_depth = self.function_depth.saturating_sub(1);
                self.loop_depth = loop_depth;
                let total_nodes = self.nodes - nodes_start;
                let body_nodes = total_nodes - header_nodes;
                let nested_nodes = self.nested_function_body_nodes(&completed)?;
                let nodes = total_nodes
                    .checked_sub(nested_nodes)
                    .ok_or_else(|| Error::internal("function local node count is inconsistent"))?;
                self.append_parsed_statement(
                    blocks,
                    StatementKind::Function {
                        name,
                        parameters,
                        decorators,
                        return_annotation,
                        body: completed,
                        nodes,
                        body_nodes,
                    },
                    line,
                )?;
            }
            StatementTask::Try {
                line,
                mut body,
                mut handlers,
                pending,
            } => {
                if let Some(mut pending) = pending {
                    pending.body = completed;
                    self.session.push_temporary(&mut handlers, pending)?;
                } else {
                    body = completed;
                }
                if self.keyword("except") {
                    let pending = self.parse_except()?;
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::Try {
                            line,
                            body,
                            handlers,
                            pending: Some(pending),
                        },
                    )?;
                } else if self.keyword("else") {
                    if handlers.is_empty() {
                        return Err(Error::syntax("try else requires an except clause"));
                    }
                    self.advance();
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::TryElse {
                            line,
                            body,
                            handlers,
                        },
                    )?;
                } else if self.keyword("finally") {
                    self.advance();
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::TryFinally {
                            line,
                            body,
                            handlers,
                            else_body: Vec::new(),
                        },
                    )?;
                } else {
                    if handlers.is_empty() {
                        return Err(Error::syntax("try requires except or finally"));
                    }
                    self.append_parsed_statement(
                        blocks,
                        StatementKind::Try {
                            body,
                            handlers,
                            else_body: Vec::new(),
                            finally_body: Vec::new(),
                        },
                        line,
                    )?;
                }
            }
            StatementTask::TryElse {
                line,
                body,
                handlers,
            } => {
                if self.keyword("finally") {
                    self.advance();
                    self.start_deferred_block(
                        tasks,
                        blocks,
                        StatementTask::TryFinally {
                            line,
                            body,
                            handlers,
                            else_body: completed,
                        },
                    )?;
                } else {
                    self.append_parsed_statement(
                        blocks,
                        StatementKind::Try {
                            body,
                            handlers,
                            else_body: completed,
                            finally_body: Vec::new(),
                        },
                        line,
                    )?;
                }
            }
            StatementTask::TryFinally {
                line,
                body,
                handlers,
                else_body,
            } => self.append_parsed_statement(
                blocks,
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body: completed,
                },
                line,
            )?,
        }
        Ok(())
    }

    pub(crate) fn parse(&mut self) -> Result<ParsedModule, Error> {
        self.defer_bodies = true;
        let mut tasks = Vec::new();
        let mut blocks = Vec::new();
        self.session.push_temporary(
            &mut blocks,
            BlockBuilder {
                statements: Vec::new(),
                simple_only: false,
            },
        )?;
        loop {
            if blocks.len() == 1 && self.token().kind == TokenKind::End {
                break;
            }
            if blocks.len() > 1 && self.token().kind == TokenKind::Dedent {
                self.leave_delimiter();
                self.advance();
                let block = blocks
                    .pop()
                    .ok_or_else(|| Error::internal("statement block is missing"))?;
                if block.statements.is_empty() {
                    return Err(Error::syntax("a block cannot be empty"));
                }
                let task = tasks
                    .pop()
                    .ok_or_else(|| Error::internal("statement continuation is missing"))?;
                self.finish_deferred_body(task, block.statements, &mut tasks, &mut blocks)?;
                let simple_only = self.token().kind == TokenKind::Semicolon;
                blocks
                    .last_mut()
                    .ok_or_else(|| Error::internal("parent statement block is missing"))?
                    .simple_only = simple_only;
                if simple_only {
                    self.advance();
                }
                continue;
            }
            if self.token().kind == TokenKind::End {
                return Err(Error::syntax("unterminated indented block"));
            }
            if self.token().kind == TokenKind::Newline {
                self.advance();
                if let Some(block) = blocks.last_mut() {
                    block.simple_only = false;
                }
                continue;
            }
            let simple_only = blocks
                .last()
                .ok_or_else(|| Error::internal("statement block is missing"))?
                .simple_only;
            let line = self.token().line;
            let compound = self.token().kind == TokenKind::At
                || self.keyword("def")
                || self.keyword("if")
                || self.keyword("while")
                || self.keyword("for")
                || self.keyword("try");
            if compound {
                if simple_only {
                    return Err(Error::syntax("expected a simple statement after ';'"));
                }
                if self.keyword("if") {
                    self.advance();
                    self.allocate_node(0)?;
                    let test = self.parse_expression()?;
                    self.start_deferred_block(
                        &mut tasks,
                        &mut blocks,
                        StatementTask::If {
                            line,
                            test,
                            branches: Vec::new(),
                        },
                    )?;
                } else if self.keyword("while") {
                    self.advance();
                    self.allocate_node(0)?;
                    let test = self.parse_expression()?;
                    self.loop_depth += 1;
                    self.start_deferred_block(
                        &mut tasks,
                        &mut blocks,
                        StatementTask::While { line, test },
                    )?;
                } else if self.keyword("for") {
                    self.advance();
                    self.allocate_node(0)?;
                    let target = self.parse_target_list()?;
                    if !self.keyword("in") {
                        return Err(Error::syntax("expected 'in' after a for target"));
                    }
                    self.advance();
                    let iterable = self.parse_expression_list()?;
                    self.loop_depth += 1;
                    self.start_deferred_block(
                        &mut tasks,
                        &mut blocks,
                        StatementTask::For {
                            line,
                            target,
                            iterable,
                        },
                    )?;
                } else if self.keyword("try") {
                    self.advance();
                    self.allocate_node(0)?;
                    self.start_deferred_block(
                        &mut tasks,
                        &mut blocks,
                        StatementTask::Try {
                            line,
                            body: Vec::new(),
                            handlers: Vec::new(),
                            pending: None,
                        },
                    )?;
                } else {
                    let nodes = self.nodes;
                    let kind = if self.token().kind == TokenKind::At {
                        self.parse_decorated()?
                    } else {
                        self.parse_def(Vec::new())?
                    };
                    let StatementKind::Function {
                        name,
                        parameters,
                        decorators,
                        return_annotation,
                        ..
                    } = kind
                    else {
                        return Err(Error::internal("deferred function header is invalid"));
                    };
                    let loop_depth = self.loop_depth;
                    let header_nodes = self.nodes - nodes;
                    self.loop_depth = 0;
                    self.function_depth += 1;
                    self.start_deferred_block(
                        &mut tasks,
                        &mut blocks,
                        StatementTask::Function {
                            line,
                            name,
                            parameters,
                            decorators,
                            return_annotation,
                            nodes,
                            header_nodes,
                            loop_depth,
                        },
                    )?;
                }
                continue;
            }
            let statement = self.parse_statement(simple_only)?;
            let block = blocks
                .last_mut()
                .ok_or_else(|| Error::internal("statement block is missing"))?;
            self.session
                .push_temporary(&mut block.statements, statement)?;
            block.simple_only = self.token().kind == TokenKind::Semicolon;
            if block.simple_only {
                self.advance();
            }
        }
        if blocks.len() != 1 || !tasks.is_empty() {
            return Err(Error::internal("statement parser frames are inconsistent"));
        }
        let statements = blocks
            .pop()
            .ok_or_else(|| Error::internal("root statement block is missing"))?
            .statements;
        Ok(ParsedModule {
            syntax: std::mem::take(&mut self.syntax),
            statements,
            nodes: self.nodes,
        })
    }
}
