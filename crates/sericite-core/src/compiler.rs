use crate::Kernel;
use crate::accounting::{AccountId, AccountRoute, AllocationReceipt, Meter, PrimitiveContext};
use crate::decimal::DecimalParseJob;
use crate::error::{Error, ErrorKind, ResourceKind};
use crate::heap::{BigInt, Handle};
use crate::isa::{
    CODE_OVERHEAD_BYTES, CONSTANT_SLOT_BYTES, CodeUnit, CompareOp, INSTRUCTION_BYTES, Instruction,
    VARIABLE_SLOT_BYTES,
};
use crate::job::Progress;
use crate::value::Value;

const TOKEN_BYTES: u64 = 32;
const AST_NODE_BYTES: u64 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompileLimits {
    pub max_compile_work: u64,
    pub max_compile_heap_bytes: u64,
    pub max_source_octets: u64,
    pub max_syntax_nesting: u32,
    pub max_emitted_instructions: u64,
}

impl Default for CompileLimits {
    fn default() -> Self {
        Self {
            max_compile_work: 10_000_000,
            max_compile_heap_bytes: 16 * 1024 * 1024,
            max_source_octets: 64 * 1024,
            max_syntax_nesting: 64,
            max_emitted_instructions: 100_000,
        }
    }
}

pub struct CompileSession<'a> {
    meter: Meter<'a>,
    owner: AccountId,
    limits: CompileLimits,
    work_used: u64,
    temporary: Vec<AllocationReceipt>,
}

impl<'a> CompileSession<'a> {
    pub fn new(
        meter: Meter<'a>,
        owner: AccountId,
        limits: CompileLimits,
        source_len: usize,
    ) -> Result<Self, Error> {
        if source_len as u64 > limits.max_source_octets {
            return Err(Error::compile_resource(
                ResourceKind::SourceBytes,
                "source size limit exceeded",
            ));
        }
        Ok(Self {
            meter,
            owner,
            limits,
            work_used: 0,
            temporary: Vec::new(),
        })
    }

    pub fn work_used(&self) -> u64 {
        self.work_used
    }

    fn check_heap(&self) -> Result<(), Error> {
        if self.meter.live_heap_bytes(self.owner)? > self.limits.max_compile_heap_bytes {
            return Err(Error::compile_resource(
                ResourceKind::LiveHeapBytes,
                "compile heap limit exceeded",
            ));
        }
        Ok(())
    }

    fn allocate_temporary(&mut self, bytes: u64) -> Result<(), Error> {
        let receipt = self.meter.allocate_scratch(bytes)?;
        if let Err(error) = self.check_heap() {
            self.meter.release_scratch(receipt);
            return Err(error);
        }
        self.temporary.push(receipt);
        Ok(())
    }

    fn allocate_persistent(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        let receipt = self.meter.allocate_scratch(bytes)?;
        if let Err(error) = self.check_heap() {
            self.meter.release_scratch(receipt);
            return Err(error);
        }
        Ok(receipt)
    }

    fn release_temporary(&mut self) {
        for receipt in self.temporary.drain(..) {
            self.meter.release_scratch(receipt);
        }
    }
}

impl PrimitiveContext for CompileSession<'_> {
    fn work(&mut self, amount: u64) -> Result<(), Error> {
        let work = self.work_used.checked_add(amount).ok_or_else(|| {
            Error::compile_resource(ResourceKind::Work, "compile work accounting overflow")
        })?;
        if work > self.limits.max_compile_work {
            return Err(Error::compile_resource(
                ResourceKind::Work,
                "compile work limit exceeded",
            ));
        }
        self.work_used = work;
        Ok(())
    }

    fn allocate_bigint(&mut self, capacity: usize) -> Result<Handle, Error> {
        let handle = self.meter.allocate_bigint(capacity)?;
        if let Err(error) = self.check_heap() {
            self.meter.release(handle)?;
            return Err(error);
        }
        Ok(handle)
    }

    fn bigint(&self, handle: Handle) -> Result<&BigInt, Error> {
        self.meter.bigint(handle)
    }

    fn bigint_mut(&mut self, handle: Handle) -> Result<&mut BigInt, Error> {
        self.meter.bigint_mut(handle)
    }

    fn check_integer_bits(&self, bits: u32) -> Result<(), Error> {
        self.meter.check_integer_bits(bits)
    }

    fn release(&mut self, handle: Handle) -> Result<(), Error> {
        self.meter.release(handle)
    }

    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        self.allocate_persistent(bytes)
    }

    fn release_scratch(&mut self, receipt: AllocationReceipt) {
        self.meter.release_scratch(receipt);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Name,
    Integer,
    Equal,
    EqualEqual,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Plus,
    LeftParen,
    RightParen,
    Newline,
    End,
}

