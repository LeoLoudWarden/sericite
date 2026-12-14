use crate::compiler::Expression;
use crate::error::{Error, ResourceKind};
use crate::heap::decode_codepoint;

#[derive(Debug)]
pub(crate) struct RawExpression {
    pub source: String,
    pub line: u32,
}

#[derive(Debug)]
pub(crate) enum RawPart {
    Text(String),
    Expression(RawExpression),
}

#[derive(Debug)]
pub(crate) enum Part {
    Text(String),
    Expression(Expression),
}

struct Scanner<'a> {
    bytes: &'a [u8],
    max_depth: u32,
    work: &'a mut dyn FnMut(usize) -> Result<(), Error>,
}

impl Scanner<'_> {
    fn consume(&mut self, position: &mut usize, width: usize) -> Result<(), Error> {
        (self.work)(width)?;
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

    fn expression(
        &mut self,
        position: &mut usize,
        line: &mut u32,
        delimiter: usize,
        depth: u32,
    ) -> Result<(), Error> {
        let mut delimiters = Vec::new();
        while *position < self.bytes.len() {
            match self.bytes[*position] {
                b'\'' | b'"' => self.plain_string(position, line)?,
                b'f' | b'F' if matches!(self.bytes.get(*position + 1), Some(b'\'' | b'"')) => {
                    self.formatted(position, line, depth + 1)?;
                }
                b'#' => {
                    while *position < self.bytes.len()
                        && !matches!(self.bytes[*position], b'\r' | b'\n')
                    {
                        self.consume(position, 1)?;
                    }
                }
                b'\r' | b'\n' => self.newline(position, line, delimiter)?,
                b'(' | b'[' | b'{' => {
                    if delimiters.len() >= self.max_depth as usize {
                        return Err(Error::compile_resource(
                            ResourceKind::SyntaxNesting,
                            "f-string expression nesting limit exceeded",
                        ));
                    }
                    delimiters.push(match self.bytes[*position] {
                        b'(' => b')',
                        b'[' => b']',
                        _ => b'}',
                    });
                    self.consume(position, 1)?;
                }
                b')' | b']' | b'}' => {
                    if self.bytes[*position] == b'}' && delimiters.is_empty() {
                        self.consume(position, 1)?;
                        return Ok(());
                    }
                    if delimiters.pop() != Some(self.bytes[*position]) {
                        return Err(Error::syntax("mismatched delimiter in f-string"));
                    }
                    self.consume(position, 1)?;
                }
                _ => self.codepoint(position)?,
            }
        }
        Err(Error::syntax("unterminated f-string expression"))
    }

    fn formatted(&mut self, position: &mut usize, line: &mut u32, depth: u32) -> Result<(), Error> {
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
                        self.expression(position, line, delimiter, depth)?;
                    } else {
                        return Err(Error::syntax("unmatched '}' in f-string"));
                    }
                }
                _ => self.codepoint(position)?,
            }
        }
        Err(Error::syntax("unterminated f-string"))
    }
}

pub(crate) fn scan(
    source: &str,
    position: &mut usize,
    line: &mut u32,
    max_depth: u32,
    work: &mut dyn FnMut(usize) -> Result<(), Error>,
) -> Result<(), Error> {
    Scanner {
        bytes: source.as_bytes(),
        max_depth,
        work,
    }
    .formatted(position, line, 0)
}

pub(crate) fn parse_parts(source: &str) -> Result<Vec<RawPart>, Error> {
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
                    parts.push(RawPart::Text(std::mem::take(&mut text)));
                }
                let expression_start = position;
                let expression_line = line;
                let mut work = |_| Ok(());
                Scanner {
                    bytes: &bytes[..end],
                    max_depth: u32::MAX,
                    work: &mut work,
                }
                .expression(&mut position, &mut line, delimiter, 0)?;
                let expression_end = position - 1;
                let raw = std::str::from_utf8(&bytes[expression_start..expression_end])
                    .map_err(|_| Error::syntax("invalid UTF-8 in f-string expression"))?;
                parts.push(RawPart::Expression(RawExpression {
                    source: raw.to_owned(),
                    line: expression_line,
                }));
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
        parts.push(RawPart::Text(text));
    }
    Ok(parts)
}
