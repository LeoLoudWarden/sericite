use crate::accounting::PrimitiveContext;
use crate::compiler::CompileSession;
use crate::error::{Error, ResourceKind};
use crate::heap::decode_codepoint;

#[derive(Debug, Clone, Copy)]
pub(crate) struct OriginMap {
    root_start: usize,
}

impl OriginMap {
    pub(crate) fn root() -> Self {
        Self { root_start: 0 }
    }

    pub(crate) fn new(root_start: usize) -> Self {
        Self { root_start }
    }

    pub(crate) fn offset(self, local: usize) -> usize {
        self.root_start + local
    }

    pub(crate) fn slice(self, start: usize) -> Self {
        Self::new(self.offset(start))
    }
}

#[derive(Debug)]
pub(crate) struct SourceRegion {
    pub text: String,
    pub origin: OriginMap,
}

#[derive(Debug)]
pub(crate) struct RawExpression {
    pub source: String,
    pub origin: OriginMap,
}

#[derive(Debug)]
pub(crate) enum RawPart {
    Text(String),
    Expression(RawExpression),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Conversion {
    Default,
    Str,
    Repr,
    Ascii,
}

#[derive(Debug)]
pub(crate) struct Metadata {
    pub source: SourceRegion,
    pub conversion: Conversion,
    pub debug: Option<String>,
    pub spec: Option<Vec<RawPart>>,
}

enum ScanFrame {
    Formatted {
        quote: u8,
        delimiter: usize,
        depth: u32,
    },
    Expression {
        delimiter: usize,
        depth: u32,
        delimiters: Vec<u8>,
        in_spec: bool,
    },
}

struct Scanner<'a, 'session, 'meter> {
    bytes: &'a [u8],
    max_depth: u32,
    charge_work: bool,
    session: &'session mut CompileSession<'meter>,
}