#[derive(Debug, Clone, Copy)]
struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
}

fn push_token(
    tokens: &mut Vec<Token>,
    token: Token,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    session.work(1)?;
    session.allocate_temporary(TOKEN_BYTES)?;
    tokens
        .try_reserve(1)
        .map_err(|_| Error::internal("token buffer allocation failed"))?;
    tokens.push(token);
    Ok(())
}

fn lex(source: &str, session: &mut CompileSession<'_>) -> Result<Vec<Token>, Error> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        let start = position;
        match bytes[position] {
            b' ' | b'\t' | b'\r' => {
                session.work(1)?;
                position += 1;
            }
            b'#' => {
                while position < bytes.len() && bytes[position] != b'\n' {
                    session.work(1)?;
                    position += 1;
                }
            }
            b'\n' => {
                session.work(1)?;
                position += 1;
                push_token(
                    &mut tokens,
                    Token {
                        kind: TokenKind::Newline,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                position += 1;
                session.work(1)?;
                while position < bytes.len()
                    && matches!(bytes[position], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
                {
                    session.work(1)?;
                    position += 1;
                }
                push_token(
                    &mut tokens,
                    Token {
                        kind: TokenKind::Name,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            b'0'..=b'9' => {
                position += 1;
                session.work(1)?;
                while position < bytes.len() && bytes[position].is_ascii_digit() {
                    session.work(1)?;
                    position += 1;
                }
                push_token(
                    &mut tokens,
                    Token {
                        kind: TokenKind::Integer,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            b'=' | b'!' | b'<' | b'>' | b'+' | b'(' | b')' => {
                session.work(1)?;
                position += 1;
                let kind = match bytes[start] {
                    b'=' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::EqualEqual
                    }
                    b'=' => TokenKind::Equal,
                    b'!' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::NotEqual
                    }
                    b'!' => return Err(Error::syntax("expected '=' after '!'")),
                    b'<' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::LessEqual
                    }
                    b'<' => TokenKind::Less,
                    b'>' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::GreaterEqual
                    }
                    b'>' => TokenKind::Greater,
                    b'+' => TokenKind::Plus,
                    b'(' => TokenKind::LeftParen,
                    _ => TokenKind::RightParen,
                };
                push_token(
                    &mut tokens,
                    Token {
                        kind,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            _ => return Err(Error::syntax("unsupported character in minimal compiler")),
        }
    }
    push_token(
        &mut tokens,
        Token {
            kind: TokenKind::End,
            start: source.len(),
            end: source.len(),
        },
        session,
    )?;
    Ok(tokens)
}

#[derive(Debug)]
enum Expression {
    None,
    Bool(bool),
    Integer(String),
    Name(String),
    Not(Box<Expression>),
    Add(Box<Expression>, Box<Expression>),
    Compare(Box<Expression>, Box<Expression>, CompareOp),
}

#[derive(Debug)]
enum Statement {
    Assignment { name: String, value: Expression },
    Print(Expression),
}

struct Parser<'source, 'tokens, 'session, 'meter> {
    source: &'source str,
    tokens: &'tokens [Token],
    position: usize,
    depth: u32,
    nodes: usize,
    session: &'session mut CompileSession<'meter>,
}

impl Parser<'_, '_, '_, '_> {
    fn token(&self) -> Token {
        self.tokens[self.position]
    }

    fn text(&self, token: Token) -> &str {
        &self.source[token.start..token.end]
    }

    fn advance(&mut self) {
        self.position += 1;
    }

    fn allocate_node(&mut self, text_len: usize) -> Result<(), Error> {
        self.session.work(1)?;
        self.session
            .allocate_temporary(AST_NODE_BYTES + text_len as u64)?;
        self.nodes += 1;
        Ok(())
    }

    fn parse_primary(&mut self) -> Result<Expression, Error> {
        let token = self.token();
        match token.kind {
            TokenKind::Integer => {
                self.advance();
                self.allocate_node(token.end - token.start)?;
                Ok(Expression::Integer(self.text(token).to_owned()))
            }
            TokenKind::Name => {
                self.advance();
                self.allocate_node(token.end - token.start)?;
                match self.text(token) {
                    "None" => Ok(Expression::None),
                    "True" => Ok(Expression::Bool(true)),
                    "False" => Ok(Expression::Bool(false)),
                    "not" => Err(Error::syntax("expected an expression after 'not'")),
                    _ => Ok(Expression::Name(self.text(token).to_owned())),
                }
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
                let expression = self.parse_expression()?;
                if self.token().kind != TokenKind::RightParen {
                    return Err(Error::syntax("expected closing parenthesis"));
                }
                self.advance();
                self.depth -= 1;
                Ok(expression)
            }
            _ => Err(Error::syntax("expected an expression")),
        }
    }

    fn parse_expression(&mut self) -> Result<Expression, Error> {
        self.parse_not()
    }

    fn parse_not(&mut self) -> Result<Expression, Error> {
        let token = self.token();
        if token.kind == TokenKind::Name && self.text(token) == "not" {
            self.advance();
            self.allocate_node(0)?;
            return Ok(Expression::Not(Box::new(self.parse_not()?)));
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<Expression, Error> {
        let left = self.parse_addition()?;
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

    fn parse_addition(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_primary()?;
        while self.token().kind == TokenKind::Plus {
            self.advance();
            let right = self.parse_primary()?;
            self.allocate_node(0)?;
            expression = Expression::Add(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    fn parse_statement(&mut self) -> Result<Statement, Error> {
        let name = self.token();
        if name.kind != TokenKind::Name {
            return Err(Error::syntax("expected an assignment or print statement"));
        }
        if self.text(name) == "print"
            && self.tokens.get(self.position + 1).map(|token| token.kind)
                == Some(TokenKind::LeftParen)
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
                return Err(Error::syntax("expected ')' after print argument"));
            }
            self.advance();
            self.depth -= 1;
            if !matches!(self.token().kind, TokenKind::Newline | TokenKind::End) {
                return Err(Error::syntax("expected the end of a print statement"));
            }
            self.allocate_node(0)?;
            return Ok(Statement::Print(value));
        }
        if matches!(self.text(name), "None" | "True" | "False" | "not") {
            return Err(Error::syntax("cannot assign to a literal or operator"));
        }
        self.advance();
        if self.token().kind != TokenKind::Equal {
            return Err(Error::syntax("expected '=' after a name"));
        }
        self.advance();
        let value = self.parse_expression()?;
        if !matches!(self.token().kind, TokenKind::Newline | TokenKind::End) {
            return Err(Error::syntax("expected the end of an assignment"));
        }
        self.allocate_node(name.end - name.start)?;
        Ok(Statement::Assignment {
            name: self.text(name).to_owned(),
            value,
        })
    }

    fn parse(mut self) -> Result<(Vec<Statement>, usize), Error> {
        let mut statements = Vec::new();
        while self.token().kind != TokenKind::End {
            if self.token().kind == TokenKind::Newline {
                self.advance();
                continue;
            }
            statements
                .try_reserve(1)
                .map_err(|_| Error::internal("statement buffer allocation failed"))?;
            statements.push(self.parse_statement()?);
        }
        Ok((statements, self.nodes))
    }
}

struct CodeGenerator<'a, 'b> {
    session: &'b mut CompileSession<'a>,
    code: CodeUnit,
    receipts: Vec<AllocationReceipt>,
}

impl CodeGenerator<'_, '_> {
    fn emit(&mut self, instruction: Instruction) -> Result<(), Error> {
        if self.code.instructions.len() as u64 >= self.session.limits.max_emitted_instructions {
            return Err(Error::compile_resource(
                ResourceKind::EmittedInstructions,
                "emitted instruction limit exceeded",
            ));
        }
        self.session.work(1)?;
        self.code.instructions.push(instruction);
        Ok(())
    }

    fn temporary(&mut self) -> Result<u32, Error> {
        self.session.work(1)?;
        self.code.register_count = self
            .code
            .register_count
            .checked_add(1)
            .ok_or_else(|| Error::internal("register index overflow"))?;
        Ok(self.code.register_count - 1)
    }

    fn variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        for (index, candidate) in self.code.variables.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return Ok(Some(index as u32));
            }
        }
        Ok(None)
    }

    fn define_variable(&mut self, name: &str) -> Result<u32, Error> {
        let index = self.code.variables.len() as u32;
        self.code.variables.push(name.to_owned());
        self.code.register_count += 1;
        let receipt = self
            .session
            .allocate_persistent(VARIABLE_SLOT_BYTES + name.len() as u64)?;
        self.receipts.push(receipt);
        Ok(index)
    }

    fn parse_constant(&mut self, text: &str) -> Result<Handle, Error> {
        let mut job = DecimalParseJob::new(text, self.session)?;
        loop {
            match job.step_with(self.session) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(handle)) => return Ok(handle),
                Err(error) => {
                    job.abort(self.session)?;
                    if error.kind == ErrorKind::ResourceExhausted
                        && error.resource == Some(ResourceKind::IntegerBits)
                    {
                        return Err(Error::compile_resource(
                            ResourceKind::IntegerBits,
                            "integer literal size limit exceeded",
                        ));
                    }
                    return Err(error);
                }
            }
        }
    }

    fn scalar(&mut self, value: Value) -> Result<u32, Error> {
        self.session.work(1)?;
        let constant = self.code.constants.len() as u32;
        self.code.constants.push(value);
        let dst = self.temporary()?;
        self.emit(Instruction::LoadConst { dst, constant })?;
        Ok(dst)
    }

    fn expression(&mut self, expression: &Expression) -> Result<u32, Error> {
        match expression {
            Expression::None => self.scalar(Value::None),
            Expression::Bool(value) => self.scalar(Value::Bool(*value)),
            Expression::Integer(text) => {
                let handle = self.parse_constant(text)?;
                let constant = self.code.constants.len() as u32;
                self.code.constants.push(Value::BigInt(handle));
                let dst = self.temporary()?;
                self.emit(Instruction::LoadConst { dst, constant })?;
                Ok(dst)
            }
            Expression::Name(name) => self
                .variable(name)?
                .ok_or_else(|| Error::name("undefined name in minimal compiler")),
            Expression::Not(value) => {
                let src = self.expression(value)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Not { dst, src })?;
                Ok(dst)
            }
            Expression::Add(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Add { dst, left, right })?;
                Ok(dst)
            }
            Expression::Compare(left, right, op) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Compare {
                    dst,
                    left,
                    right,
                    op: *op,
                })?;
                Ok(dst)
            }
        }
    }

    fn statement(&mut self, statement: &Statement) -> Result<(), Error> {
        match statement {
            Statement::Assignment { name, value } => {
                let value = self.expression(value)?;
                let dst = match self.variable(name)? {
                    Some(index) => index,
                    None => self.define_variable(name)?,
                };
                if value != dst {
                    self.emit(Instruction::Move { dst, src: value })?;
                }
            }
            Statement::Print(value) => {
                let src = self.expression(value)?;
                self.emit(Instruction::Print { src })?;
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct CompiledProgram {
    pub code: CodeUnit,
    receipts: Vec<AllocationReceipt>,
    compile_work: u64,
}

impl CompiledProgram {
    pub fn compile_work(&self) -> u64 {
        self.compile_work
    }

    pub fn variable(&self, name: &str) -> Option<u32> {
        self.code
            .variables
            .iter()
            .position(|candidate| candidate == name)
            .map(|index| index as u32)
    }

    pub fn dispose(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for value in self.code.constants.drain(..) {
            meter.release_value(value)?;
        }
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        Ok(())
    }
}

fn reserve_code(
    statements: &[Statement],
    nodes: usize,
    session: &mut CompileSession<'_>,
) -> Result<(CodeUnit, Vec<AllocationReceipt>), Error> {
    let instruction_capacity = nodes
        .checked_mul(2)
        .and_then(|value| value.checked_add(statements.len() + 1))
        .ok_or_else(|| Error::internal("instruction capacity overflow"))?;
    let base_bytes = CODE_OVERHEAD_BYTES
        + instruction_capacity as u64 * INSTRUCTION_BYTES
        + nodes as u64 * CONSTANT_SLOT_BYTES
        + statements.len() as u64 * VARIABLE_SLOT_BYTES;
    let base = session.allocate_persistent(base_bytes)?;
    let mut code = CodeUnit {
        instructions: Vec::new(),
        constants: Vec::new(),
        variables: Vec::new(),
        register_count: 0,
    };
    if code
        .instructions
        .try_reserve_exact(instruction_capacity)
        .is_err()
        || code.constants.try_reserve_exact(nodes).is_err()
        || code.variables.try_reserve_exact(statements.len()).is_err()
    {
        session.meter.release_scratch(base);
        return Err(Error::internal("code buffer allocation failed"));
    }
    let actual = CODE_OVERHEAD_BYTES
        + code.instructions.capacity() as u64 * INSTRUCTION_BYTES
        + code.constants.capacity() as u64 * CONSTANT_SLOT_BYTES
        + code.variables.capacity() as u64 * VARIABLE_SLOT_BYTES;
    let mut receipts = vec![base];
    if actual > base_bytes {
        match session.allocate_persistent(actual - base_bytes) {
            Ok(extra) => receipts.push(extra),
            Err(error) => {
                for receipt in receipts {
                    session.meter.release_scratch(receipt);
                }
                return Err(error);
            }
        }
    }
    Ok((code, receipts))
}

fn compile_inner(source: &str, session: &mut CompileSession<'_>) -> Result<CompiledProgram, Error> {
    let tokens = lex(source, session)?;
    let (statements, nodes) = Parser {
        source,
        tokens: &tokens,
        position: 0,
        depth: 0,
        nodes: 0,
        session,
    }
    .parse()?;
    let (code, receipts) = reserve_code(&statements, nodes, session)?;
    let mut generator = CodeGenerator {
        session,
        code,
        receipts,
    };
    let generated = (|| {
        for statement in &statements {
            generator.statement(statement)?;
        }
        generator.emit(Instruction::Return)
    })();
    if let Err(error) = generated {
        for value in generator.code.constants.drain(..) {
            generator.session.meter.release_value(value)?;
        }
        for receipt in generator.receipts.drain(..) {
            generator.session.meter.release_scratch(receipt);
        }
        generator.session.release_temporary();
        return Err(error);
    }
    generator.session.release_temporary();
    Ok(CompiledProgram {
        code: generator.code,
        receipts: generator.receipts,
        compile_work: generator.session.work_used,
    })
}

impl Kernel {
    pub fn compile_root(
        &mut self,
        account: AccountId,
        source: &str,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        let route: AccountRoute = self.route(&[account])?;
        let meter = self.meter(route);
        let mut session = CompileSession::new(meter, account, limits, source.len())?;
        match compile_inner(source, &mut session) {
            Ok(program) => Ok(program),
            Err(error) => {
                session.release_temporary();
                Err(error)
            }
        }
    }
}
