#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented
)]

use super::*;

#[derive(Debug)]
pub(crate) struct ComprehensionClause {
    pub(crate) target: Target,
    pub(crate) iterable: Expression,
    pub(crate) conditions: Vec<Expression>,
}

#[derive(Debug)]
pub(crate) struct Parameter {
    pub(crate) name: String,
    pub(crate) annotation: Option<String>,
    pub(crate) default: Option<Expression>,
}

#[derive(Debug)]
pub(crate) struct SchemaFieldNode {
    pub(crate) name: String,
    pub(crate) annotation: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct VariadicParameter {
    pub(crate) name: String,
    pub(crate) annotation: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Parameters {
    pub(crate) ordinary: Vec<Parameter>,
    pub(crate) varargs: Option<VariadicParameter>,
    pub(crate) kwargs: Option<VariadicParameter>,
}

#[derive(Debug)]
pub(crate) enum ArgumentKind {
    Positional,
    Keyword(String),
    ExpandSequence,
    ExpandMapping,
}

#[derive(Debug)]
pub(crate) struct Argument {
    pub(crate) value: Expression,
    pub(crate) kind: ArgumentKind,
}

pub(crate) fn native_function_signature(
    function: NativeFunction,
) -> (&'static [&'static str], bool) {
    let signature: &'static [&'static str] = match function {
        NativeFunction::Input | NativeFunction::Vfs | NativeFunction::Dict => &[],
        NativeFunction::Vm => ResourceLimits::VM_OPTION_NAMES,
        NativeFunction::Range => &["start", "stop", "step"],
        NativeFunction::Format => &["value", "spec"],
        NativeFunction::ReadFile
        | NativeFunction::PathExists
        | NativeFunction::DeleteFile
        | NativeFunction::MakeDir
        | NativeFunction::ListDir
        | NativeFunction::DeleteDir => &["path"],
        NativeFunction::WriteFile => &["path", "text"],
        NativeFunction::RenameFile | NativeFunction::RenameDir => &["old_path", "new_path"],
        NativeFunction::CopyFile | NativeFunction::CopyDir => &["source_path", "destination_path"],
        NativeFunction::Int
        | NativeFunction::Float
        | NativeFunction::Bool
        | NativeFunction::Str
        | NativeFunction::Repr
        | NativeFunction::Ascii
        | NativeFunction::List
        | NativeFunction::Tuple => &["value"],
        NativeFunction::Wrap => &["schema", "data"],
        NativeFunction::Unwrap => &["record"],
    };
    let empty_is_zero_slots = matches!(
        function,
        NativeFunction::Int
            | NativeFunction::Float
            | NativeFunction::Bool
            | NativeFunction::Str
            | NativeFunction::List
            | NativeFunction::Tuple
    );
    (signature, empty_is_zero_slots)
}

#[derive(Debug)]
pub(crate) enum Expression {
    None,
    Bool(bool),
    Integer(String),
    Float(String),
    String(String),
    FString(Vec<FStringPart>),
    Name(String),
    Sequence {
        kind: SequenceKind,
        elements: Vec<Expression>,
    },
    Dict {
        entries: Vec<(Expression, Expression)>,
    },
    ListComprehension {
        element: Box<Expression>,
        clauses: Vec<ComprehensionClause>,
    },
    DictComprehension {
        key: Box<Expression>,
        value: Box<Expression>,
        clauses: Vec<ComprehensionClause>,
    },
    Index {
        target: Box<Expression>,
        index: Box<Expression>,
    },
    GetAttribute {
        target: Box<Expression>,
        name: String,
    },
    Slice {
        target: Box<Expression>,
        start: Option<Box<Expression>>,
        stop: Option<Box<Expression>>,
        step: Option<Box<Expression>>,
    },
    Len(Box<Expression>),
    NativeCall {
        name: String,
        arguments: Vec<Argument>,
    },
    Print {
        arguments: Vec<Argument>,
    },
    Call {
        target: Box<Expression>,
        arguments: Vec<Argument>,
    },
    Not(Box<Expression>),
    And(Box<Expression>, Box<Expression>),
    Or(Box<Expression>, Box<Expression>),
    Conditional {
        value: Box<Expression>,
        condition: Box<Expression>,
        fallback: Box<Expression>,
    },
    Add(Box<Expression>, Box<Expression>),
    Subtract(Box<Expression>, Box<Expression>),
    Multiply(Box<Expression>, Box<Expression>),
    FloorDivide(Box<Expression>, Box<Expression>),
    Divide(Box<Expression>, Box<Expression>),
    Modulo(Box<Expression>, Box<Expression>),
    Power(Box<Expression>, Box<Expression>),
    Negate(Box<Expression>),
    Compare(Box<Expression>, Box<Expression>, CompareOp),
    Contains {
        item: Box<Expression>,
        container: Box<Expression>,
        negated: bool,
    },
}