impl Scanner<'_, '_, '_> {
    fn push<T>(&mut self, values: &mut Vec<T>, value: T) -> Result<(), Error> {
        self.session.push_temporary(values, value)
    }

    fn consume(&mut self, position: &mut usize, width: usize) -> Result<(), Error> {
        if self.charge_work {
            self.session.work(width as u64)?;
        }
        *position += width;
        Ok(())
    }

    fn codepoint(&mut self, position: &mut usize) -> Result<(), Error> {
        let (_, width) = decode_codepoint(self.bytes, *position)
            .ok_or_else(|| Error::syntax("invalid UTF-8 in f-string"))?;
        self.consume(position, width)
    }

    fn newline(
        &mut self,
        position: &mut usize,
        line: &mut u32,
        delimiter: usize,
    ) -> Result<(), Error> {
        if delimiter == 1 {
            return Err(Error::syntax("unterminated single-line f-string"));
        }
        if self.bytes.get(*position) == Some(&b'\r') {
            self.consume(position, 1)?;
        }
        if self.bytes.get(*position) == Some(&b'\n') {
            self.consume(position, 1)?;
        }
        *line = line
            .checked_add(1)
            .ok_or_else(|| Error::syntax("source line count overflow"))?;
        Ok(())
    }

    fn plain_string(&mut self, position: &mut usize, line: &mut u32) -> Result<(), Error> {
        let quote = self.bytes[*position];
        let delimiter = if self.bytes.get(*position + 1) == Some(&quote)
            && self.bytes.get(*position + 2) == Some(&quote)
        {
            3
        } else {
            1
        };
        for _ in 0..delimiter {
            self.consume(position, 1)?;
        }
        while *position < self.bytes.len() {
            if self.bytes[*position] == quote
                && (delimiter == 1
                    || (self.bytes.get(*position + 1) == Some(&quote)
                        && self.bytes.get(*position + 2) == Some(&quote)))
            {
                for _ in 0..delimiter {
                    self.consume(position, 1)?;
                }
                return Ok(());
            }
            if self.bytes[*position] == b'\\' {
                self.consume(position, 1)?;
                if *position >= self.bytes.len() {
                    return Err(Error::syntax("unterminated string escape"));
                }
                if matches!(self.bytes[*position], b'\r' | b'\n') {
                    self.newline(position, line, 3)?;
                } else {
                    self.codepoint(position)?;
                }
            } else if matches!(self.bytes[*position], b'\r' | b'\n') {
                self.newline(position, line, delimiter)?;
            } else {
                self.codepoint(position)?;
            }
        }
        Err(Error::syntax("unterminated string in f-string"))
    }

    fn start_formatted(
        &mut self,
        position: &mut usize,
        frames: &mut Vec<ScanFrame>,
        depth: u32,
    ) -> Result<(), Error> {
        if depth > self.max_depth {
            return Err(Error::compile_resource(
                ResourceKind::SyntaxNesting,
                "f-string nesting limit exceeded",
            ));
        }
        if matches!(self.bytes.get(*position), Some(b'f' | b'F')) {
            self.consume(position, 1)?;
        }
        let quote = *self
            .bytes
            .get(*position)
            .ok_or_else(|| Error::syntax("expected an f-string quote"))?;
        let delimiter = if self.bytes.get(*position + 1) == Some(&quote)
            && self.bytes.get(*position + 2) == Some(&quote)
        {
            3
        } else {
            1
        };
        for _ in 0..delimiter {
            self.consume(position, 1)?;
        }
        self.push(
            frames,
            ScanFrame::Formatted {
                quote,
                delimiter,
                depth,
            },
        )?;
        Ok(())
    }

    fn run_frames(
        &mut self,
        position: &mut usize,
        line: &mut u32,
        frames: &mut Vec<ScanFrame>,
    ) -> Result<(), Error> {
        while !frames.is_empty() {
            if *position >= self.bytes.len() {
                return Err(match frames.last() {
                    Some(ScanFrame::Expression { .. }) => {
                        Error::syntax("unterminated f-string expression")
                    }
                    _ => Error::syntax("unterminated f-string"),
                });
            }
            match frames.last_mut() {
                Some(ScanFrame::Formatted {
                    quote,
                    delimiter,
                    depth,
                }) => {
                    let quote = *quote;
                    let delimiter = *delimiter;
                    let depth = *depth;
                    if self.bytes[*position] == quote
                        && (delimiter == 1
                            || (self.bytes.get(*position + 1) == Some(&quote)
                                && self.bytes.get(*position + 2) == Some(&quote)))
                    {
                        for _ in 0..delimiter {
                            self.consume(position, 1)?;
                        }
                        frames.pop();
                        continue;
                    }
                    match self.bytes[*position] {
                        b'\\' => {
                            self.consume(position, 1)?;
                            if *position >= self.bytes.len() {
                                return Err(Error::syntax("unterminated f-string escape"));
                            }
                            if matches!(self.bytes[*position], b'\r' | b'\n') {
                                self.newline(position, line, 3)?;
                            } else {
                                self.codepoint(position)?;
                            }
                        }
                        b'\r' | b'\n' => self.newline(position, line, delimiter)?,
                        b'{' | b'}' => {
                            let byte = self.bytes[*position];
                            self.consume(position, 1)?;
                            if self.bytes.get(*position) == Some(&byte) {
                                self.consume(position, 1)?;
                            } else if byte == b'{' {
                                self.push(
                                    frames,
                                    ScanFrame::Expression {
                                        delimiter,
                                        depth,
                                        delimiters: Vec::new(),
                                        in_spec: false,
                                    },
                                )?;
                            } else {
                                return Err(Error::syntax("unmatched '}' in f-string"));
                            }
                        }
                        _ => self.codepoint(position)?,
                    }
                }
                Some(ScanFrame::Expression {
                    delimiter,
                    depth,
                    delimiters,
                    in_spec,
                }) => {
                    let outer_delimiter = *delimiter;
                    let depth = *depth;
                    match self.bytes[*position] {
                        b'\'' | b'"' => self.plain_string(position, line)?,
                        b'f' | b'F'
                            if matches!(self.bytes.get(*position + 1), Some(b'\'' | b'"')) =>
                        {
                            self.start_formatted(position, frames, depth + 1)?;
                        }
                        b':' if delimiters.is_empty() => {
                            *in_spec = true;
                            self.consume(position, 1)?;
                        }
                        b'#' if !*in_spec => {
                            while *position < self.bytes.len()
                                && !matches!(self.bytes[*position], b'\r' | b'\n')
                            {
                                self.consume(position, 1)?;
                            }
                        }
                        b'\r' | b'\n' => self.newline(position, line, outer_delimiter)?,
                        b'(' | b'[' | b'{' => {
                            if delimiters.len() >= self.max_depth as usize {
                                return Err(Error::compile_resource(
                                    ResourceKind::SyntaxNesting,
                                    "f-string expression nesting limit exceeded",
                                ));
                            }
                            self.push(
                                delimiters,
                                match self.bytes[*position] {
                                    b'(' => b')',
                                    b'[' => b']',
                                    _ => b'}',
                                },
                            )?;
                            self.consume(position, 1)?;
                        }
                        b')' | b']' | b'}' => {
                            if self.bytes[*position] == b'}' && delimiters.is_empty() {
                                self.consume(position, 1)?;
                                frames.pop();
                                continue;
                            }
                            if delimiters.pop() != Some(self.bytes[*position]) {
                                return Err(Error::syntax("mismatched delimiter in f-string"));
                            }
                            self.consume(position, 1)?;
                        }
                        _ => self.codepoint(position)?,
                    }
                }
                None => return Err(Error::internal("f-string scanner frame is missing")),
            }
        }
        Ok(())
    }

    fn expression(
        &mut self,
        position: &mut usize,
        line: &mut u32,
        delimiter: usize,
        depth: u32,
    ) -> Result<(), Error> {
        let checkpoint = self.session.temporary_checkpoint();
        let result = (|| {
            let mut frames = Vec::new();
            self.push(
                &mut frames,
                ScanFrame::Expression {
                    delimiter,
                    depth,
                    delimiters: Vec::new(),
                    in_spec: false,
                },
            )?;
            self.run_frames(position, line, &mut frames)
        })();
        self.session.release_temporary_since(checkpoint);
        result
    }

    fn formatted(&mut self, position: &mut usize, line: &mut u32, depth: u32) -> Result<(), Error> {
        let checkpoint = self.session.temporary_checkpoint();
        let result = (|| {
            let mut frames = Vec::new();
            self.start_formatted(position, &mut frames, depth)?;
            self.run_frames(position, line, &mut frames)
        })();
        self.session.release_temporary_since(checkpoint);
        result
    }
}

