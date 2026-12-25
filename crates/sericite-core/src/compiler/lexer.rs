use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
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
    Whitespace,
    Comment,
    PhysicalNewline,
    Error,
    Question,
}

impl TokenKind {
    pub fn code(self) -> u8 {
        match self {
            Self::Name => 1,
            Self::Integer => 2,
            Self::Float => 3,
            Self::String => 4,
            Self::FString => 5,
            Self::Equal => 6,
            Self::EqualEqual => 7,
            Self::NotEqual => 8,
            Self::Less => 9,
            Self::LessEqual => 10,
            Self::Greater => 11,
            Self::GreaterEqual => 12,
            Self::Plus => 13,
            Self::PlusEqual => 14,
            Self::Minus => 15,
            Self::MinusEqual => 16,
            Self::Arrow => 17,
            Self::Star => 18,
            Self::StarEqual => 19,
            Self::DoubleStar => 20,
            Self::DoubleStarEqual => 21,
            Self::DoubleSlash => 22,
            Self::DoubleSlashEqual => 23,
            Self::Slash => 24,
            Self::SlashEqual => 25,
            Self::Percent => 26,
            Self::PercentEqual => 27,
            Self::LeftParen => 28,
            Self::RightParen => 29,
            Self::LeftBracket => 30,
            Self::RightBracket => 31,
            Self::LeftBrace => 32,
            Self::RightBrace => 33,
            Self::Dot => 34,
            Self::At => 35,
            Self::Comma => 36,
            Self::Colon => 37,
            Self::Semicolon => 38,
            Self::Newline => 39,
            Self::Indent => 40,
            Self::Dedent => 41,
            Self::End => 42,
            Self::Whitespace => 43,
            Self::Comment => 44,
            Self::PhysicalNewline => 45,
            Self::Error => 46,
            Self::Question => 47,
        }
    }

    pub fn is_parser(self) -> bool {
        !matches!(
            self,
            Self::Whitespace | Self::Comment | Self::PhysicalNewline | Self::Error
        )
    }