#[derive(Debug)]
pub(crate) enum Target {
    Name(String),
    Tuple(Vec<Target>),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum AugmentedOperator {
    Add,
    Subtract,
    Multiply,
    FloorDivide,
    Divide,
    Modulo,
    Power,
}

#[derive(Debug)]
pub(crate) struct Statement {
    pub(crate) kind: StatementKind,
    pub(crate) line: u32,
}

#[derive(Debug)]
pub(crate) struct ExceptClause {
    pub(crate) filters: Option<Vec<ErrorKind>>,
    pub(crate) binding: Option<String>,
    pub(crate) body: Vec<Statement>,
}

#[derive(Debug)]
pub(crate) enum StatementKind {
    ImportAddon(Vec<(String, String)>),
    ImportModule {
        source: String,
        local: String,
        aliased: bool,
    },
    ImportFrom {
        source: String,
        level: u32,
        bindings: Vec<(String, String)>,
    },
    Assignment {
        target: Target,
        value: Expression,
    },
    ChainAssignment {
        targets: Vec<Target>,
        value: Expression,
    },
    AugmentedAssignment {
        target: Expression,
        operator: AugmentedOperator,
        value: Expression,
    },
    Scope {
        global: bool,
        names: Vec<String>,
    },
    IndexAssignment {
        target: Expression,
        index: Expression,
        value: Expression,
    },
    AttributeAssignment {
        target: Expression,
        name: String,
        value: Expression,
    },
    AnnotatedAssignment {
        name: String,
        annotation: String,
        value: Expression,
    },
    Schema {
        name: String,
        fields: Vec<SchemaFieldNode>,
    },
    Pass,
    Print(Vec<Argument>),
    Expression(Expression),
    Function {
        name: String,
        parameters: Parameters,
        decorators: Vec<Expression>,
        return_annotation: Option<String>,
        body: Vec<Statement>,
        nodes: usize,
    },
    Return(Option<Expression>),
    If {
        branches: Vec<(Expression, Vec<Statement>)>,
        else_body: Vec<Statement>,
    },
    While {
        test: Expression,
        body: Vec<Statement>,
        else_body: Vec<Statement>,
    },
    For {
        target: Target,
        iterable: Expression,
        body: Vec<Statement>,
        else_body: Vec<Statement>,
    },
    Try {
        body: Vec<Statement>,
        handlers: Vec<ExceptClause>,
        else_body: Vec<Statement>,
        finally_body: Vec<Statement>,
    },
    Raise(Option<Expression>),
    Break,
    Continue,
}

pub(crate) struct Parser<'source, 'tokens, 'session, 'meter> {
    pub(crate) source: &'source str,
    pub(crate) tokens: &'tokens [Token],
    pub(crate) position: usize,
    pub(crate) depth: u32,
    pub(crate) loop_depth: u32,
    pub(crate) function_depth: u32,
    pub(crate) nodes: usize,
    pub(crate) session: &'session mut CompileSession<'meter>,
}

impl Parser<'_, '_, '_, '_> {
    pub(crate) fn token(&self) -> Token {
        self.tokens[self.position]
    }

    pub(crate) fn text(&self, token: Token) -> &str {
        &self.source[token.start..token.end]
    }

    pub(crate) fn keyword(&self, keyword: &str) -> bool {
        let token = self.token();
        token.kind == TokenKind::Name && self.text(token) == keyword
    }

    pub(crate) fn advance(&mut self) {
        self.position += 1;
        let token = self.token();
        self.session.note_error_position(token.line, token.start);
    }

    pub(crate) fn allocate_node(&mut self, text_len: usize) -> Result<(), Error> {
        self.session.work(1)?;
        self.session
            .allocate_temporary(AST_NODE_BYTES + text_len as u64)?;
        self.nodes += 1;
        Ok(())
    }