pub(crate) fn scan(
    source: &str,
    position: &mut usize,
    line: &mut u32,
    max_depth: u32,
    session: &mut CompileSession<'_>,
) -> Result<(), Error> {
    Scanner {
        bytes: source.as_bytes(),
        max_depth,
        charge_work: true,
        session,
    }
    .formatted(position, line, 0)
}

fn trimmed_region(source: &str, origin: OriginMap) -> SourceRegion {
    let start = source.len() - source.trim_start().len();
    let end = source.trim_end().len();
    SourceRegion {
        text: source[start..end].to_owned(),
        origin: origin.slice(start),
    }
}

fn split_spec(
    source: &str,
    origin: OriginMap,
    session: &mut CompileSession<'_>,
) -> Result<(SourceRegion, Option<SourceRegion>), Error> {
    let bytes = source.as_bytes();
    let mut position = 0;
    let mut line = 1;
    let mut delimiters = Vec::new();
    let mut scanner = Scanner {
        bytes,
        max_depth: u32::MAX,
        charge_work: false,
        session,
    };
    while position < bytes.len() {
        match bytes[position] {
            b'\'' | b'"' => scanner.plain_string(&mut position, &mut line)?,
            b'f' | b'F' if matches!(bytes.get(position + 1), Some(b'\'' | b'"')) => {
                scanner.formatted(&mut position, &mut line, 0)?;
            }
            b'(' | b'[' | b'{' => {
                scanner.push(
                    &mut delimiters,
                    match bytes[position] {
                        b'(' => b')',
                        b'[' => b']',
                        _ => b'}',
                    },
                )?;
                position += 1;
            }
            b')' | b']' | b'}' => {
                if delimiters.pop() != Some(bytes[position]) {
                    return Err(Error::syntax("mismatched delimiter in f-string"));
                }
                position += 1;
            }
            b':' if delimiters.is_empty() => {
                return Ok((
                    SourceRegion {
                        text: source[..position].to_owned(),
                        origin,
                    },
                    Some(SourceRegion {
                        text: source[position + 1..].to_owned(),
                        origin: origin.slice(position + 1),
                    }),
                ));
            }
            _ => position += 1,
        }
    }
    Ok((
        SourceRegion {
            text: source.to_owned(),
            origin,
        },
        None,
    ))
}

