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

#[derive(Debug, Clone, Copy)]
struct SourceSpan {
    start: usize,
    end: usize,
}

impl SourceSpan {
    fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    fn text(self, source: &str) -> Result<&str, Error> {
        source
            .get(self.start..self.end)
            .ok_or_else(|| Error::internal("invalid f-string source span"))
    }

    fn trim(self, source: &str) -> Result<Self, Error> {
        let text = self.text(source)?;
        let start = text.len() - text.trim_start().len();
        let remaining = text
            .get(start..)
            .ok_or_else(|| Error::internal("invalid trimmed f-string source span"))?;
        let end = start + remaining.trim_end().len();
        Ok(Self::new(self.start + start, self.start + end))
    }
}

#[derive(Debug)]
pub(crate) struct SourceRegion {
    pub text: String,
    pub origin: OriginMap,
}

impl SourceRegion {
    fn new(source: &str, origin: OriginMap, span: SourceSpan) -> Result<Self, Error> {
        Ok(Self {
            text: span.text(source)?.to_owned(),
            origin: origin.slice(span.start),
        })
    }

    fn trim(&self) -> Result<Self, Error> {
        let span = SourceSpan::new(0, self.text.len()).trim(&self.text)?;
        Self::new(&self.text, self.origin, span)
    }
}

#[derive(Debug, Clone, Copy)]
enum MetadataError {
    MultipleDebugMarkers,
    ContentAfterDebug,
}

#[derive(Debug, Default)]
struct FieldLayout {
    spec: Option<usize>,
    debug: Option<usize>,
    conversion: Option<usize>,
    error: Option<MetadataError>,
}