    pub fn is_synthetic(self) -> bool {
        matches!(self, Self::Indent | Self::Dedent | Self::End)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub start: usize,
    pub end: usize,
    pub line: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LexMode {
    Strict,
    Analysis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LexDiagnosticKind {
    TokenError,
    IndentError,
    ErrorToken,
    IncompleteLiteral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LexDiagnostic {
    pub kind: LexDiagnosticKind,
    pub start: usize,
    pub end: usize,
    pub line: u32,
}

#[derive(Debug)]
pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<LexDiagnostic>,
    pub delimiter_depth: usize,
}

impl LexOutput {
    fn parser_tokens(mut self) -> Vec<Token> {
        self.tokens.retain(|token| token.kind.is_parser());
        self.tokens
    }
}

pub(super) fn push_token(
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

pub(super) fn scan_number(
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

pub(super) fn scan_identifier(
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

pub(super) fn scan_newline(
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

pub(super) fn scan_string(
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

fn push_trivia(
    tokens: &mut Vec<Token>,
    token: Token,
    mode: LexMode,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    if mode == LexMode::Analysis && token.start < token.end {
        push_token(tokens, token, session)?;
    }
    Ok(())
}

fn record_diagnostic(
    diagnostics: &mut Vec<LexDiagnostic>,
    kind: LexDiagnosticKind,
    start: usize,
    end: usize,
    line: u32,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    session.push_temporary(
        diagnostics,
        LexDiagnostic {
            kind,
            start,
            end,
            line,
        },
    )
}

struct ScannedToken {
    start: usize,
    line: u32,
    kind: TokenKind,
    result: Result<(), Error>,
}

fn is_incomplete_literal(error: &Error, source: &[u8]) -> bool {
    if !error.text().contains("unterminated") {
        return false;
    }
    let prefix = usize::from(matches!(source.first(), Some(b'f' | b'F')));
    let Some(&quote) = source.get(prefix) else {
        return false;
    };
    let triple = source.get(prefix + 1) == Some(&quote) && source.get(prefix + 2) == Some(&quote);
    triple || source.ends_with(b"\\")
}

fn push_scanned_token(
    tokens: &mut Vec<Token>,
    diagnostics: &mut Vec<LexDiagnostic>,
    bytes: &[u8],
    position: &mut usize,
    scanned: ScannedToken,
    mode: LexMode,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    match scanned.result {
        Ok(()) => push_token(
            tokens,
            Token {
                line: scanned.line,
                kind: scanned.kind,
                start: scanned.start,
                end: *position,
            },
            session,
        ),
        Err(error) if mode == LexMode::Strict || error.kind != ErrorKind::SyntaxError => Err(error),
        Err(error) => {
            let diagnostic = if is_incomplete_literal(&error, &bytes[scanned.start..*position]) {
                LexDiagnosticKind::IncompleteLiteral
            } else {
                LexDiagnosticKind::TokenError
            };
            if *position == scanned.start {
                let width = decode_codepoint(bytes, *position)
                    .map(|(_, width)| width)
                    .unwrap_or(1);
                session.work(width as u64)?;
                *position += width;
            }
            record_diagnostic(
                diagnostics,
                diagnostic,
                scanned.start,
                *position,
                scanned.line,
                session,
            )?;
            push_token(
                tokens,
                Token {
                    line: scanned.line,
                    kind: TokenKind::Error,
                    start: scanned.start,
                    end: *position,
                },
                session,
            )
        }
    }
}

pub(super) fn lex(source: &str, session: &mut CompileSession<'_>) -> Result<Vec<Token>, Error> {
    lex_region(source, session, 1, true, OriginMap::root())
}

pub(super) fn lex_region(
    source: &str,
    session: &mut CompileSession<'_>,
    initial_line: u32,
    line_start: bool,
    origin: OriginMap,
) -> Result<Vec<Token>, Error> {
    lex_region_mode(
        source,
        session,
        initial_line,
        line_start,
        LexMode::Strict,
        origin,
    )
    .map(LexOutput::parser_tokens)
}

pub fn lex_analysis(source: &str, session: &mut CompileSession<'_>) -> Result<LexOutput, Error> {
    lex_region_mode(
        source,
        session,
        1,
        true,
        LexMode::Analysis,
        OriginMap::root(),
    )
}

fn lex_region_mode(
    source: &str,
    session: &mut CompileSession<'_>,
    initial_line: u32,
    mut line_start: bool,
    mode: LexMode,
    origin: OriginMap,
) -> Result<LexOutput, Error> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut diagnostics = Vec::new();
    let mut position = 0;
    let mut line: u32 = initial_line;
    let mut indents = vec![0];
    let mut delimiter_depth = 0_usize;
    while position < bytes.len() {
        session.note_error_position(line, origin.offset(position));
        if line_start {
            let line_offset = position;
            while matches!(bytes.get(position), Some(b' ' | b'\t')) {
                if bytes[position] == b'\t' && delimiter_depth == 0 {
                    if mode == LexMode::Strict {
                        return Err(Error::syntax("tabs cannot indent a block"));
                    }
                    record_diagnostic(
                        &mut diagnostics,
                        LexDiagnosticKind::IndentError,
                        position,
                        position + 1,
                        line,
                        session,
                    )?;
                }
                session.work(1)?;
                position += 1;
            }
            let indentation = position - line_offset;
            push_trivia(
                &mut tokens,
                Token {
                    line,
                    kind: TokenKind::Whitespace,
                    start: line_offset,
                    end: position,
                },
                mode,
                session,
            )?;
            match bytes.get(position) {
                Some(b'\n' | b'\r' | b'#') | None => {
                    line_start = false;
                }
                Some(_) => {
                    line_start = false;
                    if delimiter_depth == 0 {
                        let current = *indents
                            .last()
                            .ok_or_else(|| Error::internal("indentation stack is empty"))?;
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
                            while indentation
                                < *indents
                                    .last()
                                    .ok_or_else(|| Error::internal("indentation stack is empty"))?
                            {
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
                            if indentation
                                != *indents
                                    .last()
                                    .ok_or_else(|| Error::internal("indentation stack is empty"))?
                            {
                                if mode == LexMode::Strict {
                                    return Err(Error::syntax("inconsistent indentation"));
                                }
                                record_diagnostic(
                                    &mut diagnostics,
                                    LexDiagnosticKind::IndentError,
                                    line_offset,
                                    position,
                                    line,
                                    session,
                                )?;
                                session.allocate_temporary(4)?;
                                indents.push(indentation);
                            }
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
            b' ' | b'\t' => {
                while matches!(bytes.get(position), Some(b' ' | b'\t')) {
                    session.work(1)?;
                    position += 1;
                }
                push_trivia(
                    &mut tokens,
                    Token {
                        line,
                        kind: TokenKind::Whitespace,
                        start,
                        end: position,
                    },
                    mode,
                    session,
                )?;
            }
            b'#' => {
                while position < bytes.len() && !matches!(bytes[position], b'\r' | b'\n') {
                    session.work(1)?;
                    position += 1;
                }
                push_trivia(
                    &mut tokens,
                    Token {
                        line,
                        kind: TokenKind::Comment,
                        start,
                        end: position,
                    },
                    mode,
                    session,
                )?;
            }
            b'\r' | b'\n' => {
                let token_line = line;
                scan_newline(bytes, &mut position, &mut line, session)?;
                line_start = true;
                if delimiter_depth == 0 {
                    push_token(
                        &mut tokens,
                        Token {
                            line: token_line,
                            kind: TokenKind::Newline,
                            start,
                            end: position,
                        },
                        session,
                    )?;
                } else {
                    push_trivia(
                        &mut tokens,
                        Token {
                            line: token_line,
                            kind: TokenKind::PhysicalNewline,
                            start,
                            end: position,
                        },
                        mode,
                        session,
                    )?;
                }
            }
            b'f' | b'F' if matches!(bytes.get(position + 1), Some(b'\'' | b'"')) => {
                let token_line = line;
                let max_depth = session.max_syntax_nesting();
                let result = fstring::scan(source, &mut position, &mut line, max_depth, session);
                push_scanned_token(
                    &mut tokens,
                    &mut diagnostics,
                    bytes,
                    &mut position,
                    ScannedToken {
                        start,
                        line: token_line,
                        kind: TokenKind::FString,
                        result,
                    },
                    mode,
                    session,
                )?;
            }
            b'\'' | b'"' => {
                let token_line = line;
                let result = scan_string(bytes, &mut position, &mut line, session);
                push_scanned_token(
                    &mut tokens,
                    &mut diagnostics,
                    bytes,
                    &mut position,
                    ScannedToken {
                        start,
                        line: token_line,
                        kind: TokenKind::String,
                        result,
                    },
                    mode,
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
                let result = scan_number(bytes, &mut position, session, false);
                match result {
                    Ok(kind) => push_token(
                        &mut tokens,
                        Token {
                            line,
                            kind,
                            start,
                            end: position,
                        },
                        session,
                    )?,
                    Err(error)
                        if mode == LexMode::Strict || error.kind != ErrorKind::SyntaxError =>
                    {
                        return Err(error);
                    }
                    Err(_) => {
                        record_diagnostic(
                            &mut diagnostics,
                            LexDiagnosticKind::TokenError,
                            start,
                            position,
                            line,
                            session,
                        )?;
                        push_token(
                            &mut tokens,
                            Token {
                                line,
                                kind: TokenKind::Error,
                                start,
                                end: position,
                            },
                            session,
                        )?;
                    }
                }
            }
            b'.' if bytes.get(position + 1).is_some_and(u8::is_ascii_digit) => {
                let result = scan_number(bytes, &mut position, session, true);
                match result {
                    Ok(kind) => push_token(
                        &mut tokens,
                        Token {
                            line,
                            kind,
                            start,
                            end: position,
                        },
                        session,
                    )?,
                    Err(error)
                        if mode == LexMode::Strict || error.kind != ErrorKind::SyntaxError =>
                    {
                        return Err(error);
                    }
                    Err(_) => {
                        record_diagnostic(
                            &mut diagnostics,
                            LexDiagnosticKind::TokenError,
                            start,
                            position,
                            line,
                            session,
                        )?;
                        push_token(
                            &mut tokens,
                            Token {
                                line,
                                kind: TokenKind::Error,
                                start,
                                end: position,
                            },
                            session,
                        )?;
                    }
                }
            }
            b'=' | b'!' | b'<' | b'>' | b'+' | b'-' | b'*' | b'/' | b'%' | b'(' | b')' | b'.'
            | b'@' | b',' | b':' | b';' | b'[' | b']' | b'{' | b'}' | b'?' => {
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
                    b'!' if mode == LexMode::Strict => {
                        return Err(Error::syntax("expected '=' after '!'"));
                    }
                    b'!' => {
                        record_diagnostic(
                            &mut diagnostics,
                            LexDiagnosticKind::ErrorToken,
                            start,
                            position,
                            line,
                            session,
                        )?;
                        TokenKind::Error
                    }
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
                    b'?' => TokenKind::Question,
                    _ => TokenKind::Semicolon,
                };
                match kind {
                    TokenKind::LeftParen | TokenKind::LeftBracket | TokenKind::LeftBrace => {
                        delimiter_depth += 1;
                    }
                    TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace => {
                        delimiter_depth = delimiter_depth.saturating_sub(1);
                    }
                    _ => {}
                }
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
            _ if mode == LexMode::Strict => {
                return Err(Error::syntax("unsupported character in minimal compiler"));
            }
            _ => {
                let width = decode_codepoint(bytes, position)
                    .map(|(_, width)| width)
                    .unwrap_or(1);
                session.work(width as u64)?;
                position += width;
                record_diagnostic(
                    &mut diagnostics,
                    LexDiagnosticKind::ErrorToken,
                    start,
                    position,
                    line,
                    session,
                )?;
                push_token(
                    &mut tokens,
                    Token {
                        line,
                        kind: TokenKind::Error,
                        start,
                        end: position,
                    },
                    session,
                )?;
            }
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
    Ok(LexOutput {
        tokens,
        diagnostics,
        delimiter_depth,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_session<T>(source: &str, operation: impl FnOnce(&mut CompileSession<'_>) -> T) -> T {
        with_session_limits(source, CompileLimits::default(), operation)
    }

    fn with_session_limits<T>(
        source: &str,
        limits: CompileLimits,
        operation: impl FnOnce(&mut CompileSession<'_>) -> T,
    ) -> T {
        let mut kernel = Kernel::new(ResourceLimits::default());
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let identity = meter.next_code_identity();
        let mut session = CompileSession::new(meter, root, identity, limits, source.len()).unwrap();
        let result = operation(&mut session);
        session.release_temporary();
        result
    }

    fn assert_lossless(source: &str, output: &LexOutput) {
        let mut position = 0;
        for token in output
            .tokens
            .iter()
            .filter(|token| !token.kind.is_synthetic())
        {
            assert_eq!(token.start, position, "token gap in {source:?}");
            assert!(token.end > token.start, "empty token in {source:?}");
            assert!(source.is_char_boundary(token.start));
            assert!(source.is_char_boundary(token.end));
            position = token.end;
        }
        assert_eq!(position, source.len(), "token suffix missing in {source:?}");
    }

    #[test]
    fn analysis_is_lossless_across_trivia_and_implicit_newlines() {
        let source = "if True:\n    # note\n    values = (1,\n        2)  # tail\n";
        let output = with_session(source, |session| lex_analysis(source, session).unwrap());
        assert_lossless(source, &output);
        assert!(
            output
                .tokens
                .iter()
                .any(|token| token.kind == TokenKind::Comment)
        );
        assert!(
            output
                .tokens
                .iter()
                .any(|token| token.kind == TokenKind::PhysicalNewline)
        );
        assert_eq!(output.delimiter_depth, 0);
    }

    #[test]
    fn analysis_projects_to_the_strict_token_stream() {
        let source = "if True:\n    values = (1,\n        2)  # tail\n";
        let strict = with_session(source, |session| lex(source, session).unwrap());
        let output = with_session(source, |session| lex_analysis(source, session).unwrap());
        let projected: Vec<Token> = output
            .tokens
            .iter()
            .copied()
            .filter(|token| token.kind.is_parser())
            .collect();
        assert_eq!(projected, strict);
        assert_lossless(source, &output);
    }

    #[test]
    fn question_is_a_lossless_parser_token_with_an_appended_sca1_code() {
        let source = "value: ?int = None\n";
        let strict = with_session(source, |session| lex(source, session).unwrap());
        let output = with_session(source, |session| lex_analysis(source, session).unwrap());
        assert!(strict.iter().any(|token| token.kind == TokenKind::Question));
        assert!(
            output
                .tokens
                .iter()
                .any(|token| token.kind == TokenKind::Question)
        );
        assert_lossless(source, &output);
        assert_eq!(TokenKind::Error.code(), 46);
        assert_eq!(TokenKind::Question.code(), 47);
    }

    #[test]
    fn analysis_recovers_from_local_lexical_errors() {
        let source = "value = 1e+\n! $\n\tbad = 'open\nnext = 2\n";
        let output = with_session(source, |session| lex_analysis(source, session).unwrap());
        assert_lossless(source, &output);
        for kind in [
            LexDiagnosticKind::TokenError,
            LexDiagnosticKind::ErrorToken,
            LexDiagnosticKind::IndentError,
        ] {
            assert!(output.diagnostics.iter().any(|item| item.kind == kind));
        }
        assert!(output.tokens.iter().any(|token| {
            token.kind == TokenKind::Name
                && token.start < token.end
                && &source[token.start..token.end] == "next"
        }));
    }

    #[test]
    fn analysis_does_not_recover_from_resource_exhaustion() {
        let source = "value = 1e+\n";
        let limits = CompileLimits {
            max_compile_work: 1,
            ..CompileLimits::default()
        };
        let error = with_session_limits(source, limits, |session| {
            lex_analysis(source, session).err().unwrap()
        });
        assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
    }

    #[test]
    fn analysis_reports_open_delimiters_and_atomic_fstrings() {
        let source = "values = ([f\"hello {name}\"]\n";
        let output = with_session(source, |session| lex_analysis(source, session).unwrap());
        assert_lossless(source, &output);
        assert_eq!(output.delimiter_depth, 1);
        assert!(
            output
                .tokens
                .iter()
                .any(|token| token.kind == TokenKind::FString)
        );
    }
}