pub(crate) fn parse_metadata(
    raw: &RawExpression,
    session: &mut CompileSession<'_>,
) -> Result<Metadata, Error> {
    let (source, spec) = split_spec(&raw.source, raw.origin, session)?;
    let spec = spec
        .map(|region| parse_spec_parts(&region.text, region.origin, session))
        .transpose()?;
    let bytes = source.text.as_bytes();
    let mut position = 0;
    let mut line = 1;
    let mut delimiters = Vec::new();
    let mut debug = None;
    let mut scanner = Scanner {
        bytes,
        max_depth: u32::MAX,
        charge_work: false,
        session,
    };
    while position < bytes.len() {
        match bytes[position] {
            b'\'' | b'"' => scanner.plain_string(&mut position, &mut line)?,
            b'f' | b'F' if matches!(bytes.get(position + 1), Some(b'\'' | b'"')) => {
                scanner.formatted(&mut position, &mut line, 0)?;
            }
            b'(' | b'[' | b'{' => {
                scanner.push(
                    &mut delimiters,
                    match bytes[position] {
                        b'(' => b')',
                        b'[' => b']',
                        _ => b'}',
                    },
                )?;
                position += 1;
            }
            b')' | b']' | b'}' => {
                if delimiters.pop() != Some(bytes[position]) {
                    return Err(Error::syntax("mismatched delimiter in f-string"));
                }
                position += 1;
            }
            b'=' if delimiters.is_empty() => {
                let previous = bytes.get(position.wrapping_sub(1)).copied();
                let next = bytes.get(position + 1).copied();
                if next == Some(b'=') || matches!(previous, Some(b'=' | b'!' | b'<' | b'>')) {
                    position += 1;
                    continue;
                }
                if debug.replace(position).is_some() {
                    return Err(Error::syntax("multiple debug markers in f-string"));
                }
                position += 1;
            }
            b'!' if delimiters.is_empty() && bytes.get(position + 1) != Some(&b'=') => {
                let conversion = match bytes.get(position + 1) {
                    Some(b's') => Conversion::Str,
                    Some(b'r') => Conversion::Repr,
                    Some(b'a') => Conversion::Ascii,
                    _ => return Err(Error::syntax("unknown f-string conversion")),
                };
                if !bytes[position + 2..].is_ascii() {
                    return Err(Error::syntax("invalid f-string conversion suffix"));
                }
                if !bytes[position + 2..]
                    .iter()
                    .all(|byte| byte.is_ascii_whitespace())
                {
                    return Err(Error::syntax("content follows f-string conversion"));
                }
                let expression_end = debug.unwrap_or(position);
                let expression = trimmed_region(&source.text[..expression_end], source.origin);
                if expression.text.is_empty() {
                    return Err(Error::syntax("f-string conversion requires an expression"));
                }
                let debug_text = debug.map(|_| source.text[..position].to_owned());
                return Ok(Metadata {
                    source: expression,
                    conversion,
                    debug: debug_text,
                    spec,
                });
            }
            _ => {
                if debug.is_some()
                    && delimiters.is_empty()
                    && !bytes[position].is_ascii_whitespace()
                {
                    return Err(Error::syntax(
                        "expected a conversion or the end after debug '='",
                    ));
                }
                position += 1;
            }
        }
    }
    let expression_end = debug.unwrap_or(source.text.len());
    let expression = trimmed_region(&source.text[..expression_end], source.origin);
    if expression.text.is_empty() {
        return Err(Error::syntax("debug f-string requires an expression"));
    }
    let conversion = if debug.is_some() && spec.is_none() {
        Conversion::Repr
    } else {
        Conversion::Default
    };
    Ok(Metadata {
        source: expression,
        conversion,
        debug: debug.map(|_| source.text.to_owned()),
        spec,
    })
}

