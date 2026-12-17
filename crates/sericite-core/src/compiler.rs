use crate::Kernel;
use crate::accounting::{
    AccountId, AccountRoute, AllocationReceipt, Meter, PrimitiveContext, ResourceLimits,
};
use crate::decimal::DecimalParseJob;
use crate::error::{Error, ErrorKind, ResourceKind};
use crate::float_parse::FloatParseJob;
use crate::fstring::{self, Conversion, Part as FStringPart, RawExpression, RawPart};
use crate::heap::{BigInt, Handle, StringValue, decode_codepoint};
use crate::isa::{
    CALL_OPERAND_BYTES, CODE_OVERHEAD_BYTES, CONSTANT_SLOT_BYTES, CallArgumentKind,
    CallContinuation, CallOperand, CodeUnit, CompareOp, ContractOperand, ExceptionBinding,
    ExceptionFilter, ExceptionHandler, ExitAction, FieldOperand, FunctionDefinition,
    INSTRUCTION_BYTES, Instruction, KEYWORD_SLOT_BYTES, NATIVE_ARGUMENT_BYTES,
    NATIVE_MISSING_ARGUMENT, NativeFunction, VARIABLE_REGISTER_BYTES, VARIABLE_SLOT_BYTES,
    VacuumAction, ValueRoute,
};
use crate::job::Progress;
use crate::metered::MeteredVec;
use crate::module::{CodeIdentity, ModuleMetadata};
use crate::trace::Trace;
use crate::unicode_identifiers::{is_identifier_continue, is_identifier_start};
use crate::value::{ContractTag, SequenceKind, Value};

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
    identity: CodeIdentity,
    metadata: ModuleMetadata,
    error_line: u32,
    error_offset: Option<usize>,
    limits: CompileLimits,
    work_used: u64,
    emitted_instructions: u64,
    temporary: Vec<AllocationReceipt>,
    functions: Vec<FunctionDefinition>,
    diagnostic_names: Vec<DiagnosticLabel>,
    diagnostic_receipts: Vec<AllocationReceipt>,
    persistent_route: Option<AccountRoute>,
    charge_runtime: bool,
    exec_mode: bool,
}

