use super::*;

#[derive(Clone, Copy, Debug)]
enum PrefixOperator {
    Not,
    Negate,
}

#[derive(Clone, Copy, Debug)]
enum BinaryOperator {
    Or,
    And,
    Contains(bool),
    Compare(CompareOp),
    Add,
    Subtract,
    Multiply,
    FloorDivide,
    Divide,
    Modulo,
    Power,
}

#[derive(Debug)]
enum CallKind {
    Call(ExpressionId),
    Native(String),
    Print,
}

#[derive(Debug)]
struct CallState {
    kind: CallKind,
    arguments: Vec<Argument>,
    saw_keyword: bool,
    min_bp: u8,
}

#[derive(Debug)]
enum ComprehensionKind {
    List(ExpressionId),
    Dict(ExpressionId, ExpressionId),
}

#[derive(Debug)]
struct ComprehensionState {
    kind: ComprehensionKind,
    clauses: Vec<ComprehensionClause>,
    target: Option<TargetId>,
    iterable: Option<ExpressionId>,
    conditions: Vec<ExpressionId>,
    min_bp: u8,
}

#[derive(Debug)]
struct PendingFStringExpression {
    value: Option<ExpressionId>,
    conversion: Conversion,
    debug: Option<String>,
    spec: Option<Vec<RawPart>>,
}

#[derive(Clone, Copy, Debug)]
enum FStringCompletion {
    Expression(u8),
    Spec,
}

#[derive(Debug)]
struct FStringFrame {
    raw_parts: Vec<RawPart>,
    parts: Vec<FStringPart>,
    pending: Option<PendingFStringExpression>,
    completion: FStringCompletion,
}

#[derive(Debug)]
enum ExpressionTask {
    Parse(u8),
    Loop(u8, bool),
    Prefix(PrefixOperator, u8),
    Binary {
        min_bp: u8,
        left: ExpressionId,
        operator: BinaryOperator,
    },
    ConditionalCondition {
        min_bp: u8,
        value: ExpressionId,
    },
    ConditionalFallback {
        min_bp: u8,
        value: ExpressionId,
        condition: ExpressionId,
    },
    GroupAfter(u8),
    TupleRest {
        min_bp: u8,
        elements: Vec<ExpressionId>,
    },
    TupleElement {
        min_bp: u8,
        elements: Vec<ExpressionId>,
    },
    ListAfter(u8),
    ListRest {
        min_bp: u8,
        elements: Vec<ExpressionId>,
    },
    ListElement {
        min_bp: u8,
        elements: Vec<ExpressionId>,
    },
    DictKey {
        min_bp: u8,
        entries: Vec<(ExpressionId, ExpressionId)>,
    },
    DictValue {
        min_bp: u8,
        entries: Vec<(ExpressionId, ExpressionId)>,
        key: ExpressionId,
    },
    DictRest {
        min_bp: u8,
        entries: Vec<(ExpressionId, ExpressionId)>,
    },
    CallArguments(CallState),
    CallArgument(CallState, ArgumentKind),
    LenArgument(u8),
    SliceFirst {
        min_bp: u8,
        target: ExpressionId,
    },
    SliceStop {
        min_bp: u8,
        target: ExpressionId,
        start: Option<ExpressionId>,
    },
    SliceStep {
        min_bp: u8,
        target: ExpressionId,
        start: Option<ExpressionId>,
        stop: Option<ExpressionId>,
    },
    ComprehensionIterable(ComprehensionState),
    ComprehensionConditions(ComprehensionState),
    ComprehensionCondition(ComprehensionState),
    FStringStep,
    FStringValue,
    EmbeddedEnd,
}

#[derive(Debug)]
enum TargetTask {
    List {
        parenthesized: bool,
    },
    Primary {
        parenthesized: bool,
        elements: Vec<TargetId>,
        tuple: bool,
    },
    After {
        parenthesized: bool,
        elements: Vec<TargetId>,
        tuple: bool,
    },
    Nested {
        parenthesized: bool,
        elements: Vec<TargetId>,
        tuple: bool,
    },
}

impl Parser<'_, '_, '_, '_> {
    fn expression_node(
        &mut self,
        expression: Expression,
        text_len: usize,
    ) -> Result<ExpressionId, Error> {
        self.allocate_node(text_len)?;
        self.syntax.push_expression(expression, self.session)
    }

    pub(super) fn expression_without_node(
        &mut self,
        expression: Expression,
    ) -> Result<ExpressionId, Error> {
        self.syntax.push_expression(expression, self.session)
    }

    fn target_node(&mut self, target: Target, text_len: usize) -> Result<TargetId, Error> {
        self.allocate_node(text_len)?;
        self.syntax.push_target(target, self.session)
    }

    fn task(&mut self, tasks: &mut Vec<ExpressionTask>, task: ExpressionTask) -> Result<(), Error> {
        self.session.push_temporary(tasks, task)
    }

    fn value(&mut self, values: &mut Vec<ExpressionId>, value: ExpressionId) -> Result<(), Error> {
        self.session.push_temporary(values, value)
    }

    fn pop_value(values: &mut Vec<ExpressionId>) -> Result<ExpressionId, Error> {
        values
            .pop()
            .ok_or_else(|| Error::internal("expression value stack is empty"))
    }

    fn finish_atom(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        values: &mut Vec<ExpressionId>,
        expression: ExpressionId,
        min_bp: u8,
    ) -> Result<(), Error> {
        self.value(values, expression)?;
        self.task(tasks, ExpressionTask::Loop(min_bp, false))
    }

    fn simple_atom(&mut self) -> Result<Option<Expression>, Error> {
        let token = self.token();
        if self.associated_native_name().is_some() {
            return Ok(None);
        }
        if token.kind == TokenKind::Name
            && self.peek(1).map(|token| token.kind) == Some(TokenKind::LeftParen)
            && (matches!(self.text(token), "len" | "print") || Self::native_name(self.text(token)))
        {
            return Ok(None);
        }
        let expression = match token.kind {
            TokenKind::Integer => Expression::Integer(self.text(token).to_owned()),
            TokenKind::Float => Expression::Float(self.text(token).to_owned()),
            TokenKind::String => Expression::String(self.text(token).to_owned()),
            TokenKind::Name => match self.text(token) {
                "None" => Expression::None,
                "True" => Expression::Bool(true),
                "False" => Expression::Bool(false),
                "not" | "and" | "or" | "in" | "def" | "return" | "try" | "except" | "finally"
                | "raise" | "as" | "any" => {
                    return Err(Error::syntax("expected an expression"));
                }
                _ => Expression::Name(self.text(token).to_owned()),
            },
            _ => return Ok(None),
        };
        self.advance();
        self.allocate_node(token.end - token.start)?;
        Ok(Some(expression))
    }