    pub(crate) fn parse_primary(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_atom()?;
        expression = self.parse_postfix(expression)?;
        while matches!(self.token().kind, TokenKind::String | TokenKind::FString) {
            let right = self.parse_atom()?;
            let right = self.parse_postfix(right)?;
            self.allocate_node(0)?;
            expression = Expression::Add(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    pub(crate) fn parse_call_arguments(&mut self) -> Result<Vec<Argument>, Error> {
        if self.token().kind != TokenKind::LeftParen {
            return Err(Error::syntax("expected '(' after a callable expression"));
        }
        self.advance();
        self.depth += 1;
        if self.depth > self.session.limits.max_syntax_nesting {
            return Err(Error::compile_resource(
                ResourceKind::SyntaxNesting,
                "syntax nesting limit exceeded",
            ));
        }
        let mut arguments: Vec<Argument> = Vec::new();
        let mut saw_keyword = false;
        if self.token().kind != TokenKind::RightParen {
            loop {
                let kind = if self.token().kind == TokenKind::Star {
                    self.advance();
                    self.allocate_node(0)?;
                    ArgumentKind::ExpandSequence
                } else if self.token().kind == TokenKind::DoubleStar {
                    self.advance();
                    self.allocate_node(0)?;
                    ArgumentKind::ExpandMapping
                } else if self.token().kind == TokenKind::Name
                    && self.tokens.get(self.position + 1).map(|token| token.kind)
                        == Some(TokenKind::Equal)
                {
                    let token = self.token();
                    let name = self.text(token).to_owned();
                    for argument in &arguments {
                        self.session.work(1)?;
                        if matches!(&argument.kind, ArgumentKind::Keyword(existing) if existing == &name)
                        {
                            return Err(Error::syntax("duplicate keyword argument"));
                        }
                    }
                    self.advance();
                    self.advance();
                    self.allocate_node(token.end - token.start)?;
                    saw_keyword = true;
                    ArgumentKind::Keyword(name)
                } else {
                    if saw_keyword {
                        return Err(Error::syntax("positional argument follows a keyword"));
                    }
                    ArgumentKind::Positional
                };
                let value = self.parse_expression()?;
                arguments
                    .try_reserve(1)
                    .map_err(|_| Error::internal("call argument allocation failed"))?;
                arguments.push(Argument { value, kind });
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
            return Err(Error::syntax("expected ')' after call arguments"));
        }
        self.advance();
        self.depth -= 1;
        Ok(arguments)
    }

    pub(crate) fn parse_postfix(
        &mut self,
        mut expression: Expression,
    ) -> Result<Expression, Error> {
        loop {
            if self.token().kind == TokenKind::LeftParen {
                let arguments = self.parse_call_arguments()?;
                self.allocate_node(0)?;
                expression = Expression::Call {
                    target: Box::new(expression),
                    arguments,
                };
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
                self.advance();
                self.allocate_node(method.end - method.start)?;
                expression = Expression::GetAttribute {
                    target: Box::new(expression),
                    name: self.text(method).to_owned(),
                };
                continue;
            }
            if self.token().kind != TokenKind::LeftBracket {
                return Ok(expression);
            }
            self.advance();
            self.depth += 1;
            if self.depth > self.session.limits.max_syntax_nesting {
                return Err(Error::compile_resource(
                    ResourceKind::SyntaxNesting,
                    "syntax nesting limit exceeded",
                ));
            }
            let first = if self.token().kind == TokenKind::Colon {
                None
            } else {
                Some(self.parse_expression()?)
            };
            if self.token().kind != TokenKind::Colon {
                if self.token().kind != TokenKind::RightBracket {
                    return Err(Error::syntax("expected ']' after an index"));
                }
                self.advance();
                self.depth -= 1;
                self.allocate_node(0)?;
                expression = Expression::Index {
                    target: Box::new(expression),
                    index: Box::new(first.ok_or_else(|| Error::syntax("empty index"))?),
                };
                continue;
            }
            self.advance();
            let stop = if matches!(
                self.token().kind,
                TokenKind::RightBracket | TokenKind::Colon
            ) {
                None
            } else {
                Some(self.parse_expression()?)
            };
            let step = if self.token().kind == TokenKind::Colon {
                self.advance();
                if self.token().kind == TokenKind::RightBracket {
                    None
                } else {
                    Some(self.parse_expression()?)
                }
            } else {
                None
            };
            if self.token().kind != TokenKind::RightBracket {
                return Err(Error::syntax("expected ']' after a slice"));
            }
            self.advance();
            self.depth -= 1;
            self.allocate_node(0)?;
            expression = Expression::Slice {
                target: Box::new(expression),
                start: first.map(Box::new),
                stop: stop.map(Box::new),
                step: step.map(Box::new),
            };
        }
    }

    pub(crate) fn parse_comprehension_clauses(
        &mut self,
    ) -> Result<Vec<ComprehensionClause>, Error> {
        let mut clauses = Vec::new();
        while self.keyword("for") {
            self.advance();
            self.allocate_node(0)?;
            let target = self.parse_target_list()?;
            if !self.keyword("in") {
                return Err(Error::syntax("expected 'in' after a comprehension target"));
            }
            self.advance();
            let iterable = self.parse_or()?;
            let mut conditions = Vec::new();
            while self.keyword("if") {
                self.advance();
                self.allocate_node(0)?;
                conditions
                    .try_reserve(1)
                    .map_err(|_| Error::internal("comprehension condition allocation failed"))?;
                conditions.push(self.parse_or()?);
            }
            clauses
                .try_reserve(1)
                .map_err(|_| Error::internal("comprehension clause allocation failed"))?;
            clauses.push(ComprehensionClause {
                target,
                iterable,
                conditions,
            });
        }
        Ok(clauses)
    }

    pub(crate) fn embedded_expression(&mut self, raw: RawExpression) -> Result<Expression, Error> {
        let tokens = lex_region(&raw.source, self.session, raw.line, false)?;
        let mut parser = Parser {
            source: &raw.source,
            tokens: &tokens,
            position: 0,
            depth: 0,
            loop_depth: self.loop_depth,
            function_depth: self.function_depth,
            nodes: 0,
            session: self.session,
        };
        let expression = parser.parse_expression()?;
        while parser.token().kind == TokenKind::Newline {
            parser.advance();
        }
        if parser.token().kind != TokenKind::End {
            return Err(Error::syntax("invalid expression inside f-string"));
        }
        self.nodes = self
            .nodes
            .checked_add(parser.nodes)
            .ok_or_else(|| Error::internal("f-string node count overflow"))?;
        Ok(expression)
    }

    pub(crate) fn parse_fstring_parts(
        &mut self,
        raw_parts: Vec<RawPart>,
    ) -> Result<Vec<FStringPart>, Error> {
        let mut parts = Vec::new();
        for raw in raw_parts {
            match raw {
                RawPart::Text(text) => {
                    self.allocate_node(text.len())?;
                    parts.push(FStringPart::Text(text));
                }
                RawPart::Expression(raw) => {
                    self.allocate_node(raw.source.len())?;
                    let fstring::Metadata {
                        source,
                        conversion,
                        debug,
                        spec,
                    } = fstring::parse_metadata(&raw.source)?;
                    let expression = self.embedded_expression(RawExpression {
                        source,
                        line: raw.line,
                    })?;
                    let spec = spec
                        .map(|parts| self.parse_fstring_parts(parts))
                        .transpose()?;
                    parts.push(FStringPart::Expression(fstring::ExpressionPart {
                        value: expression,
                        conversion,
                        debug,
                        spec,
                    }));
                }
            }
        }
        Ok(parts)
    }

    pub(crate) fn parse_fstring(&mut self, source: &str) -> Result<Expression, Error> {
        self.depth += 1;
        if self.depth > self.session.limits.max_syntax_nesting {
            return Err(Error::compile_resource(
                ResourceKind::SyntaxNesting,
                "f-string nesting limit exceeded",
            ));
        }
        let parts = self.parse_fstring_parts(fstring::parse_parts(source)?)?;
        self.depth -= 1;
        Ok(Expression::FString(parts))
    }

    pub(crate) fn parse_atom(&mut self) -> Result<Expression, Error> {
        let token = self.token();
        match token.kind {
            TokenKind::Integer => {
                self.advance();
                self.allocate_node(token.end - token.start)?;
                Ok(Expression::Integer(self.text(token).to_owned()))
            }
            TokenKind::Float => {
                self.advance();
                self.allocate_node(token.end - token.start)?;
                Ok(Expression::Float(self.text(token).to_owned()))
            }
            TokenKind::String => {
                self.advance();
                self.allocate_node(token.end - token.start)?;
                Ok(Expression::String(self.text(token).to_owned()))
            }
            TokenKind::FString => {
                let source = self.text(token).to_owned();
                self.advance();
                self.allocate_node(token.end - token.start)?;
                self.parse_fstring(&source)
            }
            TokenKind::Name
                if self.text(token) == "len"
                    && self.tokens.get(self.position + 1).map(|token| token.kind)
                        == Some(TokenKind::LeftParen) =>
            {
                self.advance();
                self.advance();
                self.depth += 1;
                if self.depth > self.session.limits.max_syntax_nesting {
                    return Err(Error::compile_resource(
                        ResourceKind::SyntaxNesting,
                        "syntax nesting limit exceeded",
                    ));
                }
                let value = self.parse_expression()?;
                if self.token().kind != TokenKind::RightParen {
                    return Err(Error::syntax("expected ')' after len argument"));
                }
                self.advance();
                self.depth -= 1;
                self.allocate_node(0)?;
                Ok(Expression::Len(Box::new(value)))
            }
            TokenKind::Name
                if self.text(token) == "print"
                    && self.tokens.get(self.position + 1).map(|token| token.kind)
                        == Some(TokenKind::LeftParen) =>
            {
                self.advance();
                let arguments = self.parse_call_arguments()?;
                self.allocate_node(0)?;
                Ok(Expression::Print { arguments })
            }
            TokenKind::Name
                if matches!(
                    self.text(token),
                    "input"
                        | "VFS"
                        | "read_file"
                        | "path_exists"
                        | "write_file"
                        | "delete_file"
                        | "make_dir"
                        | "list_dir"
                        | "rename_file"
                        | "copy_file"
                        | "delete_dir"
                        | "rename_dir"
                        | "copy_dir"
                        | "int"
                        | "float"
                        | "bool"
                        | "str"
                        | "repr"
                        | "range"
                        | "list"
                        | "tuple"
                        | "dict"
                        | "wrap"
                        | "unwrap"
                ) && self.tokens.get(self.position + 1).map(|token| token.kind)
                    == Some(TokenKind::LeftParen) =>
            {
                self.advance();
                let arguments = self.parse_call_arguments()?;
                self.allocate_node(0)?;
                Ok(Expression::NativeCall {
                    name: self.text(token).to_owned(),
                    arguments,
                })
            }
            TokenKind::Name
                if self.text(token) == "VM"
                    && self.tokens.get(self.position + 1).map(|token| token.kind)
                        == Some(TokenKind::LeftParen) =>
            {
                self.advance();
                let arguments = self.parse_call_arguments()?;
                self.allocate_node(0)?;
                Ok(Expression::NativeCall {
                    name: "VM".to_owned(),
                    arguments,
                })
            }
            TokenKind::Name => {
                self.advance();
                self.allocate_node(token.end - token.start)?;
                match self.text(token) {
                    "None" => Ok(Expression::None),
                    "True" => Ok(Expression::Bool(true)),
                    "False" => Ok(Expression::Bool(false)),
                    "not" | "and" | "or" | "in" | "def" | "return" | "try" | "except"
                    | "finally" | "raise" | "as" | "any" => {
                        Err(Error::syntax("expected an expression"))
                    }
                    _ => Ok(Expression::Name(self.text(token).to_owned())),
                }
            }
            TokenKind::LeftBracket => {
                self.advance();
                self.depth += 1;
                if self.depth > self.session.limits.max_syntax_nesting {
                    return Err(Error::compile_resource(
                        ResourceKind::SyntaxNesting,
                        "syntax nesting limit exceeded",
                    ));
                }
                let mut elements = Vec::new();
                if self.token().kind != TokenKind::RightBracket {
                    let first = self.parse_expression()?;
                    if self.keyword("for") {
                        let clauses = self.parse_comprehension_clauses()?;
                        if self.token().kind != TokenKind::RightBracket {
                            return Err(Error::syntax("expected ']' after a list comprehension"));
                        }
                        self.advance();
                        self.depth -= 1;
                        self.allocate_node(0)?;
                        return Ok(Expression::ListComprehension {
                            element: Box::new(first),
                            clauses,
                        });
                    }
                    elements.push(first);
                    while self.token().kind == TokenKind::Comma {
                        self.advance();
                        if self.token().kind == TokenKind::RightBracket {
                            break;
                        }
                        elements.push(self.parse_expression()?);
                    }
                }
                if self.token().kind != TokenKind::RightBracket {
                    return Err(Error::syntax("expected ']' after a list"));
                }
                self.advance();
                self.depth -= 1;
                self.allocate_node(0)?;
                Ok(Expression::Sequence {
                    kind: SequenceKind::List,
                    elements,
                })
            }
            TokenKind::LeftBrace => {
                self.advance();
                self.depth += 1;
                if self.depth > self.session.limits.max_syntax_nesting {
                    return Err(Error::compile_resource(
                        ResourceKind::SyntaxNesting,
                        "syntax nesting limit exceeded",
                    ));
                }
                let mut entries = Vec::new();
                if self.token().kind != TokenKind::RightBrace {
                    let key = self.parse_expression()?;
                    if self.token().kind != TokenKind::Colon {
                        return Err(Error::syntax("expected ':' after a dict key"));
                    }
                    self.advance();
                    let value = self.parse_expression()?;
                    if self.keyword("for") {
                        let clauses = self.parse_comprehension_clauses()?;
                        if self.token().kind != TokenKind::RightBrace {
                            return Err(Error::syntax("expected '}' after a dict comprehension"));
                        }
                        self.advance();
                        self.depth -= 1;
                        self.allocate_node(0)?;
                        return Ok(Expression::DictComprehension {
                            key: Box::new(key),
                            value: Box::new(value),
                            clauses,
                        });
                    }
                    entries.push((key, value));
                    while self.token().kind == TokenKind::Comma {
                        self.advance();
                        if self.token().kind == TokenKind::RightBrace {
                            break;
                        }
                        let key = self.parse_expression()?;
                        if self.token().kind != TokenKind::Colon {
                            return Err(Error::syntax("expected ':' after a dict key"));
                        }
                        self.advance();
                        let value = self.parse_expression()?;
                        entries.push((key, value));
                    }
                }
                if self.token().kind != TokenKind::RightBrace {
                    return Err(Error::syntax("expected '}' after a dict"));
                }
                self.advance();
                self.depth -= 1;
                self.allocate_node(0)?;
                Ok(Expression::Dict { entries })
            }
            TokenKind::LeftParen => {
                self.depth += 1;
                if self.depth > self.session.limits.max_syntax_nesting {
                    return Err(Error::compile_resource(
                        ResourceKind::SyntaxNesting,
                        "syntax nesting limit exceeded",
                    ));
                }
                self.advance();
                if self.token().kind == TokenKind::RightParen {
                    self.advance();
                    self.depth -= 1;
                    self.allocate_node(0)?;
                    return Ok(Expression::Sequence {
                        kind: SequenceKind::Tuple,
                        elements: Vec::new(),
                    });
                }
                let first = self.parse_expression()?;
                if self.token().kind == TokenKind::Comma {
                    let mut elements = vec![first];
                    while self.token().kind == TokenKind::Comma {
                        self.advance();
                        if self.token().kind == TokenKind::RightParen {
                            break;
                        }
                        elements.push(self.parse_expression()?);
                    }
                    if self.token().kind != TokenKind::RightParen {
                        return Err(Error::syntax("expected ')' after a tuple"));
                    }
                    self.advance();
                    self.depth -= 1;
                    self.allocate_node(0)?;
                    Ok(Expression::Sequence {
                        kind: SequenceKind::Tuple,
                        elements,
                    })
                } else {
                    if self.token().kind != TokenKind::RightParen {
                        return Err(Error::syntax("expected closing parenthesis"));
                    }
                    self.advance();
                    self.depth -= 1;
                    Ok(first)
                }
            }
            _ => Err(Error::syntax("expected an expression")),
        }
    }

    pub(crate) fn parse_expression(&mut self) -> Result<Expression, Error> {
        let value = self.parse_or()?;
        if !self.keyword("if") {
            return Ok(value);
        }
        self.advance();
        self.allocate_node(0)?;
        let condition = self.parse_or()?;
        if !self.keyword("else") {
            return Err(Error::syntax(
                "expected 'else' after a conditional expression",
            ));
        }
        self.advance();
        self.depth += 1;
        if self.depth > self.session.limits.max_syntax_nesting {
            return Err(Error::compile_resource(
                ResourceKind::SyntaxNesting,
                "syntax nesting limit exceeded",
            ));
        }
        let fallback = self.parse_expression();
        self.depth -= 1;
        Ok(Expression::Conditional {
            value: Box::new(value),
            condition: Box::new(condition),
            fallback: Box::new(fallback?),
        })
    }

    pub(crate) fn parse_or(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_and()?;
        while self.keyword("or") {
            self.advance();
            let right = self.parse_and()?;
            self.allocate_node(0)?;
            expression = Expression::Or(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    pub(crate) fn parse_and(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_not()?;
        while self.keyword("and") {
            self.advance();
            let right = self.parse_not()?;
            self.allocate_node(0)?;
            expression = Expression::And(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    pub(crate) fn parse_not(&mut self) -> Result<Expression, Error> {
        if self.keyword("not") {
            self.advance();
            self.allocate_node(0)?;
            return Ok(Expression::Not(Box::new(self.parse_not()?)));
        }
        self.parse_comparison()
    }

    pub(crate) fn parse_comparison(&mut self) -> Result<Expression, Error> {
        let left = self.parse_addition()?;
        let membership = if self.keyword("in") {
            Some(false)
        } else if self.keyword("not")
            && self
                .tokens
                .get(self.position + 1)
                .is_some_and(|token| token.kind == TokenKind::Name && self.text(*token) == "in")
        {
            Some(true)
        } else {
            None
        };
        if let Some(negated) = membership {
            self.advance();
            if negated {
                self.advance();
            }
            let container = self.parse_addition()?;
            self.allocate_node(0)?;
            return Ok(Expression::Contains {
                item: Box::new(left),
                container: Box::new(container),
                negated,
            });
        }
        let op = match self.token().kind {
            TokenKind::EqualEqual => CompareOp::Equal,
            TokenKind::NotEqual => CompareOp::NotEqual,
            TokenKind::Less => CompareOp::Less,
            TokenKind::LessEqual => CompareOp::LessEqual,
            TokenKind::Greater => CompareOp::Greater,
            TokenKind::GreaterEqual => CompareOp::GreaterEqual,
            _ => return Ok(left),
        };
        self.advance();
        let right = self.parse_addition()?;
        self.allocate_node(0)?;
        Ok(Expression::Compare(Box::new(left), Box::new(right), op))
    }

    pub(crate) fn parse_addition(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_multiplication()?;
        while matches!(self.token().kind, TokenKind::Plus | TokenKind::Minus) {
            let subtract = self.token().kind == TokenKind::Minus;
            self.advance();
            let right = self.parse_multiplication()?;
            self.allocate_node(0)?;
            expression = if subtract {
                Expression::Subtract(Box::new(expression), Box::new(right))
            } else {
                Expression::Add(Box::new(expression), Box::new(right))
            };
        }
        Ok(expression)
    }

    pub(crate) fn parse_multiplication(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_unary()?;
        loop {
            let op = self.token().kind;
            if !matches!(
                op,
                TokenKind::Star | TokenKind::DoubleSlash | TokenKind::Slash | TokenKind::Percent
            ) {
                return Ok(expression);
            }
            self.advance();
            let right = self.parse_unary()?;
            self.allocate_node(0)?;
            expression = match op {
                TokenKind::Star => Expression::Multiply(Box::new(expression), Box::new(right)),
                TokenKind::DoubleSlash => {
                    Expression::FloorDivide(Box::new(expression), Box::new(right))
                }
                TokenKind::Slash => Expression::Divide(Box::new(expression), Box::new(right)),
                TokenKind::Percent => Expression::Modulo(Box::new(expression), Box::new(right)),
                _ => return Err(Error::internal("binary operator parser state is invalid")),
            };
        }
    }

    pub(crate) fn parse_unary(&mut self) -> Result<Expression, Error> {
        if self.token().kind == TokenKind::Minus {
            self.advance();
            self.allocate_node(0)?;
            self.depth += 1;
            if self.depth > self.session.limits.max_syntax_nesting {
                return Err(Error::compile_resource(
                    ResourceKind::SyntaxNesting,
                    "syntax nesting limit exceeded",
                ));
            }
            let value = self.parse_unary();
            self.depth -= 1;
            return Ok(Expression::Negate(Box::new(value?)));
        }
        self.parse_power()
    }

    pub(crate) fn parse_power(&mut self) -> Result<Expression, Error> {
        let left = self.parse_primary()?;
        if self.token().kind != TokenKind::DoubleStar {
            return Ok(left);
        }
        self.advance();
        self.allocate_node(0)?;
        self.depth += 1;
        if self.depth > self.session.limits.max_syntax_nesting {
            return Err(Error::compile_resource(
                ResourceKind::SyntaxNesting,
                "syntax nesting limit exceeded",
            ));
        }
        let right = self.parse_unary();
        self.depth -= 1;
        Ok(Expression::Power(Box::new(left), Box::new(right?)))
    }

    pub(crate) fn finish_statement(&self) -> Result<(), Error> {
        if matches!(
            self.token().kind,
            TokenKind::Semicolon | TokenKind::Newline | TokenKind::Dedent | TokenKind::End
        ) {
            Ok(())
        } else {
            Err(Error::syntax("expected the end of a statement"))
        }
    }

    pub(crate) fn parse_block(&mut self) -> Result<Vec<Statement>, Error> {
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
        self.depth += 1;
        if self.depth > self.session.limits.max_syntax_nesting {
            return Err(Error::compile_resource(
                ResourceKind::SyntaxNesting,
                "syntax nesting limit exceeded",
            ));
        }
        let statements = self.parse_statements(TokenKind::Dedent)?;
        self.depth -= 1;
        if statements.is_empty() {
            return Err(Error::syntax("a block cannot be empty"));
        }
        self.advance();
        Ok(statements)
    }

    pub(crate) fn parse_if(&mut self) -> Result<StatementKind, Error> {
        self.advance();
        self.allocate_node(0)?;
        let mut branches = Vec::new();
        let test = self.parse_expression()?;
        let body = self.parse_block()?;
        branches.push((test, body));
        while self.keyword("elif") {
            self.advance();
            let test = self.parse_expression()?;
            let body = self.parse_block()?;
            branches.push((test, body));
        }
        let else_body = if self.keyword("else") {
            self.advance();
            self.parse_block()?
        } else {
            Vec::new()
        };
        Ok(StatementKind::If {
            branches,
            else_body,
        })
    }

    pub(crate) fn parse_while(&mut self) -> Result<StatementKind, Error> {
        self.advance();
        self.allocate_node(0)?;
        let test = self.parse_expression()?;
        self.loop_depth += 1;
        let body = self.parse_block();
        self.loop_depth -= 1;
        let body = body?;
        let else_body = if self.keyword("else") {
            self.advance();
            self.parse_block()?
        } else {
            Vec::new()
        };
        Ok(StatementKind::While {
            test,
            body,
            else_body,
        })
    }

    pub(crate) fn target_name_allowed(name: &str) -> bool {
        !name.starts_with("__")
            && !matches!(
                name,
                "None"
                    | "True"
                    | "False"
                    | "not"
                    | "and"
                    | "or"
                    | "in"
                    | "if"
                    | "elif"
                    | "else"
                    | "while"
                    | "for"
                    | "break"
                    | "continue"
                    | "def"
                    | "return"
                    | "global"
                    | "nonlocal"
                    | "class"
                    | "pass"
                    | "try"
                    | "except"
                    | "finally"
                    | "raise"
                    | "as"
                    | "any"
                    | "wrap"
                    | "unwrap"
                    | "input"
                    | "read_file"
                    | "path_exists"
                    | "write_file"
                    | "delete_file"
                    | "make_dir"
                    | "list_dir"
                    | "rename_file"
                    | "copy_file"
                    | "delete_dir"
                    | "rename_dir"
                    | "copy_dir"
                    | "int"
                    | "float"
                    | "bool"
                    | "str"
                    | "repr"
                    | "range"
                    | "list"
                    | "tuple"
                    | "dict"
                    | "len"
                    | "print"
                    | "VM"
                    | "VFS"
            )
    }

    pub(crate) fn parse_target_primary(&mut self) -> Result<Target, Error> {
        let token = self.token();
        match token.kind {
            TokenKind::Name => {
                let name = self.text(token).to_owned();
                if !Self::target_name_allowed(&name) {
                    return Err(Error::syntax("cannot assign to a keyword"));
                }
                self.advance();
                self.allocate_node(token.end - token.start)?;
                Ok(Target::Name(name))
            }
            TokenKind::LeftParen => {
                self.advance();
                self.depth += 1;
                if self.depth > self.session.limits.max_syntax_nesting {
                    return Err(Error::compile_resource(
                        ResourceKind::SyntaxNesting,
                        "syntax nesting limit exceeded",
                    ));
                }
                let target = self.parse_target_list()?;
                if self.token().kind != TokenKind::RightParen {
                    return Err(Error::syntax("expected ')' after an unpack target"));
                }
                self.advance();
                self.depth -= 1;
                Ok(target)
            }
            _ => Err(Error::syntax("expected an unpack target")),
        }
    }

    pub(crate) fn parse_target_list(&mut self) -> Result<Target, Error> {
        let first = self.parse_target_primary()?;
        if self.token().kind != TokenKind::Comma {
            return Ok(first);
        }
        let mut targets = vec![first];
        while self.token().kind == TokenKind::Comma {
            self.advance();
            if self.token().kind == TokenKind::RightParen
                || self.token().kind == TokenKind::Equal
                || self.keyword("in")
            {
                break;
            }
            targets.push(self.parse_target_primary()?);
        }
        self.allocate_node(0)?;
        Ok(Target::Tuple(targets))
    }

    pub(crate) fn chain_target(expression: Expression) -> Result<Target, Error> {
        match expression {
            Expression::Name(name) => Ok(Target::Name(name)),
            Expression::Sequence {
                kind: SequenceKind::Tuple,
                elements,
            } => elements
                .into_iter()
                .map(Self::chain_target)
                .collect::<Result<Vec<_>, _>>()
                .map(Target::Tuple),
            _ => Err(Error::syntax("chain assignment targets must be names")),
        }
    }

    pub(crate) fn parse_assignment_with_target(
        &mut self,
        target: Target,
    ) -> Result<StatementKind, Error> {
        if self.token().kind != TokenKind::Equal {
            return Err(Error::syntax("expected '=' after an unpack target"));
        }
        self.advance();
        let mut targets = vec![target];
        let mut value = self.parse_expression()?;
        while self.token().kind == TokenKind::Equal {
            targets.push(Self::chain_target(value)?);
            self.advance();
            value = self.parse_expression()?;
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

    pub(crate) fn parenthesized_assignment(&mut self) -> Result<bool, Error> {
        let mut depth = 0_usize;
        for (offset, token) in self.tokens[self.position..].iter().enumerate() {
            self.session.work(1)?;
            match token.kind {
                TokenKind::LeftParen => depth += 1,
                TokenKind::RightParen => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(self
                            .tokens
                            .get(self.position + offset + 1)
                            .is_some_and(|token| token.kind == TokenKind::Equal));
                    }
                }
                TokenKind::Newline | TokenKind::End => return Ok(false),
                _ => {}
            }
        }
        Ok(false)
    }

    pub(crate) fn parse_annotation(&mut self) -> Result<String, Error> {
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

    pub(crate) fn parse_def(
        &mut self,
        decorators: Vec<Expression>,
    ) -> Result<StatementKind, Error> {
        let nodes = self.nodes;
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
        self.depth += 1;
        if self.depth > self.session.limits.max_syntax_nesting {
            return Err(Error::compile_resource(
                ResourceKind::SyntaxNesting,
                "syntax nesting limit exceeded",
            ));
        }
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
                if self.token().kind == TokenKind::Star
                    || self.token().kind == TokenKind::DoubleStar
                {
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
                    parameters
                        .ordinary
                        .try_reserve(1)
                        .map_err(|_| Error::internal("parameter allocation failed"))?;
                    parameters.ordinary.push(Parameter {
                        name: parameter_name,
                        annotation,
                        default,
                    });
                } else {
                    if saw_default {
                        return Err(Error::syntax("required parameter follows a default"));
                    }
                    parameters
                        .ordinary
                        .try_reserve(1)
                        .map_err(|_| Error::internal("parameter allocation failed"))?;
                    parameters.ordinary.push(Parameter {
                        name: parameter_name,
                        annotation,
                        default: None,
                    });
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
        self.depth -= 1;
        let return_annotation = if self.token().kind == TokenKind::Arrow {
            self.advance();
            Some(self.parse_annotation()?)
        } else {
            None
        };
        let loop_depth = self.loop_depth;
        self.loop_depth = 0;
        self.function_depth += 1;
        let body = self.parse_block();
        self.function_depth -= 1;
        self.loop_depth = loop_depth;
        let body = body?;
        let nodes = self.nodes - nodes;
        Ok(StatementKind::Function {
            name,
            parameters,
            decorators,
            return_annotation,
            body,
            nodes,
        })
    }

    pub(crate) fn parse_decorated(&mut self) -> Result<StatementKind, Error> {
        let mut decorators = Vec::new();
        while self.token().kind == TokenKind::At {
            self.advance();
            decorators.push(self.parse_expression()?);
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

    pub(crate) fn parse_class(&mut self) -> Result<StatementKind, Error> {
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
            fields.push(SchemaFieldNode {
                name: field_name,
                annotation,
            });
        }
        self.advance();
        Ok(StatementKind::Schema { name, fields })
    }

    pub(crate) fn append_filter(filters: &mut Vec<ErrorKind>, name: &str) -> Result<(), Error> {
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

    pub(crate) fn parse_except(&mut self) -> Result<ExceptClause, Error> {
        self.advance();
        self.allocate_node(0)?;
        let mut filters = Some(Vec::new());
        if self.token().kind == TokenKind::Colon {
            filters = None;
        } else if self.token().kind == TokenKind::Dot
            && self.tokens.get(self.position + 1).map(|token| token.kind) == Some(TokenKind::Dot)
            && self.tokens.get(self.position + 2).map(|token| token.kind) == Some(TokenKind::Dot)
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
            if filters.is_none() && self.tokens[self.position - 1].kind == TokenKind::Colon {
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
        let body = self.parse_block()?;
        Ok(ExceptClause {
            filters,
            binding,
            body,
        })
    }

    pub(crate) fn parse_try(&mut self) -> Result<StatementKind, Error> {
        self.advance();
        self.allocate_node(0)?;
        let body = self.parse_block()?;
        let mut handlers = Vec::new();
        while self.keyword("except") {
            handlers.push(self.parse_except()?);
        }
        let else_body = if self.keyword("else") {
            if handlers.is_empty() {
                return Err(Error::syntax("try else requires an except clause"));
            }
            self.advance();
            self.parse_block()?
        } else {
            Vec::new()
        };
        let finally_body = if self.keyword("finally") {
            self.advance();
            self.parse_block()?
        } else {
            Vec::new()
        };
        if handlers.is_empty() && finally_body.is_empty() {
            return Err(Error::syntax("try requires except or finally"));
        }
        Ok(StatementKind::Try {
            body,
            handlers,
            else_body,
            finally_body,
        })
    }

    pub(crate) fn parse_for(&mut self) -> Result<StatementKind, Error> {
        self.advance();
        self.allocate_node(0)?;
        let target = self.parse_target_list()?;
        if !self.keyword("in") {
            return Err(Error::syntax("expected 'in' after a for target"));
        }
        self.advance();
        let iterable = self.parse_expression()?;
        self.loop_depth += 1;
        let body = self.parse_block();
        self.loop_depth -= 1;
        let body = body?;
        let else_body = if self.keyword("else") {
            self.advance();
            self.parse_block()?
        } else {
            Vec::new()
        };
        Ok(StatementKind::For {
            target,
            iterable,
            body,
            else_body,
        })
    }

    pub(crate) fn augmented_operator(kind: TokenKind) -> Option<AugmentedOperator> {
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

    pub(crate) fn parse_augmented(
        &mut self,
        target: Expression,
        operator: AugmentedOperator,
    ) -> Result<StatementKind, Error> {
        self.advance();
        let value = self.parse_expression()?;
        self.finish_statement()?;
        self.allocate_node(0)?;
        Ok(StatementKind::AugmentedAssignment {
            target,
            operator,
            value,
        })
    }

    pub(crate) fn parse_scope(&mut self, global: bool) -> Result<StatementKind, Error> {
        self.advance();
        let mut names = Vec::new();
        loop {
            let name = self.token();
            if name.kind != TokenKind::Name || !Self::target_name_allowed(self.text(name)) {
                return Err(Error::syntax("expected a name after a scope declaration"));
            }
            names.push(self.text(name).to_owned());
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

    pub(crate) fn parse_statement(&mut self, simple_only: bool) -> Result<Statement, Error> {
        if simple_only
            && (self.token().kind == TokenKind::At
                || self.keyword("def")
                || self.keyword("class")
                || self.keyword("if")
                || self.keyword("while")
                || self.keyword("for")
                || self.keyword("try"))
        {
            return Err(Error::syntax("expected a simple statement after ';'"));
        }
        let line = self.token().line;
        let kind = self.parse_statement_kind()?;
        Ok(Statement { kind, line })
    }

    pub(crate) fn parse_module_path(&mut self) -> Result<String, Error> {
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

    pub(crate) fn parse_absolute_import(&mut self) -> Result<StatementKind, Error> {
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

    pub(crate) fn parse_from_import(&mut self) -> Result<StatementKind, Error> {
        if self
            .tokens
            .get(self.position + 1)
            .is_some_and(|token| token.kind == TokenKind::Name && self.text(*token) == "__addon__")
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
            let mut local = exported.clone();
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
            bindings.push((exported, local));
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

    pub(crate) fn parse_addon_import(&mut self) -> Result<StatementKind, Error> {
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
            let mut local = exported.clone();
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
            bindings.push((exported, local));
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

    pub(crate) fn parse_expression_statement(
        &mut self,
        target: Expression,
    ) -> Result<StatementKind, Error> {
        if let Some(operator) = Self::augmented_operator(self.token().kind) {
            if !matches!(
                target,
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
            let value = self.parse_expression()?;
            self.finish_statement()?;
            self.allocate_node(0)?;
            match target {
                Expression::Index { target, index } => {
                    return Ok(StatementKind::IndexAssignment {
                        target: *target,
                        index: *index,
                        value,
                    });
                }
                Expression::GetAttribute { target, name } => {
                    return Ok(StatementKind::AttributeAssignment {
                        target: *target,
                        name,
                        value,
                    });
                }
                _ => {
                    return Err(Error::syntax(
                        "assignment target must be a name, index or field",
                    ));
                }
            }
        }
        self.finish_statement()?;
        self.allocate_node(0)?;
        Ok(StatementKind::Expression(target))
    }

    pub(crate) fn parse_statement_kind(&mut self) -> Result<StatementKind, Error> {
        let name = self.token();
        if name.kind == TokenKind::At {
            return self.parse_decorated();
        }
        if name.kind == TokenKind::LeftParen && self.parenthesized_assignment()? {
            let target = self.parse_target_primary()?;
            return self.parse_assignment_with_target(target);
        }
        if name.kind != TokenKind::Name {
            let expression = self.parse_expression()?;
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
        if self.keyword("class") {
            return self.parse_class();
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
                Some(self.parse_expression()?)
            };
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(StatementKind::Return(value));
        }
        if self.keyword("try") {
            return self.parse_try();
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
            return self.parse_if();
        }
        if self.keyword("while") {
            return self.parse_while();
        }
        if self.keyword("for") {
            return self.parse_for();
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
            .tokens
            .get(self.position + 1)
            .is_some_and(|token| token.kind == TokenKind::Comma)
        {
            let target = self.parse_target_list()?;
            return self.parse_assignment_with_target(target);
        }
        if self.text(name) == "print"
            && self.tokens.get(self.position + 1).map(|token| token.kind)
                == Some(TokenKind::LeftParen)
        {
            self.advance();
            let arguments = self.parse_call_arguments()?;
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(StatementKind::Print(arguments));
        }
        if self.tokens.get(self.position + 1).map(|token| token.kind) == Some(TokenKind::Colon) {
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
            let value = self.parse_expression()?;
            self.finish_statement()?;
            self.allocate_node(0)?;
            return Ok(StatementKind::AnnotatedAssignment {
                name,
                annotation,
                value,
            });
        }
        if let Some(operator) = Self::augmented_operator(
            self.tokens
                .get(self.position + 1)
                .map(|token| token.kind)
                .unwrap_or(TokenKind::End),
        ) {
            let target = Expression::Name(self.text(name).to_owned());
            self.advance();
            return self.parse_augmented(target, operator);
        }
        if self.tokens.get(self.position + 1).map(|token| token.kind) != Some(TokenKind::Equal) {
            let target = self.parse_expression()?;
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
        let mut targets = vec![Target::Name(self.text(name).to_owned())];
        let mut value = self.parse_expression()?;
        while self.token().kind == TokenKind::Equal {
            targets.push(Self::chain_target(value)?);
            self.advance();
            value = self.parse_expression()?;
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

    pub(crate) fn parse_statements(&mut self, stop: TokenKind) -> Result<Vec<Statement>, Error> {
        let mut statements = Vec::new();
        let mut simple_only = false;
        while self.token().kind != stop {
            if self.token().kind == TokenKind::Newline {
                self.advance();
                simple_only = false;
                continue;
            }
            if self.token().kind == TokenKind::End {
                return Err(Error::syntax("unterminated indented block"));
            }
            statements
                .try_reserve(1)
                .map_err(|_| Error::internal("statement buffer allocation failed"))?;
            statements.push(self.parse_statement(simple_only)?);
            simple_only = self.token().kind == TokenKind::Semicolon;
            if simple_only {
                self.advance();
            }
        }
        Ok(statements)
    }

    pub(crate) fn parse(&mut self) -> Result<(Vec<Statement>, usize), Error> {
        let statements = self.parse_statements(TokenKind::End)?;
        Ok((statements, self.nodes))
    }
}