impl<'a> CompileSession<'a> {
    pub fn new(
        meter: Meter<'a>,
        owner: AccountId,
        identity: CodeIdentity,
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
            identity,
            metadata: ModuleMetadata::default(),
            error_line: 1,
            error_offset: Some(0),
            limits,
            work_used: 0,
            emitted_instructions: 0,
            temporary: Vec::new(),
            functions: Vec::new(),
            diagnostic_names: Vec::new(),
            diagnostic_receipts: Vec::new(),
            persistent_route: None,
            charge_runtime: false,
            exec_mode: false,
        })
    }

    fn nested(
        meter: Meter<'a>,
        owner: AccountId,
        identity: CodeIdentity,
        limits: CompileLimits,
        source_len: usize,
        persistent_route: AccountRoute,
    ) -> Result<Self, Error> {
        let mut session = Self::new(meter, owner, identity, limits, source_len)?;
        session.persistent_route = Some(persistent_route);
        session.charge_runtime = true;
        Ok(session)
    }

    pub fn work_used(&self) -> u64 {
        self.work_used
    }

    pub(crate) fn max_syntax_nesting(&self) -> u32 {
        self.limits.max_syntax_nesting
    }

    pub(crate) fn set_metadata(&mut self, metadata: ModuleMetadata) {
        self.metadata = metadata;
    }

    fn note_error_position(&mut self, line: u32, offset: usize) {
        self.error_line = line;
        self.error_offset = Some(offset);
    }

    fn locate_error(&self, source: &str, error: Error) -> Error {
        if error.kind != ErrorKind::SyntaxError {
            return error;
        }
        let column = self.error_offset.map(|offset| {
            let line_start = source[..offset].rfind('\n').map_or(0, |index| index + 1);
            u32::try_from(source[line_start..offset].chars().count() + 1).unwrap_or(u32::MAX)
        });
        error.with_location(
            self.metadata.logical_path().to_owned(),
            Some(self.error_line),
            column,
        )
    }

    fn intern_diagnostic_label(&mut self, name: &str) -> Result<u32, Error> {
        for index in 0..self.diagnostic_names.len() {
            let matches = self.diagnostic_names[index].text == name
                && self.diagnostic_names[index].fields.is_empty();
            self.work(1)?;
            if matches {
                return Ok(index as u32);
            }
        }
        let index = self.diagnostic_names.len() as u32;
        self.diagnostic_names.push(DiagnosticLabel {
            text: name.to_owned(),
            fields: Vec::new(),
        });
        let receipt = self.allocate_persistent(4 + name.len() as u64)?;
        self.diagnostic_receipts.push(receipt);
        Ok(index)
    }

    fn intern_schema_label(
        &mut self,
        name: &str,
        fields: Vec<(String, u32)>,
    ) -> Result<u32, Error> {
        for index in 0..self.diagnostic_names.len() {
            let matches = self.diagnostic_names[index].text == name
                && self.diagnostic_names[index].fields == fields;
            self.work(1)?;
            if matches {
                return Ok(index as u32);
            }
        }
        let index = self.diagnostic_names.len() as u32;
        let field_bytes = fields
            .iter()
            .map(|(name, _)| name.len() as u64 + 8)
            .sum::<u64>();
        self.diagnostic_names.push(DiagnosticLabel {
            text: name.to_owned(),
            fields,
        });
        let receipt = self.allocate_persistent(4 + name.len() as u64 + field_bytes)?;
        self.diagnostic_receipts.push(receipt);
        Ok(index)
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

    fn with_persistent<T>(
        &mut self,
        operation: impl FnOnce(&mut Meter<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let Some(mut route) = self.persistent_route.take() else {
            return operation(&mut self.meter);
        };
        self.meter.swap_route(&mut route);
        let result = operation(&mut self.meter);
        self.meter.swap_route(&mut route);
        self.persistent_route = Some(route);
        result
    }

    fn allocate_persistent(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        let receipt = self.with_persistent(|meter| meter.allocate_scratch(bytes))?;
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
    fn current_account(&self) -> AccountId {
        self.owner
    }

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
        if self.charge_runtime {
            self.meter.work(amount)?;
        }
        self.work_used = work;
        Ok(())
    }

    fn allocate_bigint(&mut self, capacity: usize) -> Result<Handle, Error> {
        let handle = self.with_persistent(|meter| meter.allocate_bigint(capacity))?;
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

    fn allocate_string(&mut self, capacity: usize) -> Result<Handle, Error> {
        let handle = self.with_persistent(|meter| meter.allocate_string(capacity))?;
        if let Err(error) = self.check_heap() {
            self.meter.release(handle)?;
            return Err(error);
        }
        Ok(handle)
    }

    fn string(&self, handle: Handle) -> Result<&StringValue, Error> {
        self.meter.string(handle)
    }

    fn string_mut(&mut self, handle: Handle) -> Result<&mut StringValue, Error> {
        self.meter.string_mut(handle)
    }

    fn check_integer_bits(&self, bits: u32) -> Result<(), Error> {
        self.meter.check_integer_bits(bits)
    }

    fn check_integer_power_bits(&self, base_bits: u32, exponent: &BigInt) -> Result<(), Error> {
        self.meter.check_integer_power_bits(base_bits, exponent)
    }

    fn check_text_codepoints(&self, codepoints: u64) -> Result<(), Error> {
        self.meter.check_text_codepoints(codepoints)
    }

    fn check_sequence_length(&self, length: u64) -> Result<(), Error> {
        self.meter.check_sequence_length(length)
    }

    fn check_sequence_repeat(&self, length: u64, count: &BigInt) -> Result<(), Error> {
        self.meter.check_sequence_repeat(length, count)
    }

    fn allocate_sequence(
        &mut self,
        kind: crate::value::SequenceKind,
        capacity: usize,
    ) -> Result<Handle, Error> {
        self.meter.allocate_sequence(kind, capacity)
    }

    fn sequence(&self, handle: Handle) -> Result<&crate::heap::SequenceValue, Error> {
        self.meter.sequence(handle)
    }

    fn sequence_mut(&mut self, handle: Handle) -> Result<&mut crate::heap::SequenceValue, Error> {
        self.meter.sequence_mut(handle)
    }

    fn release(&mut self, handle: Handle) -> Result<(), Error> {
        self.meter.release(handle)
    }

    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        self.allocate_persistent(bytes)
    }

    fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error> {
        self.meter.grow_scratch(receipt, additional)
    }

    fn release_scratch_bytes(&mut self, receipt: &mut AllocationReceipt, bytes: u64) {
        self.meter.release_scratch_bytes(receipt, bytes)
    }

    fn release_scratch(&mut self, receipt: AllocationReceipt) {
        self.meter.release_scratch(receipt);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Name,
    Integer,
    Float,
    String,
    FString,
    Equal,
    EqualEqual,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Plus,
    PlusEqual,
    Minus,
    MinusEqual,
    Arrow,
    Star,
    StarEqual,
    DoubleStar,
    DoubleStarEqual,
    DoubleSlash,
    DoubleSlashEqual,
    Slash,
    SlashEqual,
    Percent,
    PercentEqual,
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    LeftBrace,
    RightBrace,
    Dot,
    At,
    Comma,
    Colon,
    Semicolon,
    Newline,
    Indent,
    Dedent,
    End,
}

#[derive(Debug, Clone, Copy)]
struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
    line: u32,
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

fn scan_number(
    bytes: &[u8],
    position: &mut usize,
    session: &mut CompileSession<'_>,
    leading_dot: bool,
) -> Result<TokenKind, Error> {
    let mut float = leading_dot;
    if leading_dot {
        session.work(1)?;
        *position += 1;
    }
    while bytes.get(*position).is_some_and(u8::is_ascii_digit) {
        session.work(1)?;
        *position += 1;
    }
    let dot_is_postfix = matches!(
        bytes.get(*position + 1),
        Some(b'a'..=b'd' | b'f'..=b'z' | b'A'..=b'D' | b'F'..=b'Z' | b'_')
    );
    if !leading_dot && bytes.get(*position) == Some(&b'.') && !dot_is_postfix {
        float = true;
        session.work(1)?;
        *position += 1;
        while bytes.get(*position).is_some_and(u8::is_ascii_digit) {
            session.work(1)?;
            *position += 1;
        }
    }
    if matches!(bytes.get(*position), Some(b'e' | b'E')) {
        float = true;
        session.work(1)?;
        *position += 1;
        if matches!(bytes.get(*position), Some(b'+' | b'-')) {
            session.work(1)?;
            *position += 1;
        }
        if !bytes.get(*position).is_some_and(u8::is_ascii_digit) {
            return Err(Error::syntax("expected digits after a float exponent"));
        }
        while bytes.get(*position).is_some_and(u8::is_ascii_digit) {
            session.work(1)?;
            *position += 1;
        }
    }
    Ok(if float {
        TokenKind::Float
    } else {
        TokenKind::Integer
    })
}

fn scan_identifier(
    bytes: &[u8],
    position: &mut usize,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    let mut first = true;
    while let Some((codepoint, width)) = decode_codepoint(bytes, *position) {
        let allowed = if first {
            is_identifier_start(codepoint)
        } else {
            is_identifier_continue(codepoint)
        };
        if !allowed {
            break;
        }
        session.work(width as u64)?;
        *position += width;
        first = false;
    }
    Ok(())
}

fn scan_newline(
    bytes: &[u8],
    position: &mut usize,
    line: &mut u32,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    if bytes.get(*position) == Some(&b'\r') {
        session.work(1)?;
        *position += 1;
    }
    if bytes.get(*position) == Some(&b'\n') {
        session.work(1)?;
        *position += 1;
    }
    *line = line
        .checked_add(1)
        .ok_or_else(|| Error::syntax("source line count overflow"))?;
    Ok(())
}

fn scan_string(
    bytes: &[u8],
    position: &mut usize,
    line: &mut u32,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    let quote = bytes[*position];
    let delimiter =
        if bytes.get(*position + 1) == Some(&quote) && bytes.get(*position + 2) == Some(&quote) {
            3
        } else {
            1
        };
    for _ in 0..delimiter {
        session.work(1)?;
        *position += 1;
    }
    while *position < bytes.len() {
        if bytes[*position] == quote
            && (delimiter == 1
                || (bytes.get(*position + 1) == Some(&quote)
                    && bytes.get(*position + 2) == Some(&quote)))
        {
            for _ in 0..delimiter {
                session.work(1)?;
                *position += 1;
            }
            return Ok(());
        }
        if bytes[*position] == b'\\' {
            session.work(1)?;
            *position += 1;
            if *position >= bytes.len() {
                return Err(Error::syntax("unterminated string escape"));
            }
            if matches!(bytes[*position], b'\n' | b'\r') {
                scan_newline(bytes, position, line, session)?;
            } else {
                let width = decode_codepoint(bytes, *position)
                    .map(|(_, width)| width)
                    .ok_or_else(|| Error::syntax("invalid UTF-8 in string literal"))?;
                session.work(width as u64)?;
                *position += width;
            }
            continue;
        }
        if matches!(bytes[*position], b'\n' | b'\r') {
            if delimiter == 1 {
                return Err(Error::syntax("unterminated string literal"));
            }
            scan_newline(bytes, position, line, session)?;
            continue;
        }
        let width = decode_codepoint(bytes, *position)
            .map(|(_, width)| width)
            .ok_or_else(|| Error::syntax("invalid UTF-8 in string literal"))?;
        session.work(width as u64)?;
        *position += width;
    }
    Err(Error::syntax("unterminated string literal"))
}

fn lex(source: &str, session: &mut CompileSession<'_>) -> Result<Vec<Token>, Error> {
    lex_region(source, session, 1, true)
}

fn lex_region(
    source: &str,
    session: &mut CompileSession<'_>,
    initial_line: u32,
    mut line_start: bool,
) -> Result<Vec<Token>, Error> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut position = 0;
    let mut line: u32 = initial_line;
    let mut indents = vec![0];
    while position < bytes.len() {
        session.note_error_position(line, position);
        if line_start {
            let line_offset = position;
            while bytes.get(position) == Some(&b' ') {
                session.work(1)?;
                position += 1;
            }
            let indentation = position - line_offset;
            match bytes.get(position) {
                Some(b'\t') => return Err(Error::syntax("tabs cannot indent a block")),
                Some(b'\n' | b'\r' | b'#') | None => {
                    line_start = false;
                }
                Some(_) => {
                    line_start = false;
                    let current = *indents.last().unwrap();
                    if indentation > current {
                        session.allocate_temporary(4)?;
                        indents.push(indentation);
                        push_token(
                            &mut tokens,
                            Token {
                                line,
                                kind: TokenKind::Indent,
                                start: line_offset,
                                end: position,
                            },
                            session,
                        )?;
                    } else if indentation < current {
                        while indentation < *indents.last().unwrap() {
                            indents.pop();
                            push_token(
                                &mut tokens,
                                Token {
                                    line,
                                    kind: TokenKind::Dedent,
                                    start: line_offset,
                                    end: position,
                                },
                                session,
                            )?;
                        }
                        if indentation != *indents.last().unwrap() {
                            return Err(Error::syntax("inconsistent indentation"));
                        }
                    }
                }
            }
            if position == bytes.len() {
                break;
            }
        }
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
                line_start = true;
                push_token(
                    &mut tokens,
                    Token {
                        line,
                        kind: TokenKind::Newline,
                        start,
                        end: position,
                    },
                    session,
                )?;
                line = line
                    .checked_add(1)
                    .ok_or_else(|| Error::syntax("source line count overflow"))?;
            }
            b'f' | b'F' if matches!(bytes.get(position + 1), Some(b'\'' | b'"')) => {
                let token_line = line;
                let max_depth = session.max_syntax_nesting();
                fstring::scan(source, &mut position, &mut line, max_depth, &mut |width| {
                    session.work(width as u64)
                })?;
                push_token(
                    &mut tokens,
                    Token {
                        line: token_line,
                        kind: TokenKind::FString,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            b'\'' | b'"' => {
                let token_line = line;
                scan_string(bytes, &mut position, &mut line, session)?;
                push_token(
                    &mut tokens,
                    Token {
                        line: token_line,
                        kind: TokenKind::String,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            _ if decode_codepoint(bytes, position)
                .is_some_and(|(codepoint, _)| is_identifier_start(codepoint)) =>
            {
                scan_identifier(bytes, &mut position, session)?;
                push_token(
                    &mut tokens,
                    Token {
                        line,
                        kind: TokenKind::Name,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            b'0'..=b'9' => {
                let kind = scan_number(bytes, &mut position, session, false)?;
                push_token(
                    &mut tokens,
                    Token {
                        line,
                        kind,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            b'.' if bytes.get(position + 1).is_some_and(u8::is_ascii_digit) => {
                let kind = scan_number(bytes, &mut position, session, true)?;
                push_token(
                    &mut tokens,
                    Token {
                        line,
                        kind,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
            b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'(' | b')' | b'.'
            | b'@' | b',' | b':' | b';' | b'[' | b']' | b'{' | b'}' => {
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
                    b'+' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::PlusEqual
                    }
                    b'+' => TokenKind::Plus,
                    b'-' if bytes.get(position) == Some(&b'>') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::Arrow
                    }
                    b'-' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::MinusEqual
                    }
                    b'-' => TokenKind::Minus,
                    b'*' if bytes.get(position) == Some(&b'*') => {
                        session.work(1)?;
                        position += 1;
                        if bytes.get(position) == Some(&b'=') {
                            session.work(1)?;
                            position += 1;
                            TokenKind::DoubleStarEqual
                        } else {
                            TokenKind::DoubleStar
                        }
                    }
                    b'*' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::StarEqual
                    }
                    b'*' => TokenKind::Star,
                    b'/' if bytes.get(position) == Some(&b'/') => {
                        session.work(1)?;
                        position += 1;
                        if bytes.get(position) == Some(&b'=') {
                            session.work(1)?;
                            position += 1;
                            TokenKind::DoubleSlashEqual
                        } else {
                            TokenKind::DoubleSlash
                        }
                    }
                    b'/' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::SlashEqual
                    }
                    b'/' => TokenKind::Slash,
                    b'%' if bytes.get(position) == Some(&b'=') => {
                        session.work(1)?;
                        position += 1;
                        TokenKind::PercentEqual
                    }
                    b'%' => TokenKind::Percent,
                    b'(' => TokenKind::LeftParen,
                    b')' => TokenKind::RightParen,
                    b'[' => TokenKind::LeftBracket,
                    b']' => TokenKind::RightBracket,
                    b'{' => TokenKind::LeftBrace,
                    b'}' => TokenKind::RightBrace,
                    b'.' => TokenKind::Dot,
                    b'@' => TokenKind::At,
                    b',' => TokenKind::Comma,
                    b':' => TokenKind::Colon,
                    _ => TokenKind::Semicolon,
                };
                push_token(
                    &mut tokens,
                    Token {
                        line,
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
    while indents.len() > 1 {
        indents.pop();
        push_token(
            &mut tokens,
            Token {
                line,
                kind: TokenKind::Dedent,
                start: source.len(),
                end: source.len(),
            },
            session,
        )?;
    }
    push_token(
        &mut tokens,
        Token {
            line,
            kind: TokenKind::End,
            start: source.len(),
            end: source.len(),
        },
        session,
    )?;
    Ok(tokens)
}

#[derive(Debug)]
pub(crate) struct ComprehensionClause {
    target: Target,
    iterable: Expression,
    conditions: Vec<Expression>,
}

#[derive(Debug)]
struct Parameter {
    name: String,
    annotation: Option<String>,
    default: Option<Expression>,
}

#[derive(Debug)]
struct SchemaFieldNode {
    name: String,
    annotation: Option<String>,
}

#[derive(Debug, Default)]
struct VariadicParameter {
    name: String,
    annotation: Option<String>,
}

#[derive(Debug, Default)]
struct Parameters {
    ordinary: Vec<Parameter>,
    varargs: Option<VariadicParameter>,
    kwargs: Option<VariadicParameter>,
}

#[derive(Debug)]
enum ArgumentKind {
    Positional,
    Keyword(String),
    ExpandSequence,
    ExpandMapping,
}

#[derive(Debug)]
pub(crate) struct Argument {
    value: Expression,
    kind: ArgumentKind,
}

fn native_function_signature(function: NativeFunction) -> (&'static [&'static str], bool) {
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
enum Target {
    Name(String),
    Tuple(Vec<Target>),
}

#[derive(Debug, Clone, Copy)]
enum AugmentedOperator {
    Add,
    Subtract,
    Multiply,
    FloorDivide,
    Divide,
    Modulo,
    Power,
}

#[derive(Debug)]
struct Statement {
    kind: StatementKind,
    line: u32,
}

#[derive(Debug)]
struct ExceptClause {
    filters: Option<Vec<ErrorKind>>,
    binding: Option<String>,
    body: Vec<Statement>,
}

#[derive(Debug)]
enum StatementKind {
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

struct Parser<'source, 'tokens, 'session, 'meter> {
    source: &'source str,
    tokens: &'tokens [Token],
    position: usize,
    depth: u32,
    loop_depth: u32,
    function_depth: u32,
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

    fn keyword(&self, keyword: &str) -> bool {
        let token = self.token();
        token.kind == TokenKind::Name && self.text(token) == keyword
    }

    fn advance(&mut self) {
        self.position += 1;
        let token = self.token();
        self.session.note_error_position(token.line, token.start);
    }

    fn allocate_node(&mut self, text_len: usize) -> Result<(), Error> {
        self.session.work(1)?;
        self.session
            .allocate_temporary(AST_NODE_BYTES + text_len as u64)?;
        self.nodes += 1;
        Ok(())
    }

    fn parse_primary(&mut self) -> Result<Expression, Error> {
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

    fn parse_call_arguments(&mut self) -> Result<Vec<Argument>, Error> {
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

    fn parse_postfix(&mut self, mut expression: Expression) -> Result<Expression, Error> {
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

    fn parse_comprehension_clauses(&mut self) -> Result<Vec<ComprehensionClause>, Error> {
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

    fn embedded_expression(&mut self, raw: RawExpression) -> Result<Expression, Error> {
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

    fn parse_fstring_parts(&mut self, raw_parts: Vec<RawPart>) -> Result<Vec<FStringPart>, Error> {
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

    fn parse_fstring(&mut self, source: &str) -> Result<Expression, Error> {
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

    fn parse_atom(&mut self) -> Result<Expression, Error> {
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

    fn parse_expression(&mut self) -> Result<Expression, Error> {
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

    fn parse_or(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_and()?;
        while self.keyword("or") {
            self.advance();
            let right = self.parse_and()?;
            self.allocate_node(0)?;
            expression = Expression::Or(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    fn parse_and(&mut self) -> Result<Expression, Error> {
        let mut expression = self.parse_not()?;
        while self.keyword("and") {
            self.advance();
            let right = self.parse_not()?;
            self.allocate_node(0)?;
            expression = Expression::And(Box::new(expression), Box::new(right));
        }
        Ok(expression)
    }

    fn parse_not(&mut self) -> Result<Expression, Error> {
        if self.keyword("not") {
            self.advance();
            self.allocate_node(0)?;
            return Ok(Expression::Not(Box::new(self.parse_not()?)));
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<Expression, Error> {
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

    fn parse_addition(&mut self) -> Result<Expression, Error> {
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

    fn parse_multiplication(&mut self) -> Result<Expression, Error> {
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
                _ => unreachable!(),
            };
        }
    }

    fn parse_unary(&mut self) -> Result<Expression, Error> {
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

    fn parse_power(&mut self) -> Result<Expression, Error> {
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

    fn parse_block(&mut self) -> Result<Vec<Statement>, Error> {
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

    fn parse_if(&mut self) -> Result<StatementKind, Error> {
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

    fn parse_while(&mut self) -> Result<StatementKind, Error> {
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

    fn target_name_allowed(name: &str) -> bool {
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

    fn parse_target_primary(&mut self) -> Result<Target, Error> {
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

    fn parse_target_list(&mut self) -> Result<Target, Error> {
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

    fn chain_target(expression: Expression) -> Result<Target, Error> {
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

    fn parse_assignment_with_target(&mut self, target: Target) -> Result<StatementKind, Error> {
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
                target: targets.pop().expect("one assignment target"),
                value,
            })
        } else {
            Ok(StatementKind::ChainAssignment { targets, value })
        }
    }

    fn parenthesized_assignment(&mut self) -> Result<bool, Error> {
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

    fn parse_def(&mut self, decorators: Vec<Expression>) -> Result<StatementKind, Error> {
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

    fn parse_decorated(&mut self) -> Result<StatementKind, Error> {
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

    fn parse_class(&mut self) -> Result<StatementKind, Error> {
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
                Self::append_filter(filters.as_mut().unwrap(), self.text(name))?;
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
            Self::append_filter(filters.as_mut().unwrap(), self.text(name))?;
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

    fn parse_try(&mut self) -> Result<StatementKind, Error> {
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

    fn parse_for(&mut self) -> Result<StatementKind, Error> {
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

    fn parse_scope(&mut self, global: bool) -> Result<StatementKind, Error> {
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

    fn parse_statement(&mut self, simple_only: bool) -> Result<Statement, Error> {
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

    fn parse_expression_statement(&mut self, target: Expression) -> Result<StatementKind, Error> {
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

    fn parse_statement_kind(&mut self) -> Result<StatementKind, Error> {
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
                target: targets.pop().expect("one assignment target"),
                value,
            })
        } else {
            Ok(StatementKind::ChainAssignment { targets, value })
        }
    }

    fn parse_statements(&mut self, stop: TokenKind) -> Result<Vec<Statement>, Error> {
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

    fn parse(&mut self) -> Result<(Vec<Statement>, usize), Error> {
        let statements = self.parse_statements(TokenKind::End)?;
        Ok((statements, self.nodes))
    }
}

struct LoopContext {
    continue_target: u32,
    break_jumps: Vec<usize>,
}

#[derive(Clone)]
struct OuterScope {
    locals: Vec<String>,
    labels: Vec<Option<u32>>,
    globals: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OuterBinding {
    Missing,
    Local,
    Global,
}

#[derive(Default)]
struct ScopeUse {
    assigned: Vec<String>,
    loaded: Vec<String>,
    globals: Vec<String>,
    nonlocals: Vec<String>,
}

#[derive(Default)]
struct ComprehensionScope {
    variables: Vec<(String, u32)>,
}

struct ComprehensionLoop {
    iterator: u32,
    start: u32,
    next: usize,
    condition_jumps: Vec<usize>,
}

#[derive(Clone, Copy)]
enum ComprehensionBody<'a> {
    List(&'a Expression),
    Dict(&'a Expression, &'a Expression),
}

struct CodeGenerator<'a, 'b> {
    session: &'b mut CompileSession<'a>,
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
    statement_pending: bool,
    error_scopes: Vec<u32>,
}

impl CodeGenerator<'_, '_> {
    fn emit(&mut self, instruction: Instruction) -> Result<usize, Error> {
        if self.session.emitted_instructions >= self.session.limits.max_emitted_instructions {
            return Err(Error::compile_resource(
                ResourceKind::EmittedInstructions,
                "emitted instruction limit exceeded",
            ));
        }
        self.session.work(1)?;
        self.session.emitted_instructions += 1;
        let index = self.code.instructions.len();
        self.code.instructions.push(instruction);
        self.code.source_lines.push(self.current_line);
        if self.statement_pending {
            let word = index / 64;
            self.code.statement_starts[word] |= 1_u64 << (index % 64);
            self.statement_pending = false;
        }
        Ok(index)
    }

    fn current_target(&self) -> Result<u32, Error> {
        u32::try_from(self.code.instructions.len())
            .map_err(|_| Error::internal("jump target overflow"))
    }

    fn patch_jump(&mut self, index: usize, target: u32) -> Result<(), Error> {
        self.session.work(1)?;
        let instruction = self
            .code
            .instructions
            .get_mut(index)
            .ok_or_else(|| Error::internal("jump index is out of bounds"))?;
        match instruction {
            Instruction::Jump {
                target: destination,
            }
            | Instruction::JumpIfFalse {
                target: destination,
                ..
            }
            | Instruction::JumpIfTrue {
                target: destination,
                ..
            }
            | Instruction::EnterFinally {
                target: destination,
                ..
            } => *destination = target,
            Instruction::FinishFinally { next } => *next = target,
            Instruction::Unwind {
                action:
                    ExitAction::Break {
                        target: destination,
                    },
            } => *destination = target,
            _ => return Err(Error::internal("attempted to patch a non-jump instruction")),
        }
        Ok(())
    }

    fn patch_iter_value(&mut self, index: usize, target: u32) -> Result<(), Error> {
        self.session.work(1)?;
        match &mut self.code.instructions[index] {
            Instruction::IterNext { continuation, .. } => {
                continuation.on_value.next = target;
            }
            _ => {
                return Err(Error::internal(
                    "attempted to patch a non-iterator instruction",
                ));
            }
        }
        Ok(())
    }

    fn patch_iter_no_value(&mut self, index: usize, target: u32) -> Result<(), Error> {
        self.session.work(1)?;
        match &mut self.code.instructions[index] {
            Instruction::IterNext { continuation, .. } => {
                continuation.on_vacuum = VacuumAction::Branch { next: target };
            }
            _ => {
                return Err(Error::internal(
                    "attempted to patch a non-iterator instruction",
                ));
            }
        }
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

    fn ordinary_continuation(&self, dst: u32) -> Result<CallContinuation, Error> {
        let next = self
            .current_target()?
            .checked_add(1)
            .ok_or_else(|| Error::internal("call successor overflow"))?;
        Ok(CallContinuation {
            on_value: ValueRoute {
                destination: dst,
                next,
            },
            on_vacuum: VacuumAction::MaterializeNone,
        })
    }

    fn variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        for scope in self.comprehension_scopes.iter().rev() {
            for (candidate, register) in &scope.variables {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(Some(*register));
                }
            }
        }
        for (index, candidate) in self.code.variables.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return self
                    .code
                    .variable_registers
                    .get(index)
                    .copied()
                    .ok_or_else(|| Error::internal("variable register mapping is missing"))
                    .map(Some);
            }
        }
        Ok(None)
    }

    fn code_variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        for (index, candidate) in self.code.variables.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return self
                    .code
                    .variable_registers
                    .get(index)
                    .copied()
                    .ok_or_else(|| Error::internal("variable register mapping is missing"))
                    .map(Some);
            }
        }
        Ok(None)
    }

    fn declared_global(&self, name: &str) -> bool {
        self.global_declarations
            .iter()
            .any(|candidate| candidate == name)
    }

    fn declared_nonlocal(&self, name: &str) -> bool {
        self.nonlocal_declarations
            .iter()
            .any(|candidate| candidate == name)
    }

    fn outer_binding(&mut self, name: &str) -> Result<OuterBinding, Error> {
        for scope in &self.outer_scopes {
            for candidate in &scope.locals {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(OuterBinding::Local);
                }
            }
            for candidate in &scope.globals {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(OuterBinding::Global);
                }
            }
        }
        Ok(OuterBinding::Missing)
    }

    fn capture(&mut self, name: &str) -> Result<u32, Error> {
        if self.outer_binding(name)? != OuterBinding::Local {
            if self.declared_nonlocal(name) {
                return Err(Error::syntax("nonlocal binding was not found"));
            }
            return Err(Error::name("undefined name in minimal compiler"));
        }
        for (index, candidate) in self.captures.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return Ok((self.code.variables.len() + index) as u32);
            }
        }
        let index = self.code.variables.len() + self.captures.len();
        let label = self.label_for_name(name)?;
        self.captures.push(name.to_owned());
        self.capture_labels.push(label);
        let receipt = self
            .session
            .allocate_persistent(VARIABLE_SLOT_BYTES + NATIVE_ARGUMENT_BYTES + name.len() as u64)?;
        self.receipts.push(receipt);
        Ok(index as u32)
    }

    fn local_or_captured_cell(&mut self, name: &str) -> Result<Option<u32>, Error> {
        if self.declared_global(name) {
            return Ok(None);
        }
        if let Some(register) = self.code_variable(name)? {
            return Ok(Some(register));
        }
        if self.declared_nonlocal(name) || self.outer_binding(name)? == OuterBinding::Local {
            return self.capture(name).map(Some);
        }
        Ok(None)
    }

    fn global_variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        let Some(globals) = &self.globals else {
            return Ok(None);
        };
        for (candidate, register, _) in globals {
            self.session.work(1)?;
            if candidate == name {
                return Ok(Some(*register));
            }
        }
        Ok(None)
    }

    fn label_for_name(&mut self, name: &str) -> Result<Option<u32>, Error> {
        if let Some(register) = self.code_variable(name)? {
            return Ok(self.labels.get(register as usize).copied().flatten());
        }
        for (index, candidate) in self.captures.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return Ok(self.capture_labels.get(index).copied().flatten());
            }
        }
        for scope in &self.outer_scopes {
            for (index, candidate) in scope.locals.iter().enumerate() {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(scope.labels.get(index).copied().flatten());
                }
            }
        }
        if let Some(globals) = &self.globals {
            for (candidate, _, label) in globals {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(*label);
                }
            }
        }
        Ok(None)
    }

    fn expression_label(&mut self, expression: &Expression) -> Result<Option<u32>, Error> {
        match expression {
            Expression::Name(name) => self.label_for_name(name),
            Expression::Call { target, .. } => self.expression_label(target),
            _ => Ok(None),
        }
    }

    fn join_labels(environments: &[Vec<Option<u32>>]) -> Vec<Option<u32>> {
        let mut result = environments.first().cloned().unwrap_or_default();
        for environment in &environments[1..] {
            for (index, label) in result.iter_mut().enumerate() {
                if environment.get(index).copied().flatten() != *label {
                    *label = None;
                }
            }
        }
        result
    }

    fn clear_target_labels(&mut self, target: &Target) -> Result<(), Error> {
        match target {
            Target::Name(name) => self.set_label(name, None),
            Target::Tuple(targets) => {
                for target in targets {
                    self.clear_target_labels(target)?;
                }
                Ok(())
            }
        }
    }

    fn clear_assigned_labels(&mut self, statements: &[Statement]) -> Result<(), Error> {
        for statement in statements {
            match &statement.kind {
                StatementKind::Assignment { target, .. } => {
                    self.clear_target_labels(target)?;
                }
                StatementKind::ChainAssignment { targets, .. } => {
                    for target in targets {
                        self.clear_target_labels(target)?;
                    }
                }
                StatementKind::AugmentedAssignment {
                    target: Expression::Name(name),
                    ..
                }
                | StatementKind::AnnotatedAssignment { name, .. }
                | StatementKind::Function { name, .. }
                | StatementKind::Schema { name, .. } => self.set_label(name, None)?,
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for (_, body) in branches {
                        self.clear_assigned_labels(body)?;
                    }
                    self.clear_assigned_labels(else_body)?;
                }
                StatementKind::While {
                    body, else_body, ..
                } => {
                    self.clear_assigned_labels(body)?;
                    self.clear_assigned_labels(else_body)?;
                }
                StatementKind::For {
                    target,
                    body,
                    else_body,
                    ..
                } => {
                    self.clear_target_labels(target)?;
                    self.clear_assigned_labels(body)?;
                    self.clear_assigned_labels(else_body)?;
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    self.clear_assigned_labels(body)?;
                    for handler in handlers {
                        if let Some(name) = &handler.binding {
                            self.set_label(name, None)?;
                        }
                        self.clear_assigned_labels(&handler.body)?;
                    }
                    self.clear_assigned_labels(else_body)?;
                    self.clear_assigned_labels(finally_body)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn set_label(&mut self, name: &str, label: Option<u32>) -> Result<(), Error> {
        if let Some(register) = self.code_variable(name)? {
            self.labels[register as usize] = label;
            return Ok(());
        }
        for (index, candidate) in self.captures.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                self.capture_labels[index] = label;
                break;
            }
        }
        Ok(())
    }

    fn define_variable(&mut self, name: &str) -> Result<u32, Error> {
        let index = self.code.register_count;
        self.code.register_count = self
            .code
            .register_count
            .checked_add(1)
            .ok_or_else(|| Error::internal("register index overflow"))?;
        self.code.variables.push(name.to_owned());
        self.code.variable_registers.push(index);
        self.labels.push(None);
        if let Some(globals) = &mut self.globals {
            self.session
                .allocate_temporary(size_of::<(String, u32)>() as u64 + name.len() as u64)?;
            globals.push((name.to_owned(), index, self.labels[index as usize]));
        }
        let receipt = self.session.allocate_persistent(
            VARIABLE_SLOT_BYTES + VARIABLE_REGISTER_BYTES + name.len() as u64,
        )?;
        self.receipts.push(receipt);
        Ok(index)
    }

    fn declare_variable(&mut self, name: &str) -> Result<(), Error> {
        if self.in_function && (self.declared_global(name) || self.declared_nonlocal(name)) {
            return Ok(());
        }
        if self.variable(name)?.is_none() {
            self.define_variable(name)?;
        }
        Ok(())
    }

    fn predeclare_target(&mut self, target: &Target) -> Result<(), Error> {
        match target {
            Target::Name(name) => self.declare_variable(name),
            Target::Tuple(targets) => {
                for target in targets {
                    self.predeclare_target(target)?;
                }
                Ok(())
            }
        }
    }

    fn scope_read(&mut self, usage: &mut ScopeUse, name: &str) -> Result<(), Error> {
        self.session.work(1)?;
        if !usage.loaded.iter().any(|candidate| candidate == name) {
            usage.loaded.push(name.to_owned());
        }
        Ok(())
    }

    fn scope_write(&mut self, usage: &mut ScopeUse, name: &str) -> Result<(), Error> {
        self.session.work(1)?;
        if !usage.assigned.iter().any(|candidate| candidate == name) {
            usage.assigned.push(name.to_owned());
        }
        Ok(())
    }

    fn scope_target(&mut self, usage: &mut ScopeUse, target: &Target) -> Result<(), Error> {
        match target {
            Target::Name(name) => self.scope_write(usage, name),
            Target::Tuple(targets) => {
                for target in targets {
                    self.scope_target(usage, target)?;
                }
                Ok(())
            }
        }
    }

    fn scope_fstring_parts(
        &mut self,
        usage: &mut ScopeUse,
        parts: &[FStringPart],
    ) -> Result<(), Error> {
        for part in parts {
            if let FStringPart::Expression(part) = part {
                self.scope_expression(usage, &part.value)?;
                if let Some(spec) = &part.spec {
                    self.scope_fstring_parts(usage, spec)?;
                }
            }
        }
        Ok(())
    }

    fn scope_expression(
        &mut self,
        usage: &mut ScopeUse,
        expression: &Expression,
    ) -> Result<(), Error> {
        match expression {
            Expression::Name(name) => self.scope_read(usage, name)?,
            Expression::Sequence { elements, .. } => {
                for element in elements {
                    self.scope_expression(usage, element)?;
                }
            }
            Expression::FString(parts) => self.scope_fstring_parts(usage, parts)?,
            Expression::Dict { entries } => {
                for (key, value) in entries {
                    self.scope_expression(usage, key)?;
                    self.scope_expression(usage, value)?;
                }
            }
            Expression::ListComprehension { element, clauses } => {
                self.scope_comprehension(usage, clauses)?;
                self.scope_expression(usage, element)?;
            }
            Expression::DictComprehension {
                key,
                value,
                clauses,
            } => {
                self.scope_comprehension(usage, clauses)?;
                self.scope_expression(usage, key)?;
                self.scope_expression(usage, value)?;
            }
            Expression::Index { target, index } => {
                self.scope_expression(usage, target)?;
                self.scope_expression(usage, index)?;
            }
            Expression::GetAttribute { target, .. } => {
                self.scope_expression(usage, target)?;
            }
            Expression::Slice {
                target,
                start,
                stop,
                step,
            } => {
                self.scope_expression(usage, target)?;
                for bound in [start, stop, step].into_iter().flatten() {
                    self.scope_expression(usage, bound)?;
                }
            }
            Expression::Len(value) | Expression::Not(value) | Expression::Negate(value) => {
                self.scope_expression(usage, value)?;
            }
            Expression::NativeCall { arguments, .. } => {
                for argument in arguments {
                    self.scope_expression(usage, &argument.value)?;
                }
            }
            Expression::Print { arguments } => {
                for argument in arguments {
                    self.scope_expression(usage, &argument.value)?;
                }
            }
            Expression::Call { target, arguments } => {
                self.scope_expression(usage, target)?;
                for argument in arguments {
                    self.scope_expression(usage, &argument.value)?;
                }
            }
            Expression::Conditional {
                value,
                condition,
                fallback,
            } => {
                self.scope_expression(usage, condition)?;
                self.scope_expression(usage, value)?;
                self.scope_expression(usage, fallback)?;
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
                self.scope_expression(usage, left)?;
                self.scope_expression(usage, right)?;
            }
            Expression::Contains {
                item, container, ..
            } => {
                self.scope_expression(usage, item)?;
                self.scope_expression(usage, container)?;
            }
            Expression::None
            | Expression::Bool(_)
            | Expression::Integer(_)
            | Expression::Float(_)
            | Expression::String(_) => {}
        }
        Ok(())
    }

    fn scope_comprehension(
        &mut self,
        usage: &mut ScopeUse,
        clauses: &[ComprehensionClause],
    ) -> Result<(), Error> {
        for clause in clauses {
            self.scope_expression(usage, &clause.iterable)?;
            for condition in &clause.conditions {
                self.scope_expression(usage, condition)?;
            }
        }
        Ok(())
    }

    fn validate_declaration_order(
        &mut self,
        statements: &[Statement],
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

    fn validate_declaration_statements(
        &mut self,
        statements: &[Statement],
        parameters: &[String],
        usage: &mut ScopeUse,
    ) -> Result<(), Error> {
        for statement in statements {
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
                StatementKind::Assignment { target, value } => {
                    self.scope_expression(usage, value)?;
                    self.scope_target(usage, target)?;
                }
                StatementKind::ChainAssignment { targets, value } => {
                    self.scope_expression(usage, value)?;
                    for target in targets {
                        self.scope_target(usage, target)?;
                    }
                }
                StatementKind::AugmentedAssignment { target, value, .. } => {
                    if let Expression::Name(name) = target {
                        self.scope_write(usage, name)?;
                    } else {
                        self.scope_expression(usage, target)?;
                    }
                    self.scope_expression(usage, value)?;
                }
                StatementKind::IndexAssignment {
                    target,
                    index,
                    value,
                } => {
                    self.scope_expression(usage, target)?;
                    self.scope_expression(usage, index)?;
                    self.scope_expression(usage, value)?;
                }
                StatementKind::Print(arguments) => {
                    for argument in arguments {
                        self.scope_expression(usage, &argument.value)?;
                    }
                }
                StatementKind::Expression(value)
                | StatementKind::Return(Some(value))
                | StatementKind::Raise(Some(value)) => self.scope_expression(usage, value)?,
                StatementKind::AttributeAssignment { target, value, .. } => {
                    self.scope_expression(usage, target)?;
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
                    self.scope_read(usage, annotation)?;
                    self.scope_expression(usage, value)?;
                    self.scope_write(usage, name)?;
                }
                StatementKind::Schema { name, fields } => {
                    for field in fields {
                        if let Some(annotation) = &field.annotation {
                            self.scope_read(usage, annotation)?;
                        }
                    }
                    self.scope_write(usage, name)?;
                }
                StatementKind::Function {
                    name,
                    parameters: function_parameters,
                    decorators,
                    return_annotation,
                    body,
                    ..
                } => {
                    for decorator in decorators {
                        self.scope_expression(usage, decorator)?;
                    }
                    for parameter in &function_parameters.ordinary {
                        if let Some(annotation) = &parameter.annotation {
                            self.scope_read(usage, annotation)?;
                        }
                        if let Some(default) = &parameter.default {
                            self.scope_expression(usage, default)?;
                        }
                    }
                    for parameter in [&function_parameters.varargs, &function_parameters.kwargs]
                        .into_iter()
                        .flatten()
                    {
                        if let Some(annotation) = &parameter.annotation {
                            self.scope_read(usage, annotation)?;
                        }
                    }
                    if let Some(annotation) = return_annotation {
                        self.scope_read(usage, annotation)?;
                    }
                    self.scope_write(usage, name)?;
                    if self.session.exec_mode && !self.in_function {
                        let mut function_usage = ScopeUse::default();
                        self.validate_declaration_statements(body, &[], &mut function_usage)?;
                        for loaded in function_usage.loaded {
                            self.scope_read(usage, &loaded)?;
                        }
                    }
                }
                StatementKind::Scope { global, names } => {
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
                            usage.globals.push(name.clone());
                        } else {
                            usage.nonlocals.push(name.clone());
                        }
                    }
                }
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for (test, body) in branches {
                        self.scope_expression(usage, test)?;
                        self.validate_declaration_statements(body, parameters, usage)?;
                    }
                    self.validate_declaration_statements(else_body, parameters, usage)?;
                }
                StatementKind::While {
                    test,
                    body,
                    else_body,
                } => {
                    self.scope_expression(usage, test)?;
                    self.validate_declaration_statements(body, parameters, usage)?;
                    self.validate_declaration_statements(else_body, parameters, usage)?;
                }
                StatementKind::For {
                    target,
                    iterable,
                    body,
                    else_body,
                } => {
                    self.scope_expression(usage, iterable)?;
                    self.scope_target(usage, target)?;
                    self.validate_declaration_statements(body, parameters, usage)?;
                    self.validate_declaration_statements(else_body, parameters, usage)?;
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    self.validate_declaration_statements(body, parameters, usage)?;
                    for handler in handlers {
                        if let Some(name) = &handler.binding {
                            self.scope_write(usage, name)?;
                        }
                        self.validate_declaration_statements(&handler.body, parameters, usage)?;
                    }
                    self.validate_declaration_statements(else_body, parameters, usage)?;
                    self.validate_declaration_statements(finally_body, parameters, usage)?;
                }
                StatementKind::Return(None)
                | StatementKind::Raise(None)
                | StatementKind::Break
                | StatementKind::Continue
                | StatementKind::Pass => {}
            }
        }
        Ok(())
    }

    fn predeclare_declarations(&mut self, statements: &[Statement]) -> Result<(), Error> {
        for statement in statements {
            match &statement.kind {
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
                            self.global_declarations.push(name.clone());
                        } else {
                            self.nonlocal_declarations.push(name.clone());
                        }
                    }
                }
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for (_, body) in branches {
                        self.predeclare_declarations(body)?;
                    }
                    self.predeclare_declarations(else_body)?;
                }
                StatementKind::While {
                    body, else_body, ..
                }
                | StatementKind::For {
                    body, else_body, ..
                } => {
                    self.predeclare_declarations(body)?;
                    self.predeclare_declarations(else_body)?;
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    self.predeclare_declarations(body)?;
                    for handler in handlers {
                        self.predeclare_declarations(&handler.body)?;
                    }
                    self.predeclare_declarations(else_body)?;
                    self.predeclare_declarations(finally_body)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn predeclare_root_globals(&mut self, statements: &[Statement]) -> Result<(), Error> {
        for statement in statements {
            match &statement.kind {
                StatementKind::Scope {
                    global: true,
                    names,
                } => {
                    for name in names {
                        self.declare_variable(name)?;
                    }
                }
                StatementKind::Function { body, .. } => self.predeclare_root_globals(body)?,
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for (_, body) in branches {
                        self.predeclare_root_globals(body)?;
                    }
                    self.predeclare_root_globals(else_body)?;
                }
                StatementKind::While {
                    body, else_body, ..
                }
                | StatementKind::For {
                    body, else_body, ..
                } => {
                    self.predeclare_root_globals(body)?;
                    self.predeclare_root_globals(else_body)?;
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    self.predeclare_root_globals(body)?;
                    for handler in handlers {
                        self.predeclare_root_globals(&handler.body)?;
                    }
                    self.predeclare_root_globals(else_body)?;
                    self.predeclare_root_globals(finally_body)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn predeclare_statements(&mut self, statements: &[Statement]) -> Result<(), Error> {
        for statement in statements {
            match &statement.kind {
                StatementKind::ImportAddon(bindings) => {
                    for (_, local) in bindings {
                        self.declare_variable(local)?;
                    }
                }
                StatementKind::ImportModule { local, .. } => {
                    self.declare_variable(local)?;
                }
                StatementKind::ImportFrom { bindings, .. } => {
                    for (_, local) in bindings {
                        self.declare_variable(local)?;
                    }
                }
                StatementKind::Assignment { target, .. } => self.predeclare_target(target)?,
                StatementKind::ChainAssignment { targets, .. } => {
                    for target in targets {
                        self.predeclare_target(target)?;
                    }
                }
                StatementKind::Function { name, .. } | StatementKind::Schema { name, .. } => {
                    self.declare_variable(name)?;
                }
                StatementKind::AnnotatedAssignment { name, .. } => self.declare_variable(name)?,
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for (_, body) in branches {
                        self.predeclare_statements(body)?;
                    }
                    self.predeclare_statements(else_body)?;
                }
                StatementKind::While {
                    body, else_body, ..
                } => {
                    self.predeclare_statements(body)?;
                    self.predeclare_statements(else_body)?;
                }
                StatementKind::For {
                    target,
                    body,
                    else_body,
                    ..
                } => {
                    self.predeclare_target(target)?;
                    self.predeclare_statements(body)?;
                    self.predeclare_statements(else_body)?;
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    self.predeclare_statements(body)?;
                    for handler in handlers {
                        if let Some(name) = &handler.binding {
                            self.declare_variable(name)?;
                        }
                        self.predeclare_statements(&handler.body)?;
                    }
                    self.predeclare_statements(else_body)?;
                    self.predeclare_statements(finally_body)?;
                }
                StatementKind::AugmentedAssignment {
                    target: Expression::Name(name),
                    ..
                } => self.declare_variable(name)?,
                StatementKind::IndexAssignment { .. }
                | StatementKind::AttributeAssignment { .. }
                | StatementKind::AugmentedAssignment { .. }
                | StatementKind::Pass
                | StatementKind::Scope { .. }
                | StatementKind::Print(_)
                | StatementKind::Expression(_)
                | StatementKind::Return(_)
                | StatementKind::Raise(_)
                | StatementKind::Break
                | StatementKind::Continue => {}
            }
        }
        Ok(())
    }

    fn comprehension_variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        let scope = self
            .comprehension_scopes
            .last()
            .ok_or_else(|| Error::internal("comprehension scope is missing"))?;
        for (candidate, register) in &scope.variables {
            self.session.work(1)?;
            if candidate == name {
                return Ok(Some(*register));
            }
        }
        Ok(None)
    }

    fn define_comprehension_variable(&mut self, name: &str) -> Result<u32, Error> {
        let register = self.temporary()?;
        self.session
            .allocate_temporary(size_of::<(String, u32)>() as u64 + name.len() as u64)?;
        let scope = self
            .comprehension_scopes
            .last_mut()
            .ok_or_else(|| Error::internal("comprehension scope is missing"))?;
        scope
            .variables
            .try_reserve(1)
            .map_err(|_| Error::internal("comprehension variable allocation failed"))?;
        scope.variables.push((name.to_owned(), register));
        Ok(register)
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

    fn parse_float_constant(&mut self, text: &str) -> Result<u64, Error> {
        let mut job = FloatParseJob::new(text, self.session)?;
        loop {
            match job.step_with(self.session) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(bits)) => return Ok(bits),
                Err(error) => {
                    job.abort(self.session)?;
                    if error.kind == ErrorKind::ResourceExhausted {
                        return Err(Error::compile_resource(
                            error.resource.unwrap_or(ResourceKind::LiveHeapBytes),
                            "float literal resource limit exceeded",
                        ));
                    }
                    return Err(error);
                }
            }
        }
    }

    fn addon_name_constant(&mut self, name: &str) -> Result<u32, Error> {
        self.session.work(1)?;
        let handle = self.session.allocate_string(name.len())?;
        for &byte in name.as_bytes() {
            self.session.work(1)?;
            self.session.string_mut(handle)?.bytes.push(byte);
        }
        self.session.string_mut(handle)?.codepoints = name.chars().count() as u64;
        self.session.work(1)?;
        let constant = self.code.constants.len() as u32;
        self.code.constants.push(Value::String(handle));
        Ok(constant)
    }

    fn read_hex_escape(
        &mut self,
        inner: &[u8],
        position: &mut usize,
        digits: usize,
    ) -> Result<u32, Error> {
        let mut value = 0_u32;
        for _ in 0..digits {
            let byte = *inner
                .get(*position)
                .ok_or_else(|| Error::syntax("incomplete hexadecimal string escape"))?;
            let digit = (byte as char)
                .to_digit(16)
                .ok_or_else(|| Error::syntax("invalid hexadecimal string escape"))?;
            self.session.work(1)?;
            value = value * 16 + digit;
            *position += 1;
        }
        Ok(value)
    }

    fn write_string_codepoint(&mut self, handle: Handle, codepoint: u32) -> Result<(), Error> {
        let character = char::from_u32(codepoint)
            .ok_or_else(|| Error::syntax("string escape is not a Unicode scalar value"))?;
        let mut encoded = [0_u8; 4];
        let text = character.encode_utf8(&mut encoded);
        self.session
            .string_mut(handle)?
            .bytes
            .extend_from_slice(text.as_bytes());
        Ok(())
    }

    fn parse_string_constant(&mut self, text: &str) -> Result<Handle, Error> {
        let bytes = text.as_bytes();
        let quote = *bytes
            .first()
            .ok_or_else(|| Error::syntax("invalid string literal"))?;
        let delimiter = if bytes.len() >= 6
            && bytes.get(1) == Some(&quote)
            && bytes.get(2) == Some(&quote)
            && bytes.get(bytes.len() - 2) == Some(&quote)
            && bytes.get(bytes.len() - 3) == Some(&quote)
        {
            3
        } else {
            1
        };
        let inner = bytes
            .get(delimiter..bytes.len() - delimiter)
            .ok_or_else(|| Error::syntax("invalid string literal"))?;
        self.parse_string_inner(inner, delimiter)
    }

    fn parse_string_inner(&mut self, inner: &[u8], delimiter: usize) -> Result<Handle, Error> {
        self.session.work(1)?;
        let handle = self.session.allocate_string(inner.len())?;
        let generated = (|| {
            let mut position = 0;
            let mut codepoints = 0_u64;
            while position < inner.len() {
                let mut already_written = false;
                let codepoint = if inner[position] == b'\\' {
                    self.session.work(1)?;
                    position += 1;
                    let escaped = *inner
                        .get(position)
                        .ok_or_else(|| Error::syntax("unterminated string escape"))?;
                    self.session.work(1)?;
                    position += 1;
                    match escaped {
                        b'\n' => None,
                        b'\r' => {
                            if inner.get(position) == Some(&b'\n') {
                                self.session.work(1)?;
                                position += 1;
                            }
                            None
                        }
                        b'a' => Some(0x07),
                        b'b' => Some(0x08),
                        b'f' => Some(0x0c),
                        b'v' => Some(0x0b),
                        b'n' => Some(0x0a),
                        b'r' => Some(0x0d),
                        b't' => Some(0x09),
                        b'\\' => Some(0x5c),
                        b'\'' => Some(0x27),
                        b'"' => Some(0x22),
                        b'x' => Some(self.read_hex_escape(inner, &mut position, 2)?),
                        b'u' => Some(self.read_hex_escape(inner, &mut position, 4)?),
                        b'U' => Some(self.read_hex_escape(inner, &mut position, 8)?),
                        b'0'..=b'7' => {
                            let mut value = u32::from(escaped - b'0');
                            let mut digits = 1;
                            while digits < 3
                                && let Some(byte @ b'0'..=b'7') = inner.get(position)
                            {
                                self.session.work(1)?;
                                value = value * 8 + u32::from(*byte - b'0');
                                position += 1;
                                digits += 1;
                            }
                            Some(value)
                        }
                        _ => return Err(Error::syntax("unsupported string escape")),
                    }
                } else if delimiter == 3 && matches!(inner[position], b'\r' | b'\n') {
                    let newline = inner[position];
                    self.session.work(1)?;
                    position += 1;
                    if newline == b'\r' && inner.get(position) == Some(&b'\n') {
                        self.session.work(1)?;
                        position += 1;
                    }
                    Some(0x0a)
                } else {
                    let (codepoint, width) = decode_codepoint(inner, position)
                        .ok_or_else(|| Error::syntax("invalid UTF-8 in string literal"))?;
                    self.session.work(width as u64)?;
                    self.session
                        .string_mut(handle)?
                        .bytes
                        .extend_from_slice(&inner[position..position + width]);
                    position += width;
                    already_written = true;
                    Some(codepoint)
                };
                let Some(codepoint) = codepoint else {
                    continue;
                };
                if !already_written {
                    self.write_string_codepoint(handle, codepoint)?;
                }
                codepoints = codepoints
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("text length overflow"))?;
                self.session.check_text_codepoints(codepoints)?;
            }
            self.session.string_mut(handle)?.codepoints = codepoints;
            Ok(())
        })();
        if let Err(error) = generated {
            self.session.meter.release(handle)?;
            if error.kind == ErrorKind::ResourceExhausted
                && error.resource == Some(ResourceKind::TextCodepoints)
            {
                return Err(Error::compile_resource(
                    ResourceKind::TextCodepoints,
                    "string literal size limit exceeded",
                ));
            }
            return Err(error);
        }
        Ok(handle)
    }

    fn raw_text_constant(&mut self, text: &str) -> Result<Handle, Error> {
        self.session.work(1)?;
        let handle = self.session.allocate_string(text.len())?;
        let generated = (|| {
            let mut codepoints = 0_u64;
            for character in text.chars() {
                self.session.work(character.len_utf8() as u64)?;
                self.session
                    .string_mut(handle)?
                    .bytes
                    .extend_from_slice(character.encode_utf8(&mut [0_u8; 4]).as_bytes());
                codepoints += 1;
                self.session.check_text_codepoints(codepoints)?;
            }
            self.session.string_mut(handle)?.codepoints = codepoints;
            Ok(())
        })();
        if let Err(error) = generated {
            self.session.meter.release(handle)?;
            return Err(error);
        }
        Ok(handle)
    }

    fn scalar(&mut self, value: Value) -> Result<u32, Error> {
        self.session.work(1)?;
        let constant = self.code.constants.len() as u32;
        self.code.constants.push(value);
        let dst = self.temporary()?;
        self.emit(Instruction::LoadConst { dst, constant })?;
        Ok(dst)
    }

    fn native_arguments(&mut self, arguments: &[Expression]) -> Result<(u32, u32), Error> {
        let mut registers = Vec::new();
        for argument in arguments {
            registers.push(self.expression(argument)?);
            self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
        }
        let start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("native argument index overflow"))?;
        for register in registers {
            self.session.work(1)?;
            self.code.native_arguments.push(register);
        }
        let len = u32::try_from(arguments.len())
            .map_err(|_| Error::internal("native argument count overflow"))?;
        Ok((start, len))
    }

    fn closed_native_arguments(
        &mut self,
        arguments: &[Argument],
        signature: &[&str],
        empty_is_zero_slots: bool,
        single_positional_slot: Option<usize>,
    ) -> Result<(u32, u32, bool), Error> {
        let mut evaluated = Vec::new();
        for argument in arguments {
            evaluated.push(self.expression(&argument.value)?);
            self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
        }
        let slot_count = if empty_is_zero_slots && arguments.is_empty() {
            0
        } else {
            signature.len()
        };
        let mut slots = vec![NATIVE_MISSING_ARGUMENT; slot_count];
        let mut valid = true;
        let mut next_positional = 0;
        for (register, argument) in evaluated.into_iter().zip(arguments) {
            let slot = match &argument.kind {
                ArgumentKind::Positional => {
                    let slot = if arguments.len() == 1 {
                        single_positional_slot.unwrap_or(next_positional)
                    } else {
                        next_positional
                    };
                    next_positional += 1;
                    (slot < slot_count).then_some(slot)
                }
                ArgumentKind::Keyword(name) => {
                    let mut found = None;
                    for (index, candidate) in signature.iter().enumerate() {
                        self.session.work(1)?;
                        if candidate == name {
                            found = Some(index);
                        }
                    }
                    found
                }
                ArgumentKind::ExpandSequence | ArgumentKind::ExpandMapping => {
                    valid = false;
                    continue;
                }
            };
            let Some(slot) = slot else {
                valid = false;
                continue;
            };
            if slots[slot] != NATIVE_MISSING_ARGUMENT {
                valid = false;
            } else {
                slots[slot] = register;
            }
        }
        let start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("native argument index overflow"))?;
        for register in slots {
            self.session.work(1)?;
            self.code.native_arguments.push(register);
        }
        let len = u32::try_from(slot_count)
            .map_err(|_| Error::internal("native argument count overflow"))?;
        Ok((start, len, valid))
    }

    fn dict_arguments(&mut self, arguments: &[Argument]) -> Result<(u32, u32, bool), Error> {
        let mut evaluated = Vec::new();
        for argument in arguments {
            evaluated.push(self.expression(&argument.value)?);
            self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
        }
        let mut source = NATIVE_MISSING_ARGUMENT;
        let mut source_seen = false;
        let mut valid = true;
        let mut keyword_pairs = Vec::new();
        for (argument, value_register) in arguments.iter().zip(evaluated) {
            match &argument.kind {
                ArgumentKind::Positional => {
                    if source_seen {
                        valid = false;
                    } else {
                        source_seen = true;
                        source = value_register;
                    }
                }
                ArgumentKind::Keyword(name) => {
                    let key = self.text_operand(name)?;
                    keyword_pairs.push(key);
                    keyword_pairs.push(value_register);
                }
                ArgumentKind::ExpandSequence | ArgumentKind::ExpandMapping => {
                    valid = false;
                }
            }
        }
        let mut slots = Vec::with_capacity(1 + keyword_pairs.len());
        slots.push(source);
        slots.extend(keyword_pairs);
        let start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("native argument index overflow"))?;
        let len = u32::try_from(slots.len())
            .map_err(|_| Error::internal("native argument count overflow"))?;
        for register in slots {
            self.session.work(1)?;
            self.code.native_arguments.push(register);
        }
        Ok((start, len, valid))
    }

    fn print_expression(&mut self, arguments: &[Argument]) -> Result<u32, Error> {
        let (operands_start, operands_len) = self.call_arguments(arguments)?;
        let dst = self.temporary()?;
        let continuation = self.ordinary_continuation(dst)?;
        self.emit(Instruction::Print {
            continuation,
            operands_start,
            operands_len,
        })?;
        Ok(dst)
    }

    fn call_keyword(&mut self, name: &str) -> Result<u32, Error> {
        for (index, candidate) in self.code.call_keywords.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return Ok(index as u32);
            }
        }
        let index = self.code.call_keywords.len() as u32;
        self.code.call_keywords.push(name.to_owned());
        let receipt = self
            .session
            .allocate_persistent(KEYWORD_SLOT_BYTES + name.len() as u64)?;
        self.receipts.push(receipt);
        Ok(index)
    }

    fn contract_operand(&mut self, annotation: &str) -> Result<ContractOperand, Error> {
        if annotation
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit)
        {
            let register = self.scalar(Value::None)?;
            return Ok(ContractOperand {
                tag: None,
                register,
                label: None,
            });
        }
        if let Some(tag) = ContractTag::from_name(annotation) {
            return Ok(ContractOperand {
                tag: Some(tag),
                register: u32::MAX,
                label: None,
            });
        }
        let label = self.session.intern_diagnostic_label(annotation)?;
        let register = self.expression(&Expression::Name(annotation.to_owned()))?;
        Ok(ContractOperand {
            tag: None,
            register,
            label: Some(label),
        })
    }

    fn omitted_contract() -> ContractOperand {
        ContractOperand {
            tag: None,
            register: u32::MAX,
            label: None,
        }
    }

    fn text_operand(&mut self, text: &str) -> Result<u32, Error> {
        let handle = self.parse_string_constant(&format!("\"{text}\""))?;
        self.scalar(Value::String(handle))
    }

    fn call_arguments(&mut self, arguments: &[Argument]) -> Result<(u32, u32), Error> {
        let mut operands = Vec::new();
        for argument in arguments {
            let register = self.expression(&argument.value)?;
            let kind = match &argument.kind {
                ArgumentKind::Keyword(name) => {
                    let handle = self.parse_string_constant(&format!("\"{name}\""))?;
                    let key = self.scalar(Value::String(handle))?;
                    CallArgumentKind::Keyword {
                        name: self.call_keyword(name)?,
                        key,
                    }
                }
                ArgumentKind::Positional => CallArgumentKind::Positional,
                ArgumentKind::ExpandSequence => CallArgumentKind::ExpandSequence,
                ArgumentKind::ExpandMapping => CallArgumentKind::ExpandMapping,
            };
            self.session.allocate_temporary(CALL_OPERAND_BYTES)?;
            operands.push(CallOperand { register, kind });
        }
        let start = u32::try_from(self.code.call_operands.len())
            .map_err(|_| Error::internal("call operand index overflow"))?;
        self.code.call_operands.extend(operands);
        let len = u32::try_from(arguments.len())
            .map_err(|_| Error::internal("call argument count overflow"))?;
        Ok((start, len))
    }

    fn optional_expression(&mut self, value: &Option<Box<Expression>>) -> Result<u32, Error> {
        match value {
            Some(value) => self.expression(value),
            None => self.scalar(Value::None),
        }
    }

    fn comprehension(
        &mut self,
        clauses: &[ComprehensionClause],
        body: ComprehensionBody<'_>,
    ) -> Result<u32, Error> {
        let first = clauses
            .first()
            .ok_or_else(|| Error::internal("comprehension has no clauses"))?;
        let first_source = self.expression(&first.iterable)?;
        let result = self.temporary()?;
        match body {
            ComprehensionBody::List(_) => {
                self.emit(Instruction::BuildSequence {
                    dst: result,
                    kind: SequenceKind::List,
                    elements_start: 0,
                    elements_len: 0,
                })?;
            }
            ComprehensionBody::Dict(_, _) => {
                self.emit(Instruction::BuildDict {
                    dst: result,
                    entries_start: 0,
                    entries_len: 0,
                })?;
            }
        }
        self.session
            .allocate_temporary(size_of::<ComprehensionScope>() as u64)?;
        self.comprehension_scopes
            .try_reserve(1)
            .map_err(|_| Error::internal("comprehension scope allocation failed"))?;
        self.comprehension_scopes
            .push(ComprehensionScope::default());
        let generated = (|| {
            let mut loops = Vec::new();
            for (index, clause) in clauses.iter().enumerate() {
                let source = if index == 0 {
                    first_source
                } else {
                    self.expression(&clause.iterable)?
                };
                let iterator = self.code.iterator_count;
                self.code.iterator_count = self
                    .code
                    .iterator_count
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("iterator index overflow"))?;
                self.emit(Instruction::IterReset { iterator })?;
                let start = self.current_target()?;
                let destination = match &clause.target {
                    Target::Name(name) => match self.comprehension_variable(name)? {
                        Some(register) => register,
                        None => self.define_comprehension_variable(name)?,
                    },
                    Target::Tuple(_) => self.temporary()?,
                };
                let next = self.emit(Instruction::IterNext {
                    iterator,
                    source,
                    continuation: CallContinuation {
                        on_value: ValueRoute {
                            destination,
                            next: 0,
                        },
                        on_vacuum: VacuumAction::Branch { next: 0 },
                    },
                })?;
                let item_target = self.current_target()?;
                self.patch_iter_value(next, item_target)?;
                if matches!(clause.target, Target::Tuple(_)) {
                    self.bind_comprehension_target(&clause.target, destination)?;
                }
                let mut condition_jumps = Vec::new();
                for condition in &clause.conditions {
                    let src = self.expression(condition)?;
                    self.session.allocate_temporary(4)?;
                    condition_jumps
                        .try_reserve(1)
                        .map_err(|_| Error::internal("condition jump allocation failed"))?;
                    condition_jumps.push(self.emit(Instruction::JumpIfFalse { src, target: 0 })?);
                }
                self.session
                    .allocate_temporary(size_of::<ComprehensionLoop>() as u64)?;
                loops
                    .try_reserve(1)
                    .map_err(|_| Error::internal("comprehension loop allocation failed"))?;
                loops.push(ComprehensionLoop {
                    iterator,
                    start,
                    next,
                    condition_jumps,
                });
            }
            match body {
                ComprehensionBody::List(element) => {
                    let value = self.expression(element)?;
                    self.emit(Instruction::ListAppend {
                        target: result,
                        value,
                    })?;
                }
                ComprehensionBody::Dict(key, value) => {
                    let key = self.expression(key)?;
                    let value = self.expression(value)?;
                    self.emit(Instruction::SetIndex {
                        target: result,
                        index: key,
                        value,
                    })?;
                }
            }
            for context in loops.iter().rev() {
                self.emit(Instruction::Jump {
                    target: context.start,
                })?;
                let normal_exit = self.current_target()?;
                self.patch_iter_no_value(context.next, normal_exit)?;
                for jump in context.condition_jumps.iter().copied() {
                    self.patch_jump(jump, context.start)?;
                }
                self.emit(Instruction::IterDrop {
                    iterator: context.iterator,
                })?;
            }
            Ok(result)
        })();
        self.comprehension_scopes
            .pop()
            .ok_or_else(|| Error::internal("comprehension scope is missing"))?;
        generated
    }

    fn convert_value(&mut self, source: u32, conversion: Conversion) -> Result<u32, Error> {
        self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
        let arguments_start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("f-string argument index overflow"))?;
        self.session.work(1)?;
        self.code.native_arguments.push(source);
        let dst = self.temporary()?;
        let continuation = self.ordinary_continuation(dst)?;
        let function = match conversion {
            Conversion::Default | Conversion::Str => NativeFunction::Str,
            Conversion::Repr => NativeFunction::Repr,
            Conversion::Ascii => NativeFunction::Ascii,
        };
        self.emit(Instruction::NativeCall {
            continuation,
            function,
            arguments_start,
            arguments_len: 1,
            arguments_valid: true,
            diagnostic_label: None,
        })?;
        Ok(dst)
    }

    fn format_value(&mut self, value: u32, spec: u32) -> Result<u32, Error> {
        self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES * 2)?;
        let arguments_start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("format argument index overflow"))?;
        self.session.work(1)?;
        self.code.native_arguments.push(value);
        self.session.work(1)?;
        self.code.native_arguments.push(spec);
        let dst = self.temporary()?;
        let continuation = self.ordinary_continuation(dst)?;
        self.emit(Instruction::NativeCall {
            continuation,
            function: NativeFunction::Format,
            arguments_start,
            arguments_len: 2,
            arguments_valid: true,
            diagnostic_label: None,
        })?;
        Ok(dst)
    }

    fn append_fstring_part(&mut self, output: Option<u32>, value: u32) -> Result<u32, Error> {
        if let Some(left) = output {
            let dst = self.temporary()?;
            self.emit(Instruction::Add {
                dst,
                left,
                right: value,
            })?;
            Ok(dst)
        } else {
            Ok(value)
        }
    }

    fn fstring(&mut self, parts: &[FStringPart], raw_text: bool) -> Result<u32, Error> {
        let mut output = None;
        for part in parts {
            match part {
                FStringPart::Text(text) => {
                    let handle = if raw_text {
                        self.raw_text_constant(text)?
                    } else {
                        self.parse_string_inner(text.as_bytes(), 3)?
                    };
                    let value = self.scalar(Value::String(handle))?;
                    output = Some(self.append_fstring_part(output, value)?);
                }
                FStringPart::Expression(part) => {
                    if let Some(debug) = &part.debug {
                        let handle = self.raw_text_constant(debug)?;
                        let debug = self.scalar(Value::String(handle))?;
                        output = Some(self.append_fstring_part(output, debug)?);
                    }
                    let value = self.expression(&part.value)?;
                    let spec = part
                        .spec
                        .as_ref()
                        .map(|parts| self.fstring(parts, true))
                        .transpose()?;
                    let value = if part.conversion == Conversion::Default && spec.is_some() {
                        value
                    } else {
                        self.convert_value(value, part.conversion)?
                    };
                    let value = if let Some(spec) = spec {
                        self.format_value(value, spec)?
                    } else {
                        value
                    };
                    output = Some(self.append_fstring_part(output, value)?);
                }
            }
        }
        match output {
            Some(output) => Ok(output),
            None => {
                let empty = self.raw_text_constant("")?;
                self.scalar(Value::String(empty))
            }
        }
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
            Expression::Float(text) => {
                let bits = self.parse_float_constant(text)?;
                self.scalar(Value::Float(bits))
            }
            Expression::String(text) => {
                let handle = self.parse_string_constant(text)?;
                let constant = self.code.constants.len() as u32;
                self.code.constants.push(Value::String(handle));
                let dst = self.temporary()?;
                self.emit(Instruction::LoadConst { dst, constant })?;
                Ok(dst)
            }
            Expression::FString(parts) => self.fstring(parts, false),
            Expression::Name(name) => {
                if let Some(register) = self.variable(name)? {
                    if self.in_function && self.code_variable(name)? == Some(register) {
                        let dst = self.temporary()?;
                        self.emit(Instruction::LoadCell {
                            dst,
                            cell: register,
                        })?;
                        return Ok(dst);
                    }
                    return Ok(register);
                }
                if !self.declared_global(name)
                    && (self.declared_nonlocal(name)
                        || self.outer_binding(name)? == OuterBinding::Local)
                {
                    let cell = self.capture(name)?;
                    let dst = self.temporary()?;
                    self.emit(Instruction::LoadCell { dst, cell })?;
                    return Ok(dst);
                }
                if let Some(source) = self.global_variable(name)? {
                    let dst = self.temporary()?;
                    self.emit(Instruction::LoadGlobal { dst, source })?;
                    return Ok(dst);
                }
                let name = self.call_keyword(name)?;
                let dst = self.temporary()?;
                self.emit(Instruction::LoadName { dst, name })?;
                Ok(dst)
            }
            Expression::Not(value) => {
                let src = self.expression(value)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Not { dst, src })?;
                Ok(dst)
            }
            Expression::Sequence { kind, elements } => {
                let (elements_start, elements_len) = self.native_arguments(elements)?;
                let dst = self.temporary()?;
                self.emit(Instruction::BuildSequence {
                    dst,
                    kind: *kind,
                    elements_start,
                    elements_len,
                })?;
                Ok(dst)
            }
            Expression::Dict { entries } => {
                let mut registers = Vec::new();
                for (key, value) in entries {
                    registers.push(self.expression(key)?);
                    self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
                    registers.push(self.expression(value)?);
                    self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
                }
                let start = u32::try_from(self.code.native_arguments.len())
                    .map_err(|_| Error::internal("dict operand index overflow"))?;
                for register in registers {
                    self.session.work(1)?;
                    self.code.native_arguments.push(register);
                }
                let pairs = u32::try_from(entries.len())
                    .map_err(|_| Error::internal("dict entry count overflow"))?;
                let dst = self.temporary()?;
                self.emit(Instruction::BuildDict {
                    dst,
                    entries_start: start,
                    entries_len: pairs,
                })?;
                Ok(dst)
            }
            Expression::ListComprehension { element, clauses } => {
                self.comprehension(clauses, ComprehensionBody::List(element))
            }
            Expression::DictComprehension {
                key,
                value,
                clauses,
            } => self.comprehension(clauses, ComprehensionBody::Dict(key, value)),
            Expression::Index { target, index } => {
                let target = self.expression(target)?;
                let index = self.expression(index)?;
                let dst = self.temporary()?;
                self.emit(Instruction::GetIndex { dst, target, index })?;
                Ok(dst)
            }
            Expression::GetAttribute { target, name } => {
                let diagnostic_label = self.expression_label(target)?;
                let target = self.expression(target)?;
                let attribute = self.call_keyword(name)?;
                let dst = self.temporary()?;
                self.emit(Instruction::GetAttribute {
                    dst,
                    target,
                    attribute,
                    diagnostic_label,
                })?;
                Ok(dst)
            }
            Expression::Slice {
                target,
                start,
                stop,
                step,
            } => {
                let target = self.expression(target)?;
                let start = self.optional_expression(start)?;
                let stop = self.optional_expression(stop)?;
                let step = self.optional_expression(step)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Slice {
                    dst,
                    target,
                    start,
                    stop,
                    step,
                })?;
                Ok(dst)
            }
            Expression::Len(value) => {
                let src = self.expression(value)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Len { dst, src })?;
                Ok(dst)
            }
            Expression::NativeCall { name, arguments } => {
                let function = match name.as_str() {
                    "input" => NativeFunction::Input,
                    "VM" => NativeFunction::Vm,
                    "VFS" => NativeFunction::Vfs,
                    "read_file" => NativeFunction::ReadFile,
                    "path_exists" => NativeFunction::PathExists,
                    "write_file" => NativeFunction::WriteFile,
                    "delete_file" => NativeFunction::DeleteFile,
                    "make_dir" => NativeFunction::MakeDir,
                    "list_dir" => NativeFunction::ListDir,
                    "rename_file" => NativeFunction::RenameFile,
                    "copy_file" => NativeFunction::CopyFile,
                    "delete_dir" => NativeFunction::DeleteDir,
                    "rename_dir" => NativeFunction::RenameDir,
                    "copy_dir" => NativeFunction::CopyDir,
                    "int" => NativeFunction::Int,
                    "float" => NativeFunction::Float,
                    "bool" => NativeFunction::Bool,
                    "str" => NativeFunction::Str,
                    "repr" => NativeFunction::Repr,
                    "range" => NativeFunction::Range,
                    "list" => NativeFunction::List,
                    "tuple" => NativeFunction::Tuple,
                    "dict" => NativeFunction::Dict,
                    "wrap" => NativeFunction::Wrap,
                    "unwrap" => NativeFunction::Unwrap,
                    _ => return Err(Error::name("unknown native function")),
                };
                let diagnostic_label = if function == NativeFunction::Wrap {
                    match arguments.first() {
                        Some(schema) => self.expression_label(&schema.value)?,
                        None => None,
                    }
                } else {
                    None
                };
                let (arguments_start, arguments_len, arguments_valid) = if function
                    == NativeFunction::Dict
                {
                    self.dict_arguments(arguments)?
                } else {
                    let (signature, empty_is_zero_slots) = native_function_signature(function);
                    let single_positional_slot = (function == NativeFunction::Range).then_some(1);
                    self.closed_native_arguments(
                        arguments,
                        signature,
                        empty_is_zero_slots,
                        single_positional_slot,
                    )?
                };
                let dst = self.temporary()?;
                let continuation = self.ordinary_continuation(dst)?;
                self.emit(Instruction::NativeCall {
                    continuation,
                    function,
                    arguments_start,
                    arguments_len,
                    arguments_valid,
                    diagnostic_label,
                })?;
                Ok(dst)
            }
            Expression::Print { arguments } => self.print_expression(arguments),
            Expression::Call { target, arguments } => {
                let diagnostic_label = self.expression_label(target)?;
                let target = self.expression(target)?;
                let (arguments_start, arguments_len) = self.call_arguments(arguments)?;
                let dst = self.temporary()?;
                let continuation = self.ordinary_continuation(dst)?;
                self.emit(Instruction::Call {
                    continuation,
                    target,
                    arguments_start,
                    arguments_len,
                    diagnostic_label,
                })?;
                Ok(dst)
            }
            Expression::And(left, right) | Expression::Or(left, right) => {
                let is_or = matches!(expression, Expression::Or(_, _));
                let left = self.expression(left)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Move { dst, src: left })?;
                let jump = if is_or {
                    self.emit(Instruction::JumpIfTrue {
                        src: dst,
                        target: 0,
                    })?
                } else {
                    self.emit(Instruction::JumpIfFalse {
                        src: dst,
                        target: 0,
                    })?
                };
                let right = self.expression(right)?;
                self.emit(Instruction::Move { dst, src: right })?;
                let target = self.current_target()?;
                self.patch_jump(jump, target)?;
                Ok(dst)
            }
            Expression::Conditional {
                value,
                condition,
                fallback,
            } => {
                let condition = self.expression(condition)?;
                let dst = self.temporary()?;
                let false_jump = self.emit(Instruction::JumpIfFalse {
                    src: condition,
                    target: 0,
                })?;
                let value = self.expression(value)?;
                self.emit(Instruction::Move { dst, src: value })?;
                let exit_jump = self.emit(Instruction::Jump { target: 0 })?;
                let fallback_target = self.current_target()?;
                self.patch_jump(false_jump, fallback_target)?;
                let fallback = self.expression(fallback)?;
                self.emit(Instruction::Move { dst, src: fallback })?;
                let exit_target = self.current_target()?;
                self.patch_jump(exit_jump, exit_target)?;
                Ok(dst)
            }
            Expression::Add(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Add { dst, left, right })?;
                Ok(dst)
            }
            Expression::Subtract(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Subtract { dst, left, right })?;
                Ok(dst)
            }
            Expression::Multiply(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Multiply { dst, left, right })?;
                Ok(dst)
            }
            Expression::FloorDivide(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::FloorDivide { dst, left, right })?;
                Ok(dst)
            }
            Expression::Divide(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Divide { dst, left, right })?;
                Ok(dst)
            }
            Expression::Modulo(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Modulo { dst, left, right })?;
                Ok(dst)
            }
            Expression::Power(left, right) => {
                let left = self.expression(left)?;
                let right = self.expression(right)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Power { dst, left, right })?;
                Ok(dst)
            }
            Expression::Negate(value) => {
                let src = self.expression(value)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Negate { dst, src })?;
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
            Expression::Contains {
                item,
                container,
                negated,
            } => {
                let item = self.expression(item)?;
                let container = self.expression(container)?;
                let dst = self.temporary()?;
                self.emit(Instruction::Contains {
                    dst,
                    item,
                    container,
                    negated: *negated,
                })?;
                Ok(dst)
            }
        }
    }

    fn bind_target(&mut self, target: &Target, source: u32) -> Result<(), Error> {
        self.bind_target_with_scope(target, source, false)
    }

    fn bind_comprehension_target(&mut self, target: &Target, source: u32) -> Result<(), Error> {
        self.bind_target_with_scope(target, source, true)
    }

    fn binding_variable(&mut self, name: &str, comprehension_local: bool) -> Result<u32, Error> {
        let existing = if comprehension_local {
            self.comprehension_variable(name)?
        } else {
            self.variable(name)?
        };
        match existing {
            Some(register) => Ok(register),
            None if comprehension_local => self.define_comprehension_variable(name),
            None => self.define_variable(name),
        }
    }

    fn store_name(
        &mut self,
        name: &str,
        source: u32,
        comprehension_local: bool,
    ) -> Result<(), Error> {
        if !comprehension_local {
            self.set_label(name, None)?;
        }
        if !comprehension_local && self.in_function {
            if self.declared_global(name) {
                let target = self
                    .global_variable(name)?
                    .ok_or_else(|| Error::internal("global target register is missing"))?;
                self.emit(Instruction::StoreGlobal {
                    target,
                    src: source,
                })?;
                return Ok(());
            }
            let cell = self
                .local_or_captured_cell(name)?
                .ok_or_else(|| Error::internal("local cell target is missing"))?;
            self.emit(Instruction::StoreCell { cell, src: source })?;
            return Ok(());
        }
        let dst = self.binding_variable(name, comprehension_local)?;
        if source != dst {
            self.emit(Instruction::Move { dst, src: source })?;
        }
        Ok(())
    }

    fn bind_target_with_scope(
        &mut self,
        target: &Target,
        source: u32,
        comprehension_local: bool,
    ) -> Result<(), Error> {
        match target {
            Target::Name(name) => self.store_name(name, source, comprehension_local),
            Target::Tuple(targets) => {
                let mut destinations = Vec::new();
                for target in targets {
                    let register = match target {
                        Target::Name(name) if comprehension_local || !self.in_function => {
                            self.binding_variable(name, comprehension_local)?
                        }
                        Target::Name(_) | Target::Tuple(_) => self.temporary()?,
                    };
                    destinations.push(register);
                    self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
                }
                let start = u32::try_from(self.code.native_arguments.len())
                    .map_err(|_| Error::internal("unpack destination index overflow"))?;
                for register in destinations.iter().copied() {
                    self.session.work(1)?;
                    self.code.native_arguments.push(register);
                }
                self.emit(Instruction::Unpack {
                    source,
                    destinations_start: start,
                    destinations_len: targets.len() as u32,
                })?;
                for (target, register) in targets.iter().zip(destinations.iter().copied()) {
                    match target {
                        Target::Name(name) if !comprehension_local && self.in_function => {
                            self.store_name(name, register, false)?;
                        }
                        Target::Tuple(_) => {
                            self.bind_target_with_scope(target, register, comprehension_local)?;
                        }
                        Target::Name(_) => {}
                    }
                }
                Ok(())
            }
        }
    }

    fn compile_function(
        &mut self,
        name: &str,
        parameters: &Parameters,
        body: &[Statement],
        nodes: usize,
    ) -> Result<FunctionDefinition, Error> {
        let mut parameter_labels = Vec::new();
        for parameter in &parameters.ordinary {
            let label = parameter
                .annotation
                .as_ref()
                .map(|annotation| self.session.intern_diagnostic_label(annotation))
                .transpose()?;
            parameter_labels.push(label);
        }
        for parameter in [&parameters.varargs, &parameters.kwargs]
            .into_iter()
            .flatten()
        {
            let label = parameter
                .annotation
                .as_ref()
                .map(|annotation| self.session.intern_diagnostic_label(annotation))
                .transpose()?;
            parameter_labels.push(label);
        }
        let mut globals = Vec::new();
        if let Some(root_globals) = &self.globals {
            for (name, register, label) in root_globals {
                if self.code.variables.contains(name) {
                    continue;
                }
                self.session
                    .allocate_temporary(size_of::<(String, u32)>() as u64 + name.len() as u64)?;
                globals
                    .try_reserve(1)
                    .map_err(|_| Error::internal("global binding allocation failed"))?;
                globals.push((name.clone(), *register, *label));
            }
        }
        for (index, (name, register)) in self
            .code
            .variables
            .iter()
            .zip(self.code.variable_registers.iter().copied())
            .enumerate()
        {
            self.session
                .allocate_temporary(size_of::<(String, u32)>() as u64 + name.len() as u64)?;
            globals
                .try_reserve(1)
                .map_err(|_| Error::internal("global binding allocation failed"))?;
            globals.push((name.clone(), register, self.labels[index]));
        }
        let mut outer_scopes = Vec::new();
        if self.in_function {
            outer_scopes.push(OuterScope {
                locals: self.code.variables.clone(),
                labels: self.labels.clone(),
                globals: self.global_declarations.clone(),
            });
            outer_scopes.extend(self.outer_scopes.clone());
        }
        let (code, receipts) = reserve_code(nodes, self.session)?;
        let mut generator = CodeGenerator {
            session: self.session,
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
            statement_pending: false,
            error_scopes: Vec::new(),
        };
        let generated = (|| {
            generator.predeclare_declarations(body)?;
            for parameter in &parameters.ordinary {
                if generator.declared_global(&parameter.name)
                    || generator.declared_nonlocal(&parameter.name)
                {
                    return Err(Error::syntax(
                        "parameter conflicts with a scope declaration",
                    ));
                }
                generator.define_variable(&parameter.name)?;
            }
            let varargs = parameters.varargs.as_ref().map(|parameter| {
                let name = &parameter.name;
                if generator.declared_global(name) || generator.declared_nonlocal(name) {
                    return Err(Error::syntax(
                        "parameter conflicts with a scope declaration",
                    ));
                }
                generator.define_variable(name)
            });
            let varargs = match varargs {
                Some(Ok(index)) => Some(index as usize),
                Some(Err(error)) => return Err(error),
                None => None,
            };
            let kwargs = parameters.kwargs.as_ref().map(|parameter| {
                let name = &parameter.name;
                if generator.declared_global(name) || generator.declared_nonlocal(name) {
                    return Err(Error::syntax(
                        "parameter conflicts with a scope declaration",
                    ));
                }
                generator.define_variable(name)
            });
            let kwargs = match kwargs {
                Some(Ok(index)) => Some(index as usize),
                Some(Err(error)) => return Err(error),
                None => None,
            };
            for (index, label) in parameter_labels.iter().copied().enumerate() {
                generator.labels[index] = label;
            }
            let parameter_names = generator.code.variables.clone();
            generator.validate_declaration_order(body, &parameter_names)?;
            generator.predeclare_statements(body)?;
            generator.statements(body)?;
            generator.emit(Instruction::Return { source: None })?;
            let receipt = compute_liveness(&mut generator.code, generator.session)?;
            generator.receipts.push(receipt);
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
            let receipt = generator.session.allocate_persistent(metadata_bytes)?;
            generator.receipts.push(receipt);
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
            Ok(FunctionDefinition {
                name: name.to_owned(),
                parameters: names,
                parameter_labels,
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
                captures: std::mem::take(&mut generator.captures),
                return_label: None,
                code: std::mem::take(&mut generator.code),
            })
        })();
        match generated {
            Ok(function) => {
                self.receipts.extend(generator.receipts);
                Ok(function)
            }
            Err(error) => {
                for value in generator.code.constants.drain(..) {
                    generator.session.meter.release_value(value)?;
                }
                for receipt in generator.receipts.drain(..) {
                    generator.session.meter.release_scratch(receipt);
                }
                Err(error)
            }
        }
    }

    fn augmented_operation(
        &mut self,
        operator: AugmentedOperator,
        dst: u32,
        left: u32,
        right: u32,
    ) -> Result<(), Error> {
        match operator {
            AugmentedOperator::Add => self.emit(Instruction::Add { dst, left, right }),
            AugmentedOperator::Subtract => self.emit(Instruction::Subtract { dst, left, right }),
            AugmentedOperator::Multiply => self.emit(Instruction::Multiply { dst, left, right }),
            AugmentedOperator::FloorDivide => {
                self.emit(Instruction::FloorDivide { dst, left, right })
            }
            AugmentedOperator::Divide => self.emit(Instruction::Divide { dst, left, right }),
            AugmentedOperator::Modulo => self.emit(Instruction::Modulo { dst, left, right }),
            AugmentedOperator::Power => self.emit(Instruction::Power { dst, left, right }),
        }?;
        Ok(())
    }

    fn exception_binding(&mut self, name: &str) -> Result<ExceptionBinding, Error> {
        if self.in_function {
            if self.declared_global(name) {
                let target = self
                    .global_variable(name)?
                    .ok_or_else(|| Error::internal("exception global target is missing"))?;
                return Ok(ExceptionBinding::Global(target));
            }
            let cell = self
                .local_or_captured_cell(name)?
                .ok_or_else(|| Error::internal("exception cell target is missing"))?;
            return Ok(ExceptionBinding::Cell(cell));
        }
        let register = self
            .variable(name)?
            .ok_or_else(|| Error::internal("exception register target is missing"))?;
        Ok(ExceptionBinding::Register(register))
    }

    fn add_exception_handler(
        &mut self,
        start: u32,
        end: u32,
        target: u32,
        error_slot: u32,
        filter: ExceptionFilter,
        finally: bool,
    ) -> Result<(), Error> {
        self.session.work(1)?;
        self.code.handlers.push(ExceptionHandler {
            start,
            end,
            target,
            error_slot,
            filter,
            finally,
        });
        Ok(())
    }

    fn compile_try(
        &mut self,
        body: &[Statement],
        handlers: &[ExceptClause],
        else_body: &[Statement],
        finally_body: &[Statement],
    ) -> Result<(), Error> {
        let entry_labels = self.labels.clone();
        let error_slot = self.code.error_count;
        self.code.error_count = self
            .code
            .error_count
            .checked_add(1)
            .ok_or_else(|| Error::internal("exception slot index overflow"))?;
        let body_start = self.current_target()?;
        self.statements(body)?;
        let body_labels = self.labels.clone();
        let body_end = self.current_target()?;
        let has_finally = !finally_body.is_empty();
        let body_exit = if has_finally && else_body.is_empty() {
            self.emit(Instruction::EnterFinally {
                target: 0,
                error_slot,
            })?
        } else {
            self.emit(Instruction::Jump { target: 0 })?
        };
        let mut handler_exits = Vec::new();
        for handler in handlers {
            self.labels = entry_labels.clone();
            self.clear_assigned_labels(body)?;
            if let Some(name) = &handler.binding {
                self.set_label(name, None)?;
            }
            let target = self.current_target()?;
            if let Some(name) = &handler.binding {
                let binding = self.exception_binding(name)?;
                self.emit(Instruction::BindException {
                    error_slot,
                    binding,
                })?;
            }
            self.error_scopes.push(error_slot);
            let generated = self.statements(&handler.body);
            self.error_scopes.pop();
            generated?;
            match &handler.filters {
                Some(filters) => {
                    for kind in filters {
                        self.add_exception_handler(
                            body_start,
                            body_end,
                            target,
                            error_slot,
                            ExceptionFilter::Kind(*kind),
                            false,
                        )?;
                    }
                }
                None => self.add_exception_handler(
                    body_start,
                    body_end,
                    target,
                    error_slot,
                    ExceptionFilter::Any,
                    false,
                )?,
            }
            handler_exits.push(if has_finally {
                self.emit(Instruction::EnterFinally {
                    target: 0,
                    error_slot,
                })?
            } else {
                self.emit(Instruction::Jump { target: 0 })?
            });
            self.labels = entry_labels.clone();
            self.clear_assigned_labels(&handler.body)?;
        }
        let else_target = self.current_target()?;
        self.patch_jump(body_exit, else_target)?;
        self.labels = body_labels;
        self.statements(else_body)?;
        let after_else = self.current_target()?;
        let else_exit = if has_finally && !else_body.is_empty() {
            Some(self.emit(Instruction::EnterFinally {
                target: 0,
                error_slot,
            })?)
        } else {
            None
        };
        if has_finally {
            let finally_target = self.current_target()?;
            if else_body.is_empty() {
                self.patch_jump(body_exit, finally_target)?;
            }
            if let Some(exit) = else_exit {
                self.patch_jump(exit, finally_target)?;
            }
            for exit in handler_exits {
                self.patch_jump(exit, finally_target)?;
            }
            self.labels = entry_labels.clone();
            self.clear_assigned_labels(body)?;
            for handler in handlers {
                self.clear_assigned_labels(&handler.body)?;
            }
            self.clear_assigned_labels(else_body)?;
            self.error_scopes.push(error_slot);
            let generated = self.statements(finally_body);
            self.error_scopes.pop();
            generated?;
            let finish = self.emit(Instruction::FinishFinally { next: 0 })?;
            let end = self.current_target()?;
            self.patch_jump(finish, end)?;
            self.add_exception_handler(
                body_start,
                after_else,
                finally_target,
                error_slot,
                ExceptionFilter::Any,
                true,
            )?;
        } else {
            let end = self.current_target()?;
            for exit in handler_exits {
                self.patch_jump(exit, end)?;
            }
            if else_body.is_empty() {
                self.patch_jump(body_exit, end)?;
            }
        }
        self.labels = entry_labels;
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

    fn import_chain(
        &mut self,
        source: &str,
        level: u32,
        bind_root: bool,
    ) -> Result<(Option<u32>, u32), Error> {
        let segments = source.split('.').collect::<Vec<_>>();
        let mut prefix = String::new();
        let mut root = None;
        let mut target = None;
        for (index, segment) in segments.iter().enumerate() {
            if index != 0 {
                prefix.push('.');
            }
            prefix.push_str(segment);
            let dst = self.temporary()?;
            if index == 0 && bind_root {
                root = Some(dst);
            }
            let continuation = self.ordinary_continuation(dst)?;
            let name = self.addon_name_constant(&prefix)?;
            self.emit(Instruction::ImportModule {
                continuation,
                name,
                level,
            })?;
            target = Some(dst);
        }
        let target = target.ok_or_else(|| Error::internal("module import chain is empty"))?;
        Ok((root, target))
    }

    fn statement(&mut self, statement: &Statement) -> Result<(), Error> {
        self.current_line = statement.line;
        self.statement_pending = true;
        match &statement.kind {
            StatementKind::ImportAddon(bindings) => {
                for (exported, local) in bindings {
                    let dst = self
                        .variable(local)?
                        .ok_or_else(|| Error::internal("addon import destination is missing"))?;
                    let name = self.addon_name_constant(exported)?;
                    self.emit(Instruction::ImportAddon { dst, name })?;
                }
            }
            StatementKind::ImportModule {
                source,
                local,
                aliased,
            } => {
                let (root, target) = self.import_chain(source, 0, !*aliased)?;
                let value = if *aliased {
                    target
                } else {
                    root.ok_or_else(|| Error::internal("module import root is missing"))?
                };
                self.store_name(local, value, false)?;
            }
            StatementKind::ImportFrom {
                source,
                level,
                bindings,
            } => {
                let (_, module) = self.import_chain(source, *level, false)?;
                for (exported, local) in bindings {
                    let value = self.temporary()?;
                    let continuation = self.ordinary_continuation(value)?;
                    let name = self.addon_name_constant(exported)?;
                    self.emit(Instruction::ImportFrom {
                        continuation,
                        module,
                        name,
                    })?;
                    self.store_name(local, value, false)?;
                }
            }
            StatementKind::Assignment { target, value } => {
                let label = self.expression_label(value)?;
                let value = self.expression(value)?;
                self.bind_target(target, value)?;
                if let Target::Name(name) = target {
                    self.set_label(name, label)?;
                }
            }
            StatementKind::ChainAssignment { targets, value } => {
                let label = self.expression_label(value)?;
                let value = self.expression(value)?;
                for target in targets {
                    self.bind_target(target, value)?;
                    if let Target::Name(name) = target {
                        self.set_label(name, label)?;
                    }
                }
            }
            StatementKind::AugmentedAssignment {
                target,
                operator,
                value,
            } => match target {
                Expression::Name(name) => {
                    let left = self.expression(target)?;
                    let right = self.expression(value)?;
                    let result = self.temporary()?;
                    self.augmented_operation(*operator, result, left, right)?;
                    self.store_name(name, result, false)?;
                }
                Expression::Index { target, index } => {
                    let container = self.expression(target)?;
                    let index = self.expression(index)?;
                    let left = self.temporary()?;
                    self.emit(Instruction::GetIndex {
                        dst: left,
                        target: container,
                        index,
                    })?;
                    let right = self.expression(value)?;
                    let result = self.temporary()?;
                    self.augmented_operation(*operator, result, left, right)?;
                    self.emit(Instruction::SetIndex {
                        target: container,
                        index,
                        value: result,
                    })?;
                }
                Expression::GetAttribute { target, name } => {
                    let diagnostic_label = self.expression_label(target)?;
                    let record = self.expression(target)?;
                    let attribute = self.call_keyword(name)?;
                    let left = self.temporary()?;
                    self.emit(Instruction::GetAttribute {
                        dst: left,
                        target: record,
                        attribute,
                        diagnostic_label,
                    })?;
                    let right = self.expression(value)?;
                    let result = self.temporary()?;
                    self.augmented_operation(*operator, result, left, right)?;
                    self.emit(Instruction::SetAttribute {
                        target: record,
                        attribute,
                        value: result,
                        diagnostic_label,
                    })?;
                }
                _ => return Err(Error::internal("invalid augmented assignment target")),
            },
            StatementKind::Scope { .. } => {}
            StatementKind::IndexAssignment {
                target,
                index,
                value,
            } => {
                let target = self.expression(target)?;
                let index = self.expression(index)?;
                let value = self.expression(value)?;
                self.emit(Instruction::SetIndex {
                    target,
                    index,
                    value,
                })?;
            }
            StatementKind::Schema { name, fields } => {
                let fields_start = self.code.field_operands.len() as u32;
                let mut label_fields = Vec::new();
                for field in fields {
                    let name_register = self.text_operand(&field.name)?;
                    let contract = match &field.annotation {
                        Some(annotation) => self.contract_operand(annotation)?,
                        None => ContractOperand {
                            tag: Some(ContractTag::Any),
                            register: u32::MAX,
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
                let dst = self.temporary()?;
                self.emit(Instruction::MakeSchema {
                    dst,
                    fields_start,
                    fields_len,
                })?;
                self.bind_target(&Target::Name(name.clone()), dst)?;
                let label = self.session.intern_schema_label(name, label_fields)?;
                self.set_label(name, Some(label))?;
            }
            StatementKind::AnnotatedAssignment {
                name,
                annotation,
                value,
            } => {
                let contract = self.contract_operand(annotation)?;
                let contract_index = self.code.contract_operands.len() as u32;
                self.code.contract_operands.push(contract);
                let src = self.expression(value)?;
                let dst = self.temporary()?;
                let continuation = self.ordinary_continuation(dst)?;
                self.emit(Instruction::CheckContract {
                    continuation,
                    contract: contract_index,
                    src,
                })?;
                self.store_name(name, dst, false)?;
                let label = self.session.intern_diagnostic_label(annotation)?;
                self.set_label(name, Some(label))?;
            }
            StatementKind::AttributeAssignment {
                target,
                name,
                value,
            } => {
                let diagnostic_label = self.expression_label(target)?;
                let target = self.expression(target)?;
                let attribute = self.call_keyword(name)?;
                let value = self.expression(value)?;
                self.emit(Instruction::SetAttribute {
                    target,
                    attribute,
                    value,
                    diagnostic_label,
                })?;
            }
            StatementKind::Pass => {}
            StatementKind::Print(arguments) => {
                self.print_expression(arguments)?;
            }
            StatementKind::Expression(value) => {
                self.expression(value)?;
            }
            StatementKind::Function {
                name,
                parameters,
                decorators,
                return_annotation,
                body,
                nodes,
            } => {
                let mut decorator_registers = Vec::new();
                for decorator in decorators {
                    decorator_registers.push(self.expression(decorator)?);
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
                    if let Some(default) = &parameter.default {
                        defaults.push(self.expression(default)?);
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
                self.session.functions.push(FunctionDefinition {
                    name: name.clone(),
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
                let mut function = self.compile_function(name, parameters, body, *nodes)?;
                let captures_start = self.code.cell_operands.len() as u32;
                for capture in &function.captures {
                    let cell = self
                        .local_or_captured_cell(capture)?
                        .ok_or_else(|| Error::internal("closure capture source is missing"))?;
                    self.session.work(1)?;
                    self.code.cell_operands.push(cell);
                }
                let captures_len = function.captures.len() as u32;
                function.return_label = return_contract.label;
                self.session.functions[definition as usize] = function;
                let mut value = self.temporary()?;
                self.emit(Instruction::MakeFunction {
                    dst: value,
                    definition,
                    defaults_start,
                    defaults_len: defaults_len as u32,
                    captures_start,
                    captures_len,
                    contracts_start,
                    contracts_len,
                })?;
                for decorator in decorator_registers.iter().rev().copied() {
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
                self.bind_target(&Target::Name(name.clone()), value)?;
            }
            StatementKind::Return(value) => {
                if !self.in_function {
                    return Err(Error::internal("return generator used outside a function"));
                }
                let source = match value {
                    Some(value) => Some(self.expression(value)?),
                    None => None,
                };
                self.emit(Instruction::Unwind {
                    action: ExitAction::Return { source },
                })?;
            }
            StatementKind::Try {
                body,
                handlers,
                else_body,
                finally_body,
            } => self.compile_try(body, handlers, else_body, finally_body)?,
            StatementKind::Raise(value) => {
                let source = match value {
                    Some(value) => Some(self.expression(value)?),
                    None => None,
                };
                let scopes_start = self.code.error_scope_operands.len() as u32;
                if source.is_none() {
                    for slot in self.error_scopes.iter().copied() {
                        self.session.work(1)?;
                        self.code.error_scope_operands.push(slot);
                    }
                }
                let scopes_len = self.code.error_scope_operands.len() as u32 - scopes_start;
                self.emit(Instruction::Raise {
                    source,
                    scopes_start,
                    scopes_len,
                })?;
            }
            StatementKind::If {
                branches,
                else_body,
            } => {
                let entry_labels = self.labels.clone();
                let mut outcomes = Vec::new();
                let mut exits = Vec::new();
                for (index, (test, body)) in branches.iter().enumerate() {
                    self.labels = entry_labels.clone();
                    let src = self.expression(test)?;
                    let next_branch = self.emit(Instruction::JumpIfFalse { src, target: 0 })?;
                    self.statements(body)?;
                    outcomes.push(self.labels.clone());
                    if index + 1 < branches.len() || !else_body.is_empty() {
                        self.session.allocate_temporary(4)?;
                        exits.push(self.emit(Instruction::Jump { target: 0 })?);
                    }
                    let target = self.current_target()?;
                    self.patch_jump(next_branch, target)?;
                }
                self.labels = entry_labels;
                self.statements(else_body)?;
                outcomes.push(self.labels.clone());
                self.labels = Self::join_labels(&outcomes);
                let target = self.current_target()?;
                for jump in exits {
                    self.patch_jump(jump, target)?;
                }
            }
            StatementKind::While {
                test,
                body,
                else_body,
            } => {
                let entry_labels = self.labels.clone();
                self.clear_assigned_labels(body)?;
                let head_labels = self.labels.clone();
                let start = self.current_target()?;
                let src = self.expression(test)?;
                let exit = self.emit(Instruction::JumpIfFalse { src, target: 0 })?;
                self.loops.push(LoopContext {
                    continue_target: start,
                    break_jumps: Vec::new(),
                });
                let generated = self.statements(body);
                let context = self
                    .loops
                    .pop()
                    .ok_or_else(|| Error::internal("loop context is missing"))?;
                generated?;
                self.emit(Instruction::Jump { target: start })?;
                let normal_exit = self.current_target()?;
                self.patch_jump(exit, normal_exit)?;
                self.labels = head_labels;
                self.statements(else_body)?;
                self.labels = entry_labels;
                self.clear_assigned_labels(std::slice::from_ref(statement))?;
                let end = self.current_target()?;
                for jump in context.break_jumps {
                    self.patch_jump(jump, end)?;
                }
            }
            StatementKind::For {
                target,
                iterable,
                body,
                else_body,
            } => {
                let entry_labels = self.labels.clone();
                self.clear_target_labels(target)?;
                self.clear_assigned_labels(body)?;
                let head_labels = self.labels.clone();
                let source = self.expression(iterable)?;
                let iterator = self.code.iterator_count;
                self.code.iterator_count = self
                    .code
                    .iterator_count
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("iterator index overflow"))?;
                self.emit(Instruction::IterReset { iterator })?;
                let start = self.current_target()?;
                let destination = match target {
                    Target::Name(name) if !self.in_function => match self.variable(name)? {
                        Some(index) => index,
                        None => self.define_variable(name)?,
                    },
                    Target::Name(_) | Target::Tuple(_) => self.temporary()?,
                };
                let next = self.emit(Instruction::IterNext {
                    iterator,
                    source,
                    continuation: CallContinuation {
                        on_value: ValueRoute {
                            destination,
                            next: 0,
                        },
                        on_vacuum: VacuumAction::Branch { next: 0 },
                    },
                })?;
                let item_target = self.current_target()?;
                self.patch_iter_value(next, item_target)?;
                if self.in_function || matches!(target, Target::Tuple(_)) {
                    self.bind_target(target, destination)?;
                }
                self.loops.push(LoopContext {
                    continue_target: start,
                    break_jumps: Vec::new(),
                });
                let generated = self.statements(body);
                let context = self
                    .loops
                    .pop()
                    .ok_or_else(|| Error::internal("loop context is missing"))?;
                generated?;
                self.emit(Instruction::Jump { target: start })?;
                let normal_exit = self.current_target()?;
                self.patch_iter_no_value(next, normal_exit)?;
                self.labels = head_labels;
                self.statements(else_body)?;
                self.labels = entry_labels;
                self.clear_assigned_labels(std::slice::from_ref(statement))?;
                let drop = self.current_target()?;
                self.emit(Instruction::IterDrop { iterator })?;
                let end = self.current_target()?;
                for jump in context.break_jumps {
                    self.patch_jump(jump, drop)?;
                }
                if end != drop + 1 {
                    return Err(Error::internal("iterator drop target is inconsistent"));
                }
            }
            StatementKind::Break => {
                self.session.allocate_temporary(4)?;
                let jump = self.emit(Instruction::Unwind {
                    action: ExitAction::Break { target: 0 },
                })?;
                self.loops
                    .last_mut()
                    .ok_or_else(|| Error::internal("break outside a loop"))?
                    .break_jumps
                    .push(jump);
            }
            StatementKind::Continue => {
                let target = self
                    .loops
                    .last()
                    .ok_or_else(|| Error::internal("continue outside a loop"))?
                    .continue_target;
                self.emit(Instruction::Unwind {
                    action: ExitAction::Continue { target },
                })?;
            }
        }
        Ok(())
    }

    fn statements(&mut self, statements: &[Statement]) -> Result<(), Error> {
        for statement in statements {
            self.statement(statement)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticLabel {
    text: String,
    fields: Vec<(String, u32)>,
}

#[derive(Debug)]
pub struct CompiledProgram {
    identity: CodeIdentity,
    metadata: ModuleMetadata,
    pub code: CodeUnit,
    pub functions: Vec<FunctionDefinition>,
    diagnostic_names: Vec<DiagnosticLabel>,
    receipts: Vec<AllocationReceipt>,
    history: MeteredVec<CodeIdentity>,
    compile_work: u64,
    constant_unit: usize,
}

impl Trace for CompiledProgram {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for value in &self.code.constants {
            value.trace_handles(visitor);
        }
        for function in &self.functions {
            for value in &function.code.constants {
                value.trace_handles(visitor);
            }
        }
    }
}

impl CompiledProgram {
    pub fn identity(&self) -> CodeIdentity {
        self.identity
    }

    pub fn metadata(&self) -> &ModuleMetadata {
        &self.metadata
    }

    pub(crate) fn history_id(&self) -> Option<CodeIdentity> {
        self.history.first().copied()
    }

    pub(crate) fn reserve_history(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        debug_assert!(self.history.is_empty());
        self.history.try_reserve(1, meter)
    }

    pub(crate) fn push_history_reserved(&mut self, program: CodeIdentity) {
        self.history.push_reserved(program);
    }

    pub(crate) fn pop_program(&mut self) -> Option<CodeIdentity> {
        self.history.pop()
    }

    pub(crate) fn has_history(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn compile_work(&self) -> u64 {
        self.compile_work
    }

    pub fn diagnostic_name(&self, index: Option<u32>) -> Option<&str> {
        self.diagnostic_names
            .get(index? as usize)
            .map(|label| label.text.as_str())
    }

    pub fn diagnostic_field_label(&self, index: Option<u32>, field: &str) -> Option<u32> {
        self.diagnostic_names
            .get(index? as usize)?
            .fields
            .iter()
            .find(|(name, _)| name == field)
            .map(|(_, label)| *label)
    }

    pub(crate) fn code_unit(&self, function: Option<u32>) -> Result<&CodeUnit, Error> {
        match function {
            None => Ok(&self.code),
            Some(index) => self
                .function_definition(index)
                .map(|function| &function.code),
        }
    }

    pub(crate) fn function_definition(&self, index: u32) -> Result<&FunctionDefinition, Error> {
        self.functions
            .get(index as usize)
            .ok_or_else(|| Error::internal("function definition is out of bounds"))
    }

    pub(crate) fn gc_constant(&self, mut remaining: usize) -> Option<Value> {
        let root_len = self.code.constants.len();
        if remaining < root_len {
            return self.code.constants.get(remaining).copied();
        }
        remaining -= root_len;
        for function in &self.functions {
            if remaining < function.code.constants.len() {
                return function.code.constants.get(remaining).copied();
            }
            remaining -= function.code.constants.len();
        }
        None
    }

    pub(crate) fn constant_count(&self) -> usize {
        self.code.constants.len()
            + self
                .functions
                .iter()
                .map(|function| function.code.constants.len())
                .sum::<usize>()
    }

    pub fn variable(&self, name: &str) -> Option<u32> {
        let index = self
            .code
            .variables
            .iter()
            .position(|candidate| candidate == name)?;
        self.code.variable_registers.get(index).copied()
    }

    pub(crate) fn pop_constant(&mut self) -> Option<crate::value::Value> {
        loop {
            let value = if self.constant_unit == 0 {
                self.code.constants.pop()
            } else {
                self.functions
                    .get_mut(self.constant_unit - 1)
                    .and_then(|function| function.code.constants.pop())
            };
            if value.is_some() {
                return value;
            }
            if self.constant_unit == self.functions.len() {
                return None;
            }
            self.constant_unit += 1;
        }
    }

    pub(crate) fn pop_receipt(&mut self) -> Option<AllocationReceipt> {
        self.receipts.pop().or_else(|| self.history.take_receipt())
    }

    pub(crate) fn has_receipts(&self) -> bool {
        !self.receipts.is_empty() || self.history.has_receipt()
    }

    pub(crate) fn has_constants(&self) -> bool {
        !self.code.constants.is_empty()
            || self
                .functions
                .iter()
                .any(|function| !function.code.constants.is_empty())
    }

    pub(crate) fn dispose_owned(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for value in self.code.constants.drain(..) {
            if value
                .as_handle()
                .is_some_and(|handle| !meter.is_live(handle))
            {
                continue;
            }
            meter.release_value(value)?;
        }
        for function in &mut self.functions {
            for value in function.code.constants.drain(..) {
                if value
                    .as_handle()
                    .is_some_and(|handle| !meter.is_live(handle))
                {
                    continue;
                }
                meter.release_value(value)?;
            }
        }
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        if let Some(receipt) = self.history.take_receipt() {
            meter.release_scratch(receipt);
        }
        Ok(())
    }

    pub fn dispose(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.has_history() {
            return Err(Error::internal(
                "program history must be disposed through the program store",
            ));
        }
        self.dispose_owned(meter)
    }
}

fn for_each_read(
    code: &CodeUnit,
    instruction: &Instruction,
    mut visit: impl FnMut(u32) -> Result<(), Error>,
) -> Result<(), Error> {
    let pair = |left, right, visit: &mut dyn FnMut(u32) -> Result<(), Error>| {
        visit(left)?;
        visit(right)
    };
    match instruction {
        Instruction::LoadConst { .. }
        | Instruction::ImportAddon { .. }
        | Instruction::ImportModule { .. }
        | Instruction::LoadCell { .. }
        | Instruction::LoadGlobal { .. }
        | Instruction::LoadName { .. }
        | Instruction::Jump { .. }
        | Instruction::IterReset { .. }
        | Instruction::IterDrop { .. }
        | Instruction::BindException { .. }
        | Instruction::EnterFinally { .. }
        | Instruction::FinishFinally { .. }
        | Instruction::Stop => {}
        Instruction::Return { source } | Instruction::Raise { source, .. } => {
            if let Some(source) = source {
                visit(*source)?;
            }
        }
        Instruction::Unwind { action } => {
            if let ExitAction::Return {
                source: Some(source),
            } = action
            {
                visit(*source)?;
            }
        }
        Instruction::IterNext { source, .. }
        | Instruction::Unpack { source, .. }
        | Instruction::ImportFrom { module: source, .. } => {
            visit(*source)?;
        }
        Instruction::Move { src, .. }
        | Instruction::StoreCell { src, .. }
        | Instruction::StoreGlobal { src, .. }
        | Instruction::Negate { src, .. }
        | Instruction::Not { src, .. }
        | Instruction::Len { src, .. }
        | Instruction::JumpIfFalse { src, .. }
        | Instruction::JumpIfTrue { src, .. } => visit(*src)?,
        Instruction::Print {
            operands_start,
            operands_len,
            ..
        } => {
            let end = operands_start
                .checked_add(*operands_len)
                .ok_or_else(|| Error::internal("liveness print operand overflow"))?;
            for operand in code
                .call_operands
                .get(*operands_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness print operands are out of bounds"))?
            {
                visit(operand.register)?;
                if let CallArgumentKind::Keyword { key, .. } = operand.kind {
                    visit(key)?;
                }
            }
        }
        Instruction::Add { left, right, .. }
        | Instruction::Subtract { left, right, .. }
        | Instruction::Multiply { left, right, .. }
        | Instruction::FloorDivide { left, right, .. }
        | Instruction::Divide { left, right, .. }
        | Instruction::Modulo { left, right, .. }
        | Instruction::Power { left, right, .. }
        | Instruction::Compare { left, right, .. } => pair(*left, *right, &mut visit)?,
        Instruction::ListAppend { target, value } => pair(*target, *value, &mut visit)?,
        Instruction::GetIndex { target, index, .. } => pair(*target, *index, &mut visit)?,
        Instruction::Contains {
            item, container, ..
        } => pair(*item, *container, &mut visit)?,
        Instruction::SetIndex {
            target,
            index,
            value,
        } => {
            visit(*target)?;
            visit(*index)?;
            visit(*value)?;
        }
        Instruction::Slice {
            target,
            start,
            stop,
            step,
            ..
        } => {
            visit(*target)?;
            visit(*start)?;
            visit(*stop)?;
            visit(*step)?;
        }
        Instruction::BuildSequence {
            elements_start,
            elements_len,
            ..
        }
        | Instruction::NativeCall {
            arguments_start: elements_start,
            arguments_len: elements_len,
            ..
        } => {
            let end = elements_start
                .checked_add(*elements_len)
                .ok_or_else(|| Error::internal("liveness operand range overflow"))?;
            for operand in code
                .native_arguments
                .get(*elements_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness operands are out of bounds"))?
            {
                if *operand != NATIVE_MISSING_ARGUMENT {
                    visit(*operand)?;
                }
            }
        }
        Instruction::MakeFunction {
            defaults_start,
            defaults_len,
            contracts_start,
            contracts_len,
            ..
        } => {
            let end = defaults_start + defaults_len;
            for register in code.native_arguments[*defaults_start as usize..end as usize]
                .iter()
                .copied()
            {
                visit(register)?;
            }
            for contract in code.contract_operands
                [*contracts_start as usize..(*contracts_start + *contracts_len) as usize]
                .iter()
            {
                if contract.tag.is_none() && contract.register != u32::MAX {
                    visit(contract.register)?;
                }
            }
        }
        Instruction::MakeSchema {
            fields_start,
            fields_len,
            ..
        } => {
            for field in code.field_operands
                [*fields_start as usize..(*fields_start + *fields_len) as usize]
                .iter()
            {
                visit(field.name)?;
                if field.contract.tag.is_none() && field.contract.register != u32::MAX {
                    visit(field.contract.register)?;
                }
            }
        }
        Instruction::CheckContract { contract, src, .. } => {
            visit(*src)?;
            let contract = code.contract_operands[*contract as usize];
            if contract.tag.is_none() && contract.register != u32::MAX {
                visit(contract.register)?;
            }
        }
        Instruction::GetAttribute { target, .. } => visit(*target)?,
        Instruction::SetAttribute { target, value, .. } => pair(*target, *value, &mut visit)?,
        Instruction::BuildDict {
            entries_start,
            entries_len,
            ..
        } => {
            let operands = entries_len
                .checked_mul(2)
                .ok_or_else(|| Error::internal("liveness dict operand overflow"))?;
            let end = entries_start
                .checked_add(operands)
                .ok_or_else(|| Error::internal("liveness operand range overflow"))?;
            for operand in code
                .native_arguments
                .get(*entries_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness operands are out of bounds"))?
            {
                visit(*operand)?;
            }
        }
        Instruction::Call {
            target,
            arguments_start,
            arguments_len,
            ..
        } => {
            visit(*target)?;
            let end = arguments_start
                .checked_add(*arguments_len)
                .ok_or_else(|| Error::internal("liveness call operand overflow"))?;
            for operand in code
                .call_operands
                .get(*arguments_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness call operands are out of bounds"))?
            {
                visit(operand.register)?;
                if let CallArgumentKind::Keyword { key, .. } = operand.kind {
                    visit(key)?;
                }
            }
        }
    }
    Ok(())
}

fn for_each_definition(
    code: &CodeUnit,
    instruction: &Instruction,
    mut visit: impl FnMut(u32) -> Result<(), Error>,
) -> Result<(), Error> {
    match instruction {
        Instruction::LoadConst { dst, .. }
        | Instruction::ImportAddon { dst, .. }
        | Instruction::LoadCell { dst, .. }
        | Instruction::LoadGlobal { dst, .. }
        | Instruction::LoadName { dst, .. }
        | Instruction::Move { dst, .. }
        | Instruction::Add { dst, .. }
        | Instruction::Subtract { dst, .. }
        | Instruction::Multiply { dst, .. }
        | Instruction::FloorDivide { dst, .. }
        | Instruction::Divide { dst, .. }
        | Instruction::Modulo { dst, .. }
        | Instruction::Power { dst, .. }
        | Instruction::Negate { dst, .. }
        | Instruction::BuildSequence { dst, .. }
        | Instruction::BuildDict { dst, .. }
        | Instruction::MakeFunction { dst, .. }
        | Instruction::MakeSchema { dst, .. }
        | Instruction::GetAttribute { dst, .. }
        | Instruction::GetIndex { dst, .. }
        | Instruction::Slice { dst, .. }
        | Instruction::Not { dst, .. }
        | Instruction::Len { dst, .. }
        | Instruction::Compare { dst, .. }
        | Instruction::Contains { dst, .. } => visit(*dst)?,
        Instruction::NativeCall { continuation, .. }
        | Instruction::ImportModule { continuation, .. }
        | Instruction::ImportFrom { continuation, .. }
        | Instruction::Print { continuation, .. }
        | Instruction::CheckContract { continuation, .. }
        | Instruction::Call { continuation, .. }
        | Instruction::IterNext { continuation, .. } => {
            visit(continuation.on_value.destination)?;
        }
        Instruction::Unpack {
            destinations_start,
            destinations_len,
            ..
        } => {
            let end = destinations_start
                .checked_add(*destinations_len)
                .ok_or_else(|| Error::internal("liveness unpack range overflow"))?;
            for destination in code
                .native_arguments
                .get(*destinations_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness unpack range is out of bounds"))?
            {
                visit(*destination)?;
            }
        }
        Instruction::BindException {
            binding: ExceptionBinding::Register(dst),
            ..
        } => visit(*dst)?,
        Instruction::SetIndex { .. }
        | Instruction::SetAttribute { .. }
        | Instruction::StoreCell { .. }
        | Instruction::StoreGlobal { .. }
        | Instruction::ListAppend { .. }
        | Instruction::Jump { .. }
        | Instruction::JumpIfFalse { .. }
        | Instruction::JumpIfTrue { .. }
        | Instruction::IterReset { .. }
        | Instruction::IterDrop { .. }
        | Instruction::Raise { .. }
        | Instruction::BindException { .. }
        | Instruction::EnterFinally { .. }
        | Instruction::FinishFinally { .. }
        | Instruction::Unwind { .. }
        | Instruction::Return { .. }
        | Instruction::Stop => {}
    }
    Ok(())
}

fn compute_liveness(
    code: &mut CodeUnit,
    session: &mut CompileSession<'_>,
) -> Result<AllocationReceipt, Error> {
    let words = (code.register_count as usize).div_ceil(64);
    let instructions = code.instructions.len();
    let cells = instructions
        .checked_mul(words)
        .ok_or_else(|| Error::internal("liveness bitmap size overflow"))?;
    session.allocate_temporary((cells + words) as u64 * 8)?;
    let mut live = Vec::new();
    let mut next = Vec::new();
    live.try_reserve_exact(cells)
        .map_err(|_| Error::internal("liveness bitmap allocation failed"))?;
    next.try_reserve_exact(words)
        .map_err(|_| Error::internal("liveness scratch allocation failed"))?;
    for _ in 0..cells {
        session.work(1)?;
        live.push(0);
    }
    for _ in 0..words {
        session.work(1)?;
        next.push(0);
    }
    loop {
        let mut changed = false;
        for pc in (0..instructions).rev() {
            session.work(1)?;
            for word in &mut next {
                session.work(1)?;
                *word = 0;
            }
            let instruction = &code.instructions[pc];
            let mut add_successor = |target: usize| -> Result<(), Error> {
                if target < instructions {
                    let start = target * words;
                    for word in 0..words {
                        session.work(1)?;
                        next[word] |= live[start + word];
                    }
                }
                Ok(())
            };
            match instruction {
                Instruction::Jump { target }
                | Instruction::EnterFinally { target, .. }
                | Instruction::FinishFinally { next: target } => add_successor(*target as usize)?,
                Instruction::JumpIfFalse { target, .. }
                | Instruction::JumpIfTrue { target, .. } => {
                    add_successor(*target as usize)?;
                    add_successor(pc + 1)?;
                }
                Instruction::NativeCall { continuation, .. }
                | Instruction::ImportModule { continuation, .. }
                | Instruction::Print { continuation, .. }
                | Instruction::CheckContract { continuation, .. }
                | Instruction::Call { continuation, .. }
                | Instruction::IterNext { continuation, .. } => {
                    add_successor(continuation.on_value.next as usize)?;
                    if let VacuumAction::Branch { next } = continuation.on_vacuum {
                        add_successor(next as usize)?;
                    }
                }
                Instruction::Return { .. }
                | Instruction::Raise { .. }
                | Instruction::Unwind { .. }
                | Instruction::Stop => {}
                _ => add_successor(pc + 1)?,
            }
            for_each_definition(code, instruction, |dst| {
                let index = dst as usize / 64;
                let bit = 1_u64 << (dst % 64);
                next[index] &= !bit;
                Ok(())
            })?;
            for_each_read(code, instruction, |register| {
                session.work(1)?;
                let index = register as usize / 64;
                let bit = 1_u64 << (register % 64);
                next[index] |= bit;
                Ok(())
            })?;
            let start = pc * words;
            for word in 0..words {
                session.work(1)?;
                if live[start + word] != next[word] {
                    live[start + word] = next[word];
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let receipt = session.allocate_persistent((live.capacity() * 8) as u64)?;
    code.live_registers = live;
    code.live_words = words as u32;
    Ok(receipt)
}

fn reserve_code(
    nodes: usize,
    session: &mut CompileSession<'_>,
) -> Result<(CodeUnit, Vec<AllocationReceipt>), Error> {
    let instruction_capacity = nodes
        .checked_mul(4)
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| Error::internal("instruction capacity overflow"))?;
    let base_bytes = CODE_OVERHEAD_BYTES
        + instruction_capacity as u64 * INSTRUCTION_BYTES
        + nodes as u64 * CONSTANT_SLOT_BYTES
        + nodes as u64 * (VARIABLE_SLOT_BYTES + VARIABLE_REGISTER_BYTES)
        + nodes as u64 * NATIVE_ARGUMENT_BYTES
        + nodes as u64 * (CALL_OPERAND_BYTES + KEYWORD_SLOT_BYTES)
        + nodes as u64 * NATIVE_ARGUMENT_BYTES
        + nodes as u64 * (size_of::<ContractOperand>() + size_of::<FieldOperand>()) as u64
        + instruction_capacity as u64 * 4
        + instruction_capacity.div_ceil(64) as u64 * 8
        + nodes as u64 * size_of::<ExceptionHandler>() as u64
        + nodes as u64 * NATIVE_ARGUMENT_BYTES;
    let base = session.allocate_persistent(base_bytes)?;
    let mut code = CodeUnit {
        instructions: Vec::new(),
        constants: Vec::new(),
        variables: Vec::new(),
        variable_registers: Vec::new(),
        native_arguments: Vec::new(),
        call_operands: Vec::new(),
        call_keywords: Vec::new(),
        cell_operands: Vec::new(),
        contract_operands: Vec::new(),
        field_operands: Vec::new(),
        handlers: Vec::new(),
        error_scope_operands: Vec::new(),
        source_lines: Vec::new(),
        statement_starts: Vec::new(),
        live_registers: Vec::new(),
        live_words: 0,
        register_count: 0,
        iterator_count: 0,
        error_count: 0,
    };
    if code
        .instructions
        .try_reserve_exact(instruction_capacity)
        .is_err()
        || code.constants.try_reserve_exact(nodes).is_err()
        || code.variables.try_reserve_exact(nodes).is_err()
        || code.variable_registers.try_reserve_exact(nodes).is_err()
        || code.native_arguments.try_reserve_exact(nodes).is_err()
        || code.call_operands.try_reserve_exact(nodes).is_err()
        || code.call_keywords.try_reserve_exact(nodes).is_err()
        || code.cell_operands.try_reserve_exact(nodes).is_err()
        || code.contract_operands.try_reserve_exact(nodes).is_err()
        || code.field_operands.try_reserve_exact(nodes).is_err()
        || code.handlers.try_reserve_exact(nodes).is_err()
        || code.error_scope_operands.try_reserve_exact(nodes).is_err()
        || code
            .source_lines
            .try_reserve_exact(instruction_capacity)
            .is_err()
        || code
            .statement_starts
            .try_reserve_exact(instruction_capacity.div_ceil(64))
            .is_err()
    {
        session.meter.release_scratch(base);
        return Err(Error::internal("code buffer allocation failed"));
    }
    for _ in 0..instruction_capacity.div_ceil(64) {
        if let Err(error) = session.work(1) {
            session.meter.release_scratch(base);
            return Err(error);
        }
        code.statement_starts.push(0);
    }
    let actual = CODE_OVERHEAD_BYTES
        + code.instructions.capacity() as u64 * INSTRUCTION_BYTES
        + code.constants.capacity() as u64 * CONSTANT_SLOT_BYTES
        + code.variables.capacity() as u64 * VARIABLE_SLOT_BYTES
        + code.variable_registers.capacity() as u64 * VARIABLE_REGISTER_BYTES
        + code.native_arguments.capacity() as u64 * NATIVE_ARGUMENT_BYTES
        + code.call_operands.capacity() as u64 * CALL_OPERAND_BYTES
        + code.call_keywords.capacity() as u64 * KEYWORD_SLOT_BYTES
        + code.cell_operands.capacity() as u64 * NATIVE_ARGUMENT_BYTES
        + code.contract_operands.capacity() as u64 * size_of::<ContractOperand>() as u64
        + code.field_operands.capacity() as u64 * size_of::<FieldOperand>() as u64
        + code.handlers.capacity() as u64 * size_of::<ExceptionHandler>() as u64
        + code.error_scope_operands.capacity() as u64 * NATIVE_ARGUMENT_BYTES
        + code.source_lines.capacity() as u64 * 4
        + code.statement_starts.capacity() as u64 * 8;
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
    let tokens = lex(source, session).map_err(|error| session.locate_error(source, error))?;
    let mut parser = Parser {
        source,
        tokens: &tokens,
        position: 0,
        depth: 0,
        loop_depth: 0,
        function_depth: 0,
        nodes: 0,
        session,
    };
    let token = parser.token();
    parser.session.note_error_position(token.line, token.start);
    let (statements, nodes) = match parser.parse() {
        Ok(parsed) => parsed,
        Err(error) => return Err(parser.session.locate_error(source, error)),
    };
    let (code, receipts) =
        reserve_code(nodes, session).map_err(|error| session.locate_error(source, error))?;
    let mut generator = CodeGenerator {
        session,
        code,
        receipts,
        loops: Vec::new(),
        comprehension_scopes: Vec::new(),
        globals: Some(Vec::new()),
        outer_scopes: Vec::new(),
        global_declarations: Vec::new(),
        nonlocal_declarations: Vec::new(),
        captures: Vec::new(),
        labels: Vec::new(),
        capture_labels: Vec::new(),
        in_function: false,
        current_line: 0,
        statement_pending: false,
        error_scopes: Vec::new(),
    };
    let generated: Result<(), Error> = (|| {
        generator.predeclare_declarations(&statements)?;
        generator.predeclare_root_globals(&statements)?;
        generator.validate_declaration_order(&statements, &[])?;
        generator.predeclare_statements(&statements)?;
        generator.statements(&statements)?;
        generator.emit(Instruction::Stop)?;
        let receipt = compute_liveness(&mut generator.code, generator.session)?;
        generator.receipts.push(receipt);
        let metadata_bytes = generator.session.metadata.storage_bytes();
        if metadata_bytes != 0 {
            let receipt = generator.session.allocate_persistent(metadata_bytes)?;
            generator.receipts.push(receipt);
        }
        Ok(())
    })();
    if let Err(error) = generated {
        if error.kind == ErrorKind::SyntaxError && generator.current_line != 0 {
            generator.session.error_line = generator.current_line;
            generator.session.error_offset = None;
        }
        let error = generator.session.locate_error(source, error);
        for value in generator.code.constants.drain(..) {
            generator.session.meter.release_value(value)?;
        }
        for function in &mut generator.session.functions {
            for value in function.code.constants.drain(..) {
                generator.session.meter.release_value(value)?;
            }
        }
        for receipt in generator.receipts.drain(..) {
            generator.session.meter.release_scratch(receipt);
        }
        for receipt in generator.session.diagnostic_receipts.drain(..) {
            generator.session.meter.release_scratch(receipt);
        }
        generator.session.release_temporary();
        return Err(error);
    }
    generator.session.release_temporary();
    generator
        .receipts
        .append(&mut generator.session.diagnostic_receipts);
    Ok(CompiledProgram {
        identity: generator.session.identity,
        metadata: std::mem::take(&mut generator.session.metadata),
        code: generator.code,
        functions: std::mem::take(&mut generator.session.functions),
        diagnostic_names: std::mem::take(&mut generator.session.diagnostic_names),
        receipts: generator.receipts,
        history: MeteredVec::default(),
        compile_work: generator.session.work_used,
        constant_unit: 0,
    })
}

impl Meter<'_> {
    pub fn compile_module(
        &mut self,
        source: &str,
        metadata: crate::module::ModuleMetadata,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        let owner = self.current_account();
        let persistent_route = self.route.clone();
        let mut meter = self.reborrow();
        let identity = meter.next_code_identity();
        let mut session = CompileSession::nested(
            meter,
            owner,
            identity,
            limits,
            source.len(),
            persistent_route,
        )?;
        session.set_metadata(metadata);
        match compile_inner(source, &mut session) {
            Ok(program) => Ok(program),
            Err(error) => {
                session.release_temporary();
                Err(error)
            }
        }
    }

    pub fn compile_nested(
        &mut self,
        source: &str,
        limits: CompileLimits,
        resource_limits: ResourceLimits,
    ) -> Result<(AccountId, CompiledProgram), Error> {
        self.compile_nested_with_metadata(
            source,
            ModuleMetadata::default(),
            limits,
            resource_limits,
        )
    }

    pub fn compile_nested_with_metadata(
        &mut self,
        source: &str,
        metadata: ModuleMetadata,
        limits: CompileLimits,
        resource_limits: ResourceLimits,
    ) -> Result<(AccountId, CompiledProgram), Error> {
        let owner = self.current_account();
        let (child, persistent_route) = self.create_nested_target(resource_limits)?;
        let mut meter = self.reborrow();
        let identity = meter.next_code_identity();
        let mut session = match CompileSession::nested(
            meter,
            owner,
            identity,
            limits,
            source.len(),
            persistent_route,
        ) {
            Ok(session) => session,
            Err(error) => {
                self.retire_nested_target(child)?;
                return Err(error);
            }
        };
        session.set_metadata(metadata);
        match compile_inner(source, &mut session) {
            Ok(program) => Ok((child, program)),
            Err(error) => {
                session.release_temporary();
                drop(session);
                self.retire_nested_target(child)?;
                Err(error)
            }
        }
    }
    pub fn compile_exec(
        &mut self,
        target: crate::heap::Handle,
        source: &str,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        let owner = self.current_account();
        let persistent_route = self.vm_target_route(target)?;
        let mut meter = self.reborrow();
        let identity = meter.next_code_identity();
        let mut session = CompileSession::nested(
            meter,
            owner,
            identity,
            limits,
            source.len(),
            persistent_route,
        )?;
        session.exec_mode = true;
        match compile_inner(source, &mut session) {
            Ok(program) => Ok(program),
            Err(error) => {
                session.release_temporary();
                Err(error)
            }
        }
    }
}

impl Kernel {
    pub fn compile_root(
        &mut self,
        account: AccountId,
        source: &str,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        self.compile_root_with_metadata(account, source, ModuleMetadata::default(), limits)
    }

    pub fn compile_root_with_metadata(
        &mut self,
        account: AccountId,
        source: &str,
        metadata: ModuleMetadata,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        let route: AccountRoute = self.route(&[account])?;
        let mut meter = self.meter(route);
        let identity = meter.next_code_identity();
        let mut session = CompileSession::new(meter, account, identity, limits, source.len())?;
        session.set_metadata(metadata);
        match compile_inner(source, &mut session) {
            Ok(program) => Ok(program),
            Err(error) => {
                session.release_temporary();
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod liveness_tests {
    use super::*;
    use crate::accounting::ResourceLimits;
    use crate::value::Value;

    fn measured_work(register_count: u32, operands: usize) -> u64 {
        let mut kernel = Kernel::new(ResourceLimits::default());
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let meter = kernel.meter(route);
        let mut session =
            CompileSession::new(meter, root, CodeIdentity(0), CompileLimits::default(), 0).unwrap();
        let mut code = CodeUnit {
            instructions: vec![
                Instruction::BuildSequence {
                    dst: 0,
                    kind: crate::value::SequenceKind::List,
                    elements_start: 0,
                    elements_len: operands as u32,
                },
                Instruction::LoadConst {
                    dst: 1,
                    constant: 0,
                },
                Instruction::Stop,
            ],
            constants: vec![Value::None],
            variables: Vec::new(),
            variable_registers: Vec::new(),
            native_arguments: vec![0; operands],
            call_operands: Vec::new(),
            call_keywords: Vec::new(),
            cell_operands: Vec::new(),
            contract_operands: Vec::new(),
            field_operands: Vec::new(),
            handlers: Vec::new(),
            error_scope_operands: Vec::new(),
            source_lines: vec![0; 3],
            statement_starts: vec![0; 1],
            live_registers: Vec::new(),
            live_words: 0,
            register_count,
            iterator_count: 0,
            error_count: 0,
        };
        let receipt = compute_liveness(&mut code, &mut session).unwrap();
        let work = session.work_used();
        session.meter.release_scratch(receipt);
        session.release_temporary();
        assert_eq!(session.meter.live_heap_bytes(root).unwrap(), 0);
        work
    }

    #[test]
    fn bitmap_initialization_merges_and_operand_reads_have_exact_costs() {
        assert_eq!(measured_work(2, 4), 34);
        assert_eq!(measured_work(130, 4), 74);
    }
}
