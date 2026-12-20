#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented
)]

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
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
pub(crate) struct Token {
    pub(super) kind: TokenKind,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) line: u32,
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

pub(super) fn lex(source: &str, session: &mut CompileSession<'_>) -> Result<Vec<Token>, Error> {
    lex_region(source, session, 1, true)
}

pub(super) fn lex_region(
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
    let mut delimiter_depth = 0_usize;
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
                Some(b'\t') if delimiter_depth == 0 => {
                    return Err(Error::syntax("tabs cannot indent a block"));
                }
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
                                return Err(Error::syntax("inconsistent indentation"));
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
                if delimiter_depth == 0 {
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
                }
                line = line
                    .checked_add(1)
                    .ok_or_else(|| Error::syntax("source line count overflow"))?;
            }
            b'f' | b'F' if matches!(bytes.get(position + 1), Some(b'\'' | b'"')) => {
                let token_line = line;
                let max_depth = session.max_syntax_nesting();
                fstring::scan(source, &mut position, &mut line, max_depth, session)?;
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