    fn native_name(name: &str) -> bool {
        is_native_name(name)
    }

    fn associated_native_name(&self) -> Option<&'static str> {
        if self.text(self.token()) == "tuple"
            && self.peek(1).map(|token| token.kind) == Some(TokenKind::Dot)
            && self.peek(2).map(|token| token.kind) == Some(TokenKind::Name)
            && self.text(self.peek(2)?) == "from_float"
            && self.peek(3).map(|token| token.kind) == Some(TokenKind::LeftParen)
        {
            return Some("tuple.from_float");
        }
        None
    }

    fn len_has_expansion(&mut self) -> Result<bool, Error> {
        let tokens = if let Some(context) = self.embedded.last() {
            &context.tokens[context.position..]
        } else {
            &self.tokens[self.position..]
        };
        let mut depth = 0_usize;
        let mut argument_start = true;
        for token in tokens.iter().skip(1) {
            self.session.work(1)?;
            match token.kind {
                TokenKind::Star | TokenKind::DoubleStar if depth == 0 && argument_start => {
                    return Ok(true);
                }
                TokenKind::Comma if depth == 0 => argument_start = true,
                TokenKind::RightParen if depth == 0 => return Ok(false),
                TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                    depth += 1;
                    argument_start = false;
                }
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                    depth = depth.saturating_sub(1);
                    argument_start = false;
                }
                TokenKind::Newline | TokenKind::End => return Ok(false),
                _ => argument_start = false,
            }
        }
        Ok(false)
    }

    fn start_call(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        kind: CallKind,
        min_bp: u8,
    ) -> Result<(), Error> {
        if self.token().kind != TokenKind::LeftParen {
            return Err(Error::syntax("expected '(' after a callable expression"));
        }
        self.advance();
        self.enter_delimiter()?;
        self.task(
            tasks,
            ExpressionTask::CallArguments(CallState {
                kind,
                arguments: Vec::new(),
                saw_keyword: false,
                min_bp,
            }),
        )
    }

    fn finish_call(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        values: &mut Vec<ExpressionId>,
        state: CallState,
    ) -> Result<(), Error> {
        if self.token().kind != TokenKind::RightParen {
            return Err(Error::syntax("expected ')' after call arguments"));
        }
        self.advance();
        self.leave_delimiter();
        let expression = match state.kind {
            CallKind::Call(target) => Expression::Call {
                target,
                arguments: state.arguments,
            },
            CallKind::Native(name) => Expression::NativeCall {
                name,
                arguments: state.arguments,
            },
            CallKind::Print => Expression::Print {
                arguments: state.arguments,
            },
        };
        let id = self.expression_node(expression, 0)?;
        self.finish_atom(tasks, values, id, state.min_bp)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_slice(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        values: &mut Vec<ExpressionId>,
        min_bp: u8,
        target: ExpressionId,
        start: Option<ExpressionId>,
        stop: Option<ExpressionId>,
        step: Option<ExpressionId>,
    ) -> Result<(), Error> {
        if self.token().kind != TokenKind::RightBracket {
            return Err(Error::syntax("expected ']' after a slice"));
        }
        self.advance();
        self.leave_delimiter();
        let id = self.expression_node(
            Expression::Slice {
                target,
                start,
                stop,
                step,
            },
            0,
        )?;
        self.finish_atom(tasks, values, id, min_bp)
    }

    fn schedule_slice_stop(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        values: &mut Vec<ExpressionId>,
        min_bp: u8,
        target: ExpressionId,
        start: Option<ExpressionId>,
    ) -> Result<(), Error> {
        if self.token().kind == TokenKind::RightBracket {
            return self.finish_slice(tasks, values, min_bp, target, start, None, None);
        }
        if self.token().kind == TokenKind::Colon {
            self.advance();
            if self.token().kind == TokenKind::RightBracket {
                return self.finish_slice(tasks, values, min_bp, target, start, None, None);
            }
            self.task(
                tasks,
                ExpressionTask::SliceStep {
                    min_bp,
                    target,
                    start,
                    stop: None,
                },
            )?;
            return self.task(tasks, ExpressionTask::Parse(0));
        }
        self.task(
            tasks,
            ExpressionTask::SliceStop {
                min_bp,
                target,
                start,
            },
        )?;
        self.task(tasks, ExpressionTask::Parse(0))
    }

    fn start_comprehension(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        state: ComprehensionState,
    ) -> Result<(), Error> {
        if !self.keyword("for") {
            return Err(Error::syntax("expected a comprehension clause"));
        }
        self.advance();
        self.allocate_node(0)?;
        let target = self.parse_target_list()?;
        if !self.keyword("in") {
            return Err(Error::syntax("expected 'in' after a comprehension target"));
        }
        self.advance();
        let mut state = state;
        state.target = Some(target);
        state.iterable = None;
        state.conditions.clear();
        self.task(tasks, ExpressionTask::ComprehensionIterable(state))?;
        self.task(tasks, ExpressionTask::Parse(2))
    }

    fn finish_comprehension(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        values: &mut Vec<ExpressionId>,
        mut state: ComprehensionState,
    ) -> Result<(), Error> {
        let target = state
            .target
            .take()
            .ok_or_else(|| Error::internal("comprehension target is missing"))?;
        let iterable = state
            .iterable
            .take()
            .ok_or_else(|| Error::internal("comprehension iterable is missing"))?;
        self.session.push_temporary(
            &mut state.clauses,
            ComprehensionClause {
                target,
                iterable,
                conditions: std::mem::take(&mut state.conditions),
            },
        )?;
        if self.keyword("for") {
            return self.start_comprehension(tasks, state);
        }
        let expected = match state.kind {
            ComprehensionKind::List(_) => TokenKind::RightBracket,
            ComprehensionKind::Dict(_, _) => TokenKind::RightBrace,
        };
        if self.token().kind != expected {
            return Err(Error::syntax("invalid comprehension terminator"));
        }
        self.advance();
        self.leave_delimiter();
        let expression = match state.kind {
            ComprehensionKind::List(element) => Expression::ListComprehension {
                element,
                clauses: state.clauses,
            },
            ComprehensionKind::Dict(key, value) => Expression::DictComprehension {
                key,
                value,
                clauses: state.clauses,
            },
        };
        let id = self.expression_node(expression, 0)?;
        self.finish_atom(tasks, values, id, state.min_bp)
    }

    fn push_embedded(
        &mut self,
        tasks: &mut Vec<ExpressionTask>,
        raw: SourceRegion,
    ) -> Result<(), Error> {
        let line = self.origin_line(raw.origin);
        let tokens = lex_region(&raw.text, self.session, line, false, raw.origin)?;
        self.session.push_temporary(
            &mut self.embedded,
            EmbeddedContext {
                source: raw.text,
                tokens,
                position: 0,
                origin: raw.origin,
            },
        )?;
        self.task(tasks, ExpressionTask::EmbeddedEnd)?;
        self.task(tasks, ExpressionTask::Parse(0))
    }

    pub(super) fn parse_expression_list(&mut self) -> Result<ExpressionId, Error> {
        let first = self.parse_expression()?;
        if self.token().kind != TokenKind::Comma {
            return Ok(first);
        }
        let mut elements = Vec::new();
        self.session.push_temporary(&mut elements, first)?;
        while self.token().kind == TokenKind::Comma {
            self.advance();
            if matches!(
                self.token().kind,
                TokenKind::Semicolon
                    | TokenKind::Newline
                    | TokenKind::Dedent
                    | TokenKind::End
                    | TokenKind::Equal
                    | TokenKind::Colon
            ) {
                break;
            }
            let element = self.parse_expression()?;
            self.session.push_temporary(&mut elements, element)?;
        }
        self.expression_node(
            Expression::Sequence {
                kind: SequenceKind::Tuple,
                elements,
            },
            0,
        )
    }

    pub(super) fn parse_expression(&mut self) -> Result<ExpressionId, Error> {
        let mut tasks = Vec::new();
        let mut values = Vec::new();
        let mut fstrings = Vec::new();
        let mut value_compared = false;
        self.task(&mut tasks, ExpressionTask::Parse(0))?;
        let embedded_depth = self.embedded.len();
        'expression: while let Some(task) = tasks.pop() {
            match task {
                ExpressionTask::Parse(min_bp) => {
                    if self.keyword("not") && min_bp <= 4 {
                        self.advance();
                        self.allocate_node(0)?;
                        self.task(
                            &mut tasks,
                            ExpressionTask::Prefix(PrefixOperator::Not, min_bp),
                        )?;
                        self.task(&mut tasks, ExpressionTask::Parse(4))?;
                        continue;
                    }
                    if self.token().kind == TokenKind::Minus {
                        self.advance();
                        self.allocate_node(0)?;
                        self.task(
                            &mut tasks,
                            ExpressionTask::Prefix(PrefixOperator::Negate, min_bp),
                        )?;
                        self.task(&mut tasks, ExpressionTask::Parse(8))?;
                        continue;
                    }
                    if let Some(expression) = self.simple_atom()? {
                        let id = self.expression_without_node(expression)?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                        continue;
                    }
                    let token = self.token();
                    match token.kind {
                        TokenKind::FString => {
                            let source = self.text(token).to_owned();
                            let origin = self.token_origin(token);
                            self.advance();
                            self.session
                                .note_error_position(token.line, origin.offset(0));
                            self.allocate_node(token.end - token.start)?;
                            self.enter_delimiter()?;
                            let mut raw_parts =
                                fstring::parse_parts(&source, origin, self.session)?;
                            raw_parts.reverse();
                            self.session.push_temporary(
                                &mut fstrings,
                                FStringFrame {
                                    raw_parts,
                                    parts: Vec::new(),
                                    pending: None,
                                    completion: FStringCompletion::Expression(min_bp),
                                },
                            )?;
                            self.task(&mut tasks, ExpressionTask::FStringStep)?;
                        }
                        TokenKind::Name
                            if self.text(token) == "len"
                                && self.peek(1).map(|token| token.kind)
                                    == Some(TokenKind::LeftParen) =>
                        {
                            self.advance();
                            if self.len_has_expansion()? {
                                self.start_call(
                                    &mut tasks,
                                    CallKind::Native("len".to_owned()),
                                    min_bp,
                                )?;
                            } else {
                                self.advance();
                                self.enter_delimiter()?;
                                self.task(&mut tasks, ExpressionTask::LenArgument(min_bp))?;
                                self.task(&mut tasks, ExpressionTask::Parse(0))?;
                            }
                        }
                        TokenKind::Name
                            if self.text(token) == "print"
                                && self.peek(1).map(|token| token.kind)
                                    == Some(TokenKind::LeftParen) =>
                        {
                            self.advance();
                            self.start_call(&mut tasks, CallKind::Print, min_bp)?;
                        }
                        TokenKind::Name if self.associated_native_name().is_some() => {
                            let name = self.associated_native_name().ok_or_else(|| {
                                Error::internal("associated native name is missing")
                            })?;
                            self.advance();
                            self.advance();
                            self.advance();
                            self.start_call(&mut tasks, CallKind::Native(name.to_owned()), min_bp)?;
                        }
                        TokenKind::Name
                            if self.peek(1).map(|token| token.kind)
                                == Some(TokenKind::LeftParen)
                                && Self::native_name(self.text(token)) =>
                        {
                            let name = self.text(token).to_owned();
                            self.advance();
                            self.start_call(&mut tasks, CallKind::Native(name), min_bp)?;
                        }
                        TokenKind::LeftParen => {
                            self.advance();
                            self.enter_delimiter()?;
                            if self.token().kind == TokenKind::RightParen {
                                self.advance();
                                self.leave_delimiter();
                                let id = self.expression_node(
                                    Expression::Sequence {
                                        kind: SequenceKind::Tuple,
                                        elements: Vec::new(),
                                    },
                                    0,
                                )?;
                                self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                            } else {
                                self.task(&mut tasks, ExpressionTask::GroupAfter(min_bp))?;
                                self.task(&mut tasks, ExpressionTask::Parse(0))?;
                            }
                        }
                        TokenKind::LeftBracket => {
                            self.advance();
                            self.enter_delimiter()?;
                            if self.token().kind == TokenKind::RightBracket {
                                self.advance();
                                self.leave_delimiter();
                                let id = self.expression_node(
                                    Expression::Sequence {
                                        kind: SequenceKind::List,
                                        elements: Vec::new(),
                                    },
                                    0,
                                )?;
                                self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                            } else {
                                self.task(&mut tasks, ExpressionTask::ListAfter(min_bp))?;
                                self.task(&mut tasks, ExpressionTask::Parse(0))?;
                            }
                        }
                        TokenKind::LeftBrace => {
                            self.advance();
                            self.enter_delimiter()?;
                            if self.token().kind == TokenKind::RightBrace {
                                self.advance();
                                self.leave_delimiter();
                                let id = self.expression_node(
                                    Expression::Dict {
                                        entries: Vec::new(),
                                    },
                                    0,
                                )?;
                                self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                            } else {
                                self.task(
                                    &mut tasks,
                                    ExpressionTask::DictKey {
                                        min_bp,
                                        entries: Vec::new(),
                                    },
                                )?;
                                self.task(&mut tasks, ExpressionTask::Parse(0))?;
                            }
                        }
                        _ => return Err(Error::syntax("expected an expression")),
                    }
                }
                ExpressionTask::Loop(min_bp, compared) => {
                    if matches!(self.token().kind, TokenKind::String | TokenKind::FString) {
                        let left = Self::pop_value(&mut values)?;
                        self.task(
                            &mut tasks,
                            ExpressionTask::Binary {
                                min_bp,
                                left,
                                operator: BinaryOperator::Add,
                            },
                        )?;
                        self.task(&mut tasks, ExpressionTask::Parse(10))?;
                        continue;
                    }
                    if self.token().kind == TokenKind::Dot {
                        self.advance();
                        let method = self.token();
                        if method.kind != TokenKind::Name {
                            return Err(Error::syntax("expected a method name after '.'"));
                        }
                        if self.text(method).starts_with("__") {
                            return Err(Error::syntax("dunder attributes are not available"));
                        }
                        let name = self.text(method).to_owned();
                        self.advance();
                        let target = Self::pop_value(&mut values)?;
                        let id = self.expression_node(
                            Expression::GetAttribute { target, name },
                            method.end - method.start,
                        )?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                        continue;
                    }
                    if self.token().kind == TokenKind::LeftParen {
                        let target = Self::pop_value(&mut values)?;
                        self.start_call(&mut tasks, CallKind::Call(target), min_bp)?;
                        continue;
                    }
                    if self.token().kind == TokenKind::LeftBracket {
                        self.advance();
                        self.enter_delimiter()?;
                        let target = Self::pop_value(&mut values)?;
                        if self.token().kind == TokenKind::Colon {
                            self.advance();
                            self.schedule_slice_stop(
                                &mut tasks,
                                &mut values,
                                min_bp,
                                target,
                                None,
                            )?;
                        } else {
                            self.task(&mut tasks, ExpressionTask::SliceFirst { min_bp, target })?;
                            self.task(&mut tasks, ExpressionTask::Parse(0))?;
                        }
                        continue;
                    }
                    if self.keyword("if") && min_bp <= 1 {
                        let value = Self::pop_value(&mut values)?;
                        self.advance();
                        self.allocate_node(0)?;
                        self.task(
                            &mut tasks,
                            ExpressionTask::ConditionalCondition { min_bp, value },
                        )?;
                        self.task(&mut tasks, ExpressionTask::Parse(2))?;
                        continue;
                    }
                    let (left_bp, right_bp, operator) = if self.keyword("or") {
                        (2, 3, BinaryOperator::Or)
                    } else if self.keyword("and") {
                        (3, 4, BinaryOperator::And)
                    } else if !compared && self.keyword("in") {
                        (5, 6, BinaryOperator::Contains(false))
                    } else if !compared
                        && self.keyword("not")
                        && self.peek(1).is_some_and(|token| {
                            token.kind == TokenKind::Name && self.text(token) == "in"
                        })
                    {
                        (5, 6, BinaryOperator::Contains(true))
                    } else {
                        let operator = match self.token().kind {
                            TokenKind::EqualEqual if !compared => {
                                Some(BinaryOperator::Compare(CompareOp::Equal))
                            }
                            TokenKind::NotEqual if !compared => {
                                Some(BinaryOperator::Compare(CompareOp::NotEqual))
                            }
                            TokenKind::Less if !compared => {
                                Some(BinaryOperator::Compare(CompareOp::Less))
                            }
                            TokenKind::LessEqual if !compared => {
                                Some(BinaryOperator::Compare(CompareOp::LessEqual))
                            }
                            TokenKind::Greater if !compared => {
                                Some(BinaryOperator::Compare(CompareOp::Greater))
                            }
                            TokenKind::GreaterEqual if !compared => {
                                Some(BinaryOperator::Compare(CompareOp::GreaterEqual))
                            }
                            TokenKind::Plus => Some(BinaryOperator::Add),
                            TokenKind::Minus => Some(BinaryOperator::Subtract),
                            TokenKind::Star => Some(BinaryOperator::Multiply),
                            TokenKind::DoubleSlash => Some(BinaryOperator::FloorDivide),
                            TokenKind::Slash => Some(BinaryOperator::Divide),
                            TokenKind::Percent => Some(BinaryOperator::Modulo),
                            TokenKind::DoubleStar => Some(BinaryOperator::Power),
                            _ => None,
                        };
                        let Some(operator) = operator else {
                            value_compared = compared;
                            continue 'expression;
                        };
                        match operator {
                            BinaryOperator::Compare(_) => (5, 6, operator),
                            BinaryOperator::Add | BinaryOperator::Subtract => (6, 7, operator),
                            BinaryOperator::Multiply
                            | BinaryOperator::FloorDivide
                            | BinaryOperator::Divide
                            | BinaryOperator::Modulo => (7, 8, operator),
                            BinaryOperator::Power => (9, 8, operator),
                            _ => return Err(Error::internal("invalid binary parser operator")),
                        }
                    };
                    if left_bp < min_bp {
                        value_compared = compared;
                        continue;
                    }
                    let left = Self::pop_value(&mut values)?;
                    self.advance();
                    if matches!(operator, BinaryOperator::Contains(true)) {
                        self.advance();
                    }
                    self.task(
                        &mut tasks,
                        ExpressionTask::Binary {
                            min_bp,
                            left,
                            operator,
                        },
                    )?;
                    self.task(&mut tasks, ExpressionTask::Parse(right_bp))?;
                }
                ExpressionTask::Prefix(operator, min_bp) => {
                    let value = Self::pop_value(&mut values)?;
                    let compared = value_compared;
                    let expression = match operator {
                        PrefixOperator::Not => Expression::Not(value),
                        PrefixOperator::Negate => Expression::Negate(value),
                    };
                    let id = self.expression_without_node(expression)?;
                    self.value(&mut values, id)?;
                    self.task(&mut tasks, ExpressionTask::Loop(min_bp, compared))?;
                }
                ExpressionTask::Binary {
                    min_bp,
                    left,
                    operator,
                } => {
                    let right = Self::pop_value(&mut values)?;
                    let compared = value_compared
                        || matches!(
                            operator,
                            BinaryOperator::Compare(_) | BinaryOperator::Contains(_)
                        );
                    self.allocate_node(0)?;
                    let expression = match operator {
                        BinaryOperator::Or => Expression::Or(left, right),
                        BinaryOperator::And => Expression::And(left, right),
                        BinaryOperator::Contains(negated) => Expression::Contains {
                            item: left,
                            container: right,
                            negated,
                        },
                        BinaryOperator::Compare(op) => Expression::Compare(left, right, op),
                        BinaryOperator::Add => Expression::Add(left, right),
                        BinaryOperator::Subtract => Expression::Subtract(left, right),
                        BinaryOperator::Multiply => Expression::Multiply(left, right),
                        BinaryOperator::FloorDivide => Expression::FloorDivide(left, right),
                        BinaryOperator::Divide => Expression::Divide(left, right),
                        BinaryOperator::Modulo => Expression::Modulo(left, right),
                        BinaryOperator::Power => Expression::Power(left, right),
                    };
                    let id = self.expression_without_node(expression)?;
                    self.value(&mut values, id)?;
                    self.task(&mut tasks, ExpressionTask::Loop(min_bp, compared))?;
                }
                ExpressionTask::ConditionalCondition { min_bp, value } => {
                    let condition = Self::pop_value(&mut values)?;
                    if !self.keyword("else") {
                        return Err(Error::syntax(
                            "expected 'else' after a conditional expression",
                        ));
                    }
                    self.advance();
                    self.task(
                        &mut tasks,
                        ExpressionTask::ConditionalFallback {
                            min_bp,
                            value,
                            condition,
                        },
                    )?;
                    self.task(&mut tasks, ExpressionTask::Parse(1))?;
                }
                ExpressionTask::ConditionalFallback {
                    min_bp,
                    value,
                    condition,
                } => {
                    let fallback = Self::pop_value(&mut values)?;
                    let compared = value_compared;
                    let id = self.expression_without_node(Expression::Conditional {
                        value,
                        condition,
                        fallback,
                    })?;
                    self.value(&mut values, id)?;
                    self.task(&mut tasks, ExpressionTask::Loop(min_bp, compared))?;
                }
                ExpressionTask::GroupAfter(min_bp) => {
                    let first = Self::pop_value(&mut values)?;
                    if self.token().kind == TokenKind::Comma {
                        self.advance();
                        let mut elements = Vec::new();
                        self.session.push_temporary(&mut elements, first)?;
                        self.task(&mut tasks, ExpressionTask::TupleRest { min_bp, elements })?;
                    } else {
                        if self.token().kind != TokenKind::RightParen {
                            return Err(Error::syntax("expected closing parenthesis"));
                        }
                        self.advance();
                        self.leave_delimiter();
                        self.finish_atom(&mut tasks, &mut values, first, min_bp)?;
                    }
                }
                ExpressionTask::TupleRest { min_bp, elements } => {
                    if self.token().kind == TokenKind::RightParen {
                        self.advance();
                        self.leave_delimiter();
                        let id = self.expression_node(
                            Expression::Sequence {
                                kind: SequenceKind::Tuple,
                                elements,
                            },
                            0,
                        )?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                    } else {
                        self.task(
                            &mut tasks,
                            ExpressionTask::TupleElement { min_bp, elements },
                        )?;
                        self.task(&mut tasks, ExpressionTask::Parse(0))?;
                    }
                }
                ExpressionTask::TupleElement {
                    min_bp,
                    mut elements,
                } => {
                    let value = Self::pop_value(&mut values)?;
                    self.session.push_temporary(&mut elements, value)?;
                    if self.token().kind == TokenKind::Comma {
                        self.advance();
                        self.task(&mut tasks, ExpressionTask::TupleRest { min_bp, elements })?;
                    } else {
                        if self.token().kind != TokenKind::RightParen {
                            return Err(Error::syntax("expected ')' after a tuple"));
                        }
                        self.advance();
                        self.leave_delimiter();
                        let id = self.expression_node(
                            Expression::Sequence {
                                kind: SequenceKind::Tuple,
                                elements,
                            },
                            0,
                        )?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                    }
                }
                ExpressionTask::ListAfter(min_bp) => {
                    let first = Self::pop_value(&mut values)?;
                    if self.keyword("for") {
                        self.start_comprehension(
                            &mut tasks,
                            ComprehensionState {
                                kind: ComprehensionKind::List(first),
                                clauses: Vec::new(),
                                target: None,
                                iterable: None,
                                conditions: Vec::new(),
                                min_bp,
                            },
                        )?;
                    } else {
                        let mut elements = Vec::new();
                        self.session.push_temporary(&mut elements, first)?;
                        if self.token().kind == TokenKind::Comma {
                            self.advance();
                            self.task(&mut tasks, ExpressionTask::ListRest { min_bp, elements })?;
                        } else {
                            if self.token().kind != TokenKind::RightBracket {
                                return Err(Error::syntax("expected ']' after a list"));
                            }
                            self.advance();
                            self.leave_delimiter();
                            let id = self.expression_node(
                                Expression::Sequence {
                                    kind: SequenceKind::List,
                                    elements,
                                },
                                0,
                            )?;
                            self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                        }
                    }
                }
                ExpressionTask::ListRest { min_bp, elements } => {
                    if self.token().kind == TokenKind::RightBracket {
                        self.advance();
                        self.leave_delimiter();
                        let id = self.expression_node(
                            Expression::Sequence {
                                kind: SequenceKind::List,
                                elements,
                            },
                            0,
                        )?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                    } else {
                        self.task(&mut tasks, ExpressionTask::ListElement { min_bp, elements })?;
                        self.task(&mut tasks, ExpressionTask::Parse(0))?;
                    }
                }
                ExpressionTask::ListElement {
                    min_bp,
                    mut elements,
                } => {
                    let value = Self::pop_value(&mut values)?;
                    self.session.push_temporary(&mut elements, value)?;
                    if self.token().kind == TokenKind::Comma {
                        self.advance();
                        self.task(&mut tasks, ExpressionTask::ListRest { min_bp, elements })?;
                    } else {
                        if self.token().kind != TokenKind::RightBracket {
                            return Err(Error::syntax("expected ']' after a list"));
                        }
                        self.advance();
                        self.leave_delimiter();
                        let id = self.expression_node(
                            Expression::Sequence {
                                kind: SequenceKind::List,
                                elements,
                            },
                            0,
                        )?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                    }
                }
                ExpressionTask::DictKey { min_bp, entries } => {
                    let key = Self::pop_value(&mut values)?;
                    if self.token().kind != TokenKind::Colon {
                        return Err(Error::syntax("expected ':' after a dict key"));
                    }
                    self.advance();
                    self.task(
                        &mut tasks,
                        ExpressionTask::DictValue {
                            min_bp,
                            entries,
                            key,
                        },
                    )?;
                    self.task(&mut tasks, ExpressionTask::Parse(0))?;
                }
                ExpressionTask::DictValue {
                    min_bp,
                    entries,
                    key,
                } => {
                    let value = Self::pop_value(&mut values)?;
                    if self.keyword("for") {
                        if !entries.is_empty() {
                            return Err(Error::syntax("expected '}' after a dict"));
                        }
                        self.start_comprehension(
                            &mut tasks,
                            ComprehensionState {
                                kind: ComprehensionKind::Dict(key, value),
                                clauses: Vec::new(),
                                target: None,
                                iterable: None,
                                conditions: Vec::new(),
                                min_bp,
                            },
                        )?;
                    } else {
                        let mut entries = entries;
                        self.session.push_temporary(&mut entries, (key, value))?;
                        if self.token().kind == TokenKind::Comma {
                            self.advance();
                        } else if self.token().kind != TokenKind::RightBrace {
                            return Err(Error::syntax("expected '}' after a dict"));
                        }
                        self.task(&mut tasks, ExpressionTask::DictRest { min_bp, entries })?;
                    }
                }
                ExpressionTask::DictRest { min_bp, entries } => {
                    if self.token().kind == TokenKind::RightBrace {
                        self.advance();
                        self.leave_delimiter();
                        let id = self.expression_node(Expression::Dict { entries }, 0)?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                    } else {
                        self.task(&mut tasks, ExpressionTask::DictKey { min_bp, entries })?;
                        self.task(&mut tasks, ExpressionTask::Parse(0))?;
                    }
                }
                ExpressionTask::CallArguments(mut state) => {
                    if self.token().kind == TokenKind::RightParen {
                        self.finish_call(&mut tasks, &mut values, state)?;
                        continue;
                    }
                    let kind = if self.token().kind == TokenKind::Star {
                        self.advance();
                        self.allocate_node(0)?;
                        ArgumentKind::ExpandSequence
                    } else if self.token().kind == TokenKind::DoubleStar {
                        self.advance();
                        self.allocate_node(0)?;
                        ArgumentKind::ExpandMapping
                    } else if self.token().kind == TokenKind::Name
                        && self.peek(1).map(|token| token.kind) == Some(TokenKind::Equal)
                    {
                        let token = self.token();
                        let name = self.text(token).to_owned();
                        for argument in &state.arguments {
                            self.session.work(1)?;
                            if matches!(&argument.kind, ArgumentKind::Keyword(existing) if existing == &name)
                            {
                                return Err(Error::syntax("duplicate keyword argument"));
                            }
                        }
                        self.advance();
                        self.advance();
                        self.allocate_node(token.end - token.start)?;
                        state.saw_keyword = true;
                        ArgumentKind::Keyword(name)
                    } else {
                        if state.saw_keyword {
                            return Err(Error::syntax("positional argument follows a keyword"));
                        }
                        ArgumentKind::Positional
                    };
                    self.task(&mut tasks, ExpressionTask::CallArgument(state, kind))?;
                    self.task(&mut tasks, ExpressionTask::Parse(0))?;
                }
                ExpressionTask::CallArgument(mut state, kind) => {
                    let value = Self::pop_value(&mut values)?;
                    self.session
                        .push_temporary(&mut state.arguments, Argument { value, kind })?;
                    if self.token().kind == TokenKind::Comma {
                        self.advance();
                        self.task(&mut tasks, ExpressionTask::CallArguments(state))?;
                    } else {
                        self.finish_call(&mut tasks, &mut values, state)?;
                    }
                }
                ExpressionTask::LenArgument(min_bp) => {
                    let value = Self::pop_value(&mut values)?;
                    if self.token().kind != TokenKind::RightParen {
                        return Err(Error::syntax("expected ')' after len argument"));
                    }
                    self.advance();
                    self.leave_delimiter();
                    let id = self.expression_node(Expression::Len(value), 0)?;
                    self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                }
                ExpressionTask::SliceFirst { min_bp, target } => {
                    let first = Self::pop_value(&mut values)?;
                    if self.token().kind != TokenKind::Colon {
                        if self.token().kind != TokenKind::RightBracket {
                            return Err(Error::syntax("expected ']' after an index"));
                        }
                        self.advance();
                        self.leave_delimiter();
                        let id = self.expression_node(
                            Expression::Index {
                                target,
                                index: first,
                            },
                            0,
                        )?;
                        self.finish_atom(&mut tasks, &mut values, id, min_bp)?;
                    } else {
                        self.advance();
                        self.schedule_slice_stop(
                            &mut tasks,
                            &mut values,
                            min_bp,
                            target,
                            Some(first),
                        )?;
                    }
                }
                ExpressionTask::SliceStop {
                    min_bp,
                    target,
                    start,
                } => {
                    let stop = Self::pop_value(&mut values)?;
                    if self.token().kind == TokenKind::Colon {
                        self.advance();
                        if self.token().kind == TokenKind::RightBracket {
                            self.finish_slice(
                                &mut tasks,
                                &mut values,
                                min_bp,
                                target,
                                start,
                                Some(stop),
                                None,
                            )?;
                        } else {
                            self.task(
                                &mut tasks,
                                ExpressionTask::SliceStep {
                                    min_bp,
                                    target,
                                    start,
                                    stop: Some(stop),
                                },
                            )?;
                            self.task(&mut tasks, ExpressionTask::Parse(0))?;
                        }
                    } else {
                        self.finish_slice(
                            &mut tasks,
                            &mut values,
                            min_bp,
                            target,
                            start,
                            Some(stop),
                            None,
                        )?;
                    }
                }
                ExpressionTask::SliceStep {
                    min_bp,
                    target,
                    start,
                    stop,
                } => {
                    let step = Self::pop_value(&mut values)?;
                    self.finish_slice(
                        &mut tasks,
                        &mut values,
                        min_bp,
                        target,
                        start,
                        stop,
                        Some(step),
                    )?;
                }
                ExpressionTask::ComprehensionIterable(mut state) => {
                    state.iterable = Some(Self::pop_value(&mut values)?);
                    self.task(&mut tasks, ExpressionTask::ComprehensionConditions(state))?;
                }
                ExpressionTask::ComprehensionConditions(state) => {
                    if self.keyword("if") {
                        self.advance();
                        self.allocate_node(0)?;
                        self.task(&mut tasks, ExpressionTask::ComprehensionCondition(state))?;
                        self.task(&mut tasks, ExpressionTask::Parse(2))?;
                    } else {
                        self.finish_comprehension(&mut tasks, &mut values, state)?;
                    }
                }
                ExpressionTask::ComprehensionCondition(mut state) => {
                    let condition = Self::pop_value(&mut values)?;
                    self.session
                        .push_temporary(&mut state.conditions, condition)?;
                    self.task(&mut tasks, ExpressionTask::ComprehensionConditions(state))?;
                }
                ExpressionTask::FStringStep => {
                    let raw = {
                        let frame = fstrings
                            .last_mut()
                            .ok_or_else(|| Error::internal("f-string frame is missing"))?;
                        frame.raw_parts.pop()
                    };
                    let Some(raw) = raw else {
                        let frame = fstrings
                            .pop()
                            .ok_or_else(|| Error::internal("f-string frame is missing"))?;
                        let id = self.syntax.push_fstring_parts(frame.parts, self.session)?;
                        match frame.completion {
                            FStringCompletion::Expression(min_bp) => {
                                self.leave_delimiter();
                                let expression =
                                    self.expression_without_node(Expression::FString(id))?;
                                self.finish_atom(&mut tasks, &mut values, expression, min_bp)?;
                            }
                            FStringCompletion::Spec => {
                                let parent = fstrings.last_mut().ok_or_else(|| {
                                    Error::internal("parent f-string frame is missing")
                                })?;
                                let pending = parent.pending.take().ok_or_else(|| {
                                    Error::internal("pending f-string expression is missing")
                                })?;
                                self.session.push_temporary(
                                    &mut parent.parts,
                                    FStringPart::Expression(ExpressionPart {
                                        value: pending.value.ok_or_else(|| {
                                            Error::internal("f-string value is missing")
                                        })?,
                                        conversion: pending.conversion,
                                        debug: pending.debug,
                                        spec: Some(id),
                                    }),
                                )?;
                                self.task(&mut tasks, ExpressionTask::FStringStep)?;
                            }
                        }
                        continue;
                    };
                    match raw {
                        RawPart::Text(text) => {
                            self.allocate_node(text.len())?;
                            let frame = fstrings
                                .last_mut()
                                .ok_or_else(|| Error::internal("f-string frame is missing"))?;
                            self.session
                                .push_temporary(&mut frame.parts, FStringPart::Text(text))?;
                            self.task(&mut tasks, ExpressionTask::FStringStep)?;
                        }
                        RawPart::Expression(raw) => {
                            self.allocate_node(raw.source.len())?;
                            let line = self.origin_line(raw.origin);
                            self.session.note_error_position(line, raw.origin.offset(0));
                            let metadata = fstring::parse_metadata(&raw, self.session)?;
                            let frame = fstrings
                                .last_mut()
                                .ok_or_else(|| Error::internal("f-string frame is missing"))?;
                            frame.pending = Some(PendingFStringExpression {
                                value: None,
                                conversion: metadata.conversion,
                                debug: metadata.debug,
                                spec: metadata.spec,
                            });
                            self.task(&mut tasks, ExpressionTask::FStringValue)?;
                            self.push_embedded(&mut tasks, metadata.source)?;
                        }
                    }
                }
                ExpressionTask::FStringValue => {
                    let value = Self::pop_value(&mut values)?;
                    let spec = {
                        let frame = fstrings
                            .last_mut()
                            .ok_or_else(|| Error::internal("f-string frame is missing"))?;
                        let pending = frame.pending.as_mut().ok_or_else(|| {
                            Error::internal("pending f-string expression is missing")
                        })?;
                        pending.value = Some(value);
                        pending.spec.take()
                    };
                    if let Some(mut raw_parts) = spec {
                        raw_parts.reverse();
                        self.session.push_temporary(
                            &mut fstrings,
                            FStringFrame {
                                raw_parts,
                                parts: Vec::new(),
                                pending: None,
                                completion: FStringCompletion::Spec,
                            },
                        )?;
                        self.task(&mut tasks, ExpressionTask::FStringStep)?;
                    } else {
                        let frame = fstrings
                            .last_mut()
                            .ok_or_else(|| Error::internal("f-string frame is missing"))?;
                        let pending = frame.pending.take().ok_or_else(|| {
                            Error::internal("pending f-string expression is missing")
                        })?;
                        self.session.push_temporary(
                            &mut frame.parts,
                            FStringPart::Expression(ExpressionPart {
                                value,
                                conversion: pending.conversion,
                                debug: pending.debug,
                                spec: None,
                            }),
                        )?;
                        self.task(&mut tasks, ExpressionTask::FStringStep)?;
                    }
                }
                ExpressionTask::EmbeddedEnd => {
                    while self.token().kind == TokenKind::Newline {
                        self.advance();
                    }
                    if self.token().kind != TokenKind::End {
                        return Err(Error::syntax("invalid expression inside f-string"));
                    }
                    self.embedded
                        .pop()
                        .ok_or_else(|| Error::internal("embedded parser context is missing"))?;
                }
            }
        }
        if self.embedded.len() != embedded_depth {
            return Err(Error::internal("embedded parser context leaked"));
        }
        if values.len() != 1 {
            return Err(Error::internal(
                "expression parser produced multiple values",
            ));
        }
        Self::pop_value(&mut values)
    }

    pub(super) fn parse_target_list(&mut self) -> Result<TargetId, Error> {
        let mut tasks = Vec::new();
        self.session.push_temporary(
            &mut tasks,
            TargetTask::List {
                parenthesized: false,
            },
        )?;
        let mut values = Vec::new();
        while let Some(task) = tasks.pop() {
            match task {
                TargetTask::List { parenthesized } => {
                    self.session.push_temporary(
                        &mut tasks,
                        TargetTask::Primary {
                            parenthesized,
                            elements: Vec::new(),
                            tuple: false,
                        },
                    )?;
                }
                TargetTask::Primary {
                    parenthesized,
                    mut elements,
                    tuple,
                } => {
                    let token = self.token();
                    match token.kind {
                        TokenKind::Name => {
                            let name = self.text(token).to_owned();
                            if !Self::target_name_allowed(&name) {
                                return Err(Error::syntax("cannot assign to a keyword"));
                            }
                            self.advance();
                            let id =
                                self.target_node(Target::Name(name), token.end - token.start)?;
                            self.session.push_temporary(&mut elements, id)?;
                            self.session.push_temporary(
                                &mut tasks,
                                TargetTask::After {
                                    parenthesized,
                                    elements,
                                    tuple,
                                },
                            )?;
                        }
                        TokenKind::LeftParen => {
                            self.advance();
                            self.enter_delimiter()?;
                            self.session.push_temporary(
                                &mut tasks,
                                TargetTask::Nested {
                                    parenthesized,
                                    elements,
                                    tuple,
                                },
                            )?;
                            self.session.push_temporary(
                                &mut tasks,
                                TargetTask::List {
                                    parenthesized: true,
                                },
                            )?;
                        }
                        _ => return Err(Error::syntax("expected an unpack target")),
                    }
                }
                TargetTask::Nested {
                    parenthesized,
                    mut elements,
                    tuple,
                } => {
                    let value = values
                        .pop()
                        .ok_or_else(|| Error::internal("nested target value is missing"))?;
                    self.session.push_temporary(&mut elements, value)?;
                    self.session.push_temporary(
                        &mut tasks,
                        TargetTask::After {
                            parenthesized,
                            elements,
                            tuple,
                        },
                    )?;
                }
                TargetTask::After {
                    parenthesized,
                    elements,
                    tuple,
                } => {
                    let mut tuple = tuple;
                    if self.token().kind == TokenKind::Comma {
                        tuple = true;
                        self.advance();
                        let trailing = self.token().kind == TokenKind::RightParen
                            || (!parenthesized
                                && (self.token().kind == TokenKind::Equal || self.keyword("in")));
                        if !trailing {
                            self.session.push_temporary(
                                &mut tasks,
                                TargetTask::Primary {
                                    parenthesized,
                                    elements,
                                    tuple,
                                },
                            )?;
                            continue;
                        }
                    }
                    if parenthesized {
                        if self.token().kind != TokenKind::RightParen {
                            return Err(Error::syntax("expected ')' after an unpack target"));
                        }
                        self.advance();
                        self.leave_delimiter();
                    }
                    let id = if tuple {
                        self.target_node(Target::Tuple(elements), 0)?
                    } else {
                        elements
                            .into_iter()
                            .next()
                            .ok_or_else(|| Error::internal("target list is empty"))?
                    };
                    self.session.push_temporary(&mut values, id)?;
                }
            }
        }
        if values.len() != 1 {
            return Err(Error::internal(
                "target parser produced an invalid value count",
            ));
        }
        values
            .pop()
            .ok_or_else(|| Error::internal("target value is missing"))
    }

    pub(super) fn chain_target(&mut self, expression: ExpressionId) -> Result<TargetId, Error> {
        let mut tasks = Vec::new();
        let mut values = Vec::new();
        self.session
            .push_temporary(&mut tasks, (expression, false))?;
        while let Some((id, visited)) = tasks.pop() {
            if visited {
                let elements = match self.syntax.expression(id) {
                    Expression::Sequence {
                        kind: SequenceKind::Tuple,
                        elements,
                    } => elements.len(),
                    _ => return Err(Error::syntax("chain assignment targets must be names")),
                };
                let start = values
                    .len()
                    .checked_sub(elements)
                    .ok_or_else(|| Error::internal("chain target value stack is inconsistent"))?;
                let mut targets = Vec::new();
                for target in values.drain(start..) {
                    self.session.push_temporary(&mut targets, target)?;
                }
                let target = self
                    .syntax
                    .push_target(Target::Tuple(targets), self.session)?;
                self.session.push_temporary(&mut values, target)?;
                continue;
            }
            match self.syntax.expression(id) {
                Expression::Name(name) => {
                    let name = Self::temporary_string(self.session, name)?;
                    let target = self.syntax.push_target(Target::Name(name), self.session)?;
                    self.session.push_temporary(&mut values, target)?;
                }
                Expression::Sequence {
                    kind: SequenceKind::Tuple,
                    elements,
                } => {
                    self.session.push_temporary(&mut tasks, (id, true))?;
                    for child in elements.iter().rev().copied() {
                        self.session.push_temporary(&mut tasks, (child, false))?;
                    }
                }
                _ => return Err(Error::syntax("chain assignment targets must be names")),
            }
        }
        if values.len() != 1 {
            return Err(Error::internal(
                "chain target conversion produced multiple values",
            ));
        }
        values
            .pop()
            .ok_or_else(|| Error::internal("chain target value is missing"))
    }
}