impl FieldLayout {
    fn relative_to(&mut self, start: usize) -> Result<(), Error> {
        for position in [&mut self.spec, &mut self.debug, &mut self.conversion]
            .into_iter()
            .flatten()
        {
            *position = position
                .checked_sub(start)
                .ok_or_else(|| Error::internal("invalid f-string field layout"))?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct RawExpression {
    pub source: String,
    pub origin: OriginMap,
    layout: FieldLayout,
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

    fn note_debug_content(layout: &mut FieldLayout, active: bool) {
        if active && layout.error.is_none() {
            layout.error = Some(MetadataError::ContentAfterDebug);
        }
    }

    fn run_frames(
        &mut self,
        position: &mut usize,
        line: &mut u32,
        frames: &mut Vec<ScanFrame>,
        layout: &mut FieldLayout,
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
            let root_expression =
                frames.len() == 1 && matches!(frames.last(), Some(ScanFrame::Expression { .. }));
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
                    let debug_suffix = root_expression
                        && delimiters.is_empty()
                        && !*in_spec
                        && layout.debug.is_some()
                        && layout.conversion.is_none();
                    match self.bytes[*position] {
                        b'\'' | b'"' => {
                            Self::note_debug_content(layout, debug_suffix);
                            self.plain_string(position, line)?;
                        }
                        b'f' | b'F'
                            if matches!(self.bytes.get(*position + 1), Some(b'\'' | b'"')) =>
                        {
                            Self::note_debug_content(layout, debug_suffix);
                            self.start_formatted(position, frames, depth + 1)?;
                        }
                        b':' if delimiters.is_empty() => {
                            if root_expression && layout.spec.is_none() {
                                layout.spec = Some(*position);
                            }
                            *in_spec = true;
                            self.consume(position, 1)?;
                        }
                        b'=' if root_expression && delimiters.is_empty() && !*in_spec => {
                            let previous = self.bytes.get((*position).wrapping_sub(1)).copied();
                            let next = self.bytes.get(*position + 1).copied();
                            if next != Some(b'=')
                                && !matches!(previous, Some(b'=' | b'!' | b'<' | b'>'))
                                && layout.conversion.is_none()
                            {
                                if layout.debug.is_some() {
                                    if layout.error.is_none() {
                                        layout.error = Some(MetadataError::MultipleDebugMarkers);
                                    }
                                } else {
                                    layout.debug = Some(*position);
                                }
                            }
                            self.consume(position, 1)?;
                        }
                        b'!' if root_expression && delimiters.is_empty() && !*in_spec => {
                            if self.bytes.get(*position + 1) == Some(&b'=') {
                                Self::note_debug_content(layout, debug_suffix);
                            } else if layout.conversion.is_none() {
                                layout.conversion = Some(*position);
                            }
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
                            Self::note_debug_content(layout, debug_suffix);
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
                        _ => {
                            Self::note_debug_content(
                                layout,
                                debug_suffix && !self.bytes[*position].is_ascii_whitespace(),
                            );
                            self.codepoint(position)?;
                        }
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
    ) -> Result<FieldLayout, Error> {
        let checkpoint = self.session.temporary_checkpoint();
        let start = *position;
        let result = (|| {
            let mut frames = Vec::new();
            let mut layout = FieldLayout::default();
            self.push(
                &mut frames,
                ScanFrame::Expression {
                    delimiter,
                    depth,
                    delimiters: Vec::new(),
                    in_spec: false,
                },
            )?;
            self.run_frames(position, line, &mut frames, &mut layout)?;
            layout.relative_to(start)?;
            Ok(layout)
        })();
        self.session.release_temporary_since(checkpoint);
        result
    }

    fn formatted(&mut self, position: &mut usize, line: &mut u32, depth: u32) -> Result<(), Error> {
        let checkpoint = self.session.temporary_checkpoint();
        let result = (|| {
            let mut frames = Vec::new();
            let mut layout = FieldLayout::default();
            self.start_formatted(position, &mut frames, depth)?;
            self.run_frames(position, line, &mut frames, &mut layout)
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

fn validate_conversion_suffix(source: &str) -> Result<(), Error> {
    let bytes = source.as_bytes();
    let mut position = 0;
    let mut has_content = false;
    while position < bytes.len() {
        match bytes[position] {
            b'#' => {
                while position < bytes.len() && !matches!(bytes[position], b'\r' | b'\n') {
                    position += 1;
                }
            }
            byte if byte.is_ascii_whitespace() => position += 1,
            byte if !byte.is_ascii() => {
                return Err(Error::syntax("invalid f-string conversion suffix"));
            }
            _ => {
                has_content = true;
                position += 1;
            }
        }
    }
    if has_content {
        return Err(Error::syntax("content follows f-string conversion"));
    }
    Ok(())
}

pub(crate) fn parse_metadata(
    raw: &RawExpression,
    session: &mut CompileSession<'_>,
) -> Result<Metadata, Error> {
    let head_end = raw.layout.spec.unwrap_or(raw.source.len());
    let source = SourceRegion::new(&raw.source, raw.origin, SourceSpan::new(0, head_end))?;
    let spec = match raw.layout.spec {
        Some(position) => {
            let region = SourceRegion::new(
                &raw.source,
                raw.origin,
                SourceSpan::new(position + 1, raw.source.len()),
            )?;
            Some(parse_spec_parts(&region.text, region.origin, session)?)
        }
        None => None,
    };
    if let Some(error) = raw.layout.error {
        return Err(match error {
            MetadataError::MultipleDebugMarkers => {
                Error::syntax("multiple debug markers in f-string")
            }
            MetadataError::ContentAfterDebug => {
                Error::syntax("expected a conversion or the end after debug '='")
            }
        });
    }
    if let Some(position) = raw.layout.conversion {
        let conversion = match source.text.as_bytes().get(position + 1) {
            Some(b's') => Conversion::Str,
            Some(b'r') => Conversion::Repr,
            Some(b'a') => Conversion::Ascii,
            _ => return Err(Error::syntax("unknown f-string conversion")),
        };
        let suffix = SourceSpan::new(position + 2, source.text.len()).text(&source.text)?;
        validate_conversion_suffix(suffix)?;
        let expression_end = raw.layout.debug.unwrap_or(position);
        let expression = SourceRegion::new(
            &source.text,
            source.origin,
            SourceSpan::new(0, expression_end),
        )?
        .trim()?;
        if expression.text.is_empty() {
            return Err(Error::syntax("f-string conversion requires an expression"));
        }
        let debug_text = match raw.layout.debug {
            Some(_) => Some(SourceSpan::new(0, position).text(&source.text)?.to_owned()),
            None => None,
        };
        return Ok(Metadata {
            source: expression,
            conversion,
            debug: debug_text,
            spec,
        });
    }
    let expression_end = raw.layout.debug.unwrap_or(source.text.len());
    let expression = SourceRegion::new(
        &source.text,
        source.origin,
        SourceSpan::new(0, expression_end),
    )?
    .trim()?;
    if expression.text.is_empty() {
        let message = if raw.layout.debug.is_some() {
            "debug f-string requires an expression"
        } else {
            "f-string requires an expression"
        };
        return Err(Error::syntax(message));
    }
    let conversion = if raw.layout.debug.is_some() && spec.is_none() {
        Conversion::Repr
    } else {
        Conversion::Default
    };
    Ok(Metadata {
        source: expression,
        conversion,
        debug: raw.layout.debug.map(|_| source.text.clone()),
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
                let layout = Scanner {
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
                        layout,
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
                let layout = Scanner {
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
                        layout,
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