pub(crate) fn parse_parts(
    source: &str,
    origin: OriginMap,
    session: &mut CompileSession<'_>,
) -> Result<Vec<RawPart>, Error> {
    let bytes = source.as_bytes();
    let prefix = usize::from(matches!(bytes.first(), Some(b'f' | b'F')));
    let quote = *bytes
        .get(prefix)
        .ok_or_else(|| Error::syntax("invalid f-string literal"))?;
    let delimiter =
        if bytes.get(prefix + 1) == Some(&quote) && bytes.get(prefix + 2) == Some(&quote) {
            3
        } else {
            1
        };
    let start = prefix + delimiter;
    let end = bytes
        .len()
        .checked_sub(delimiter)
        .ok_or_else(|| Error::syntax("invalid f-string literal"))?;
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut position = start;
    let mut line = 1;
    while position < end {
        if bytes[position] == quote
            && (delimiter == 1
                || (bytes.get(position + 1) == Some(&quote)
                    && bytes.get(position + 2) == Some(&quote)))
        {
            break;
        }
        match bytes[position] {
            b'{' | b'}' => {
                let byte = bytes[position];
                position += 1;
                if bytes.get(position) == Some(&byte) {
                    text.push(byte as char);
                    position += 1;
                    continue;
                }
                if byte == b'}' {
                    return Err(Error::syntax("unmatched '}' in f-string"));
                }
                if !text.is_empty() {
                    session.push_temporary(&mut parts, RawPart::Text(std::mem::take(&mut text)))?;
                }
                let expression_start = position;
                Scanner {
                    bytes: &bytes[..end],
                    max_depth: u32::MAX,
                    charge_work: false,
                    session,
                }
                .expression(&mut position, &mut line, delimiter, 0)?;
                let expression_end = position - 1;
                let raw = std::str::from_utf8(&bytes[expression_start..expression_end])
                    .map_err(|_| Error::syntax("invalid UTF-8 in f-string expression"))?;
                session.push_temporary(
                    &mut parts,
                    RawPart::Expression(RawExpression {
                        source: raw.to_owned(),
                        origin: origin.slice(expression_start),
                    }),
                )?;
            }
            b'\\' => {
                text.push('\\');
                position += 1;
                let (_, width) = decode_codepoint(bytes, position)
                    .ok_or_else(|| Error::syntax("unterminated f-string escape"))?;
                let raw = std::str::from_utf8(&bytes[position..position + width])
                    .map_err(|_| Error::syntax("invalid UTF-8 in f-string escape"))?;
                text.push_str(raw);
                position += width;
            }
            b'\r' | b'\n' => {
                let newline = bytes[position];
                text.push(newline as char);
                position += 1;
                if newline == b'\r' && bytes.get(position) == Some(&b'\n') {
                    text.push('\n');
                    position += 1;
                }
                line = line
                    .checked_add(1)
                    .ok_or_else(|| Error::syntax("source line count overflow"))?;
            }
            _ => {
                let (_, width) = decode_codepoint(bytes, position)
                    .ok_or_else(|| Error::syntax("invalid UTF-8 in f-string"))?;
                let raw = std::str::from_utf8(&bytes[position..position + width])
                    .map_err(|_| Error::syntax("invalid UTF-8 in f-string"))?;
                text.push_str(raw);
                position += width;
            }
        }
    }
    if !text.is_empty() || parts.is_empty() {
        session.push_temporary(&mut parts, RawPart::Text(text))?;
    }
    Ok(parts)
}

pub(crate) fn parse_spec_parts(
    source: &str,
    origin: OriginMap,
    session: &mut CompileSession<'_>,
) -> Result<Vec<RawPart>, Error> {
    let bytes = source.as_bytes();
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut position = 0;
    let mut line = 1;
    while position < bytes.len() {
        match bytes[position] {
            b'{' | b'}' => {
                let byte = bytes[position];
                position += 1;
                if bytes.get(position) == Some(&byte) {
                    text.push(byte as char);
                    position += 1;
                    continue;
                }
                if byte == b'}' {
                    return Err(Error::syntax("unmatched '}' in format spec"));
                }
                if !text.is_empty() {
                    session.push_temporary(&mut parts, RawPart::Text(std::mem::take(&mut text)))?;
                }
                let expression_start = position;
                Scanner {
                    bytes,
                    max_depth: u32::MAX,
                    charge_work: false,
                    session,
                }
                .expression(&mut position, &mut line, 3, 0)?;
                let expression_end = position - 1;
                let raw = std::str::from_utf8(&bytes[expression_start..expression_end])
                    .map_err(|_| Error::syntax("invalid UTF-8 in dynamic format spec"))?;
                session.push_temporary(
                    &mut parts,
                    RawPart::Expression(RawExpression {
                        source: raw.to_owned(),
                        origin: origin.slice(expression_start),
                    }),
                )?;
            }
            b'\r' | b'\n' => {
                let newline = bytes[position];
                text.push(newline as char);
                position += 1;
                if newline == b'\r' && bytes.get(position) == Some(&b'\n') {
                    text.push('\n');
                    position += 1;
                }
                line = line
                    .checked_add(1)
                    .ok_or_else(|| Error::syntax("source line count overflow"))?;
            }
            _ => {
                let (_, width) = decode_codepoint(bytes, position)
                    .ok_or_else(|| Error::syntax("invalid UTF-8 in format spec"))?;
                let raw = std::str::from_utf8(&bytes[position..position + width])
                    .map_err(|_| Error::syntax("invalid UTF-8 in format spec"))?;
                text.push_str(raw);
                position += width;
            }
        }
    }
    if !text.is_empty() {
        session.push_temporary(&mut parts, RawPart::Text(text))?;
    }
    Ok(parts)
}
