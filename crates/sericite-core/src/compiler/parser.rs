use super::*;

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
        | NativeFunction::Len
        | NativeFunction::Float
        | NativeFunction::Bool
        | NativeFunction::Str
        | NativeFunction::Repr
        | NativeFunction::Ascii
        | NativeFunction::List
        | NativeFunction::Tuple => &["value"],
        NativeFunction::TupleFromFloat => &["value"],
        NativeFunction::DictFromRecord
        | NativeFunction::SchemaFromRecord
        | NativeFunction::Unwrap => &["record"],
        NativeFunction::Record | NativeFunction::Wrap => &["schema", "data"],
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

pub(crate) fn native_single_positional_slot(
    function: NativeFunction,
    positional_count: usize,
    keyword_count: usize,
) -> Option<usize> {
    (function == NativeFunction::Range && positional_count == 1 && keyword_count == 0).then_some(1)
}

#[derive(Debug)]
pub(crate) struct EmbeddedContext {
    source: String,
    tokens: Vec<Token>,
    position: usize,
    origin: OriginMap,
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
    pub(crate) syntax: Syntax,
    pub(crate) embedded: Vec<EmbeddedContext>,
    pub(crate) defer_bodies: bool,
    pub(crate) stop_at_in: bool,
}

impl Parser<'_, '_, '_, '_> {
    fn current_position(&self) -> usize {
        self.embedded
            .last()
            .map_or(self.position, |context| context.position)
    }

    pub(crate) fn token(&self) -> Token {
        if let Some(context) = self.embedded.last() {
            context.tokens[context.position]
        } else {
            self.tokens[self.position]
        }
    }

    fn peek(&self, offset: usize) -> Option<Token> {
        if let Some(context) = self.embedded.last() {
            context.tokens.get(context.position + offset).copied()
        } else {
            self.tokens.get(self.position + offset).copied()
        }
    }

    fn text(&self, token: Token) -> &str {
        if let Some(context) = self.embedded.last() {
            &context.source[token.start..token.end]
        } else {
            &self.source[token.start..token.end]
        }
    }

    fn keyword(&self, keyword: &str) -> bool {
        let token = self.token();
        token.kind == TokenKind::Name && self.text(token) == keyword
    }

    pub(crate) fn associated_native_name(&self) -> Option<&'static str> {
        let qualifier = self.token();
        if qualifier.kind != TokenKind::Name
            || self.peek(1).map(|token| token.kind) != Some(TokenKind::Dot)
            || self.peek(3).map(|token| token.kind) != Some(TokenKind::LeftParen)
        {
            return None;
        }
        let member = self.peek(2)?;
        if member.kind != TokenKind::Name {
            return None;
        }
        qualified_native(self.text(qualifier), self.text(member)).map(|spec| spec.path)
    }

    fn at_input_end(&self) -> bool {
        if !self.embedded.is_empty() {
            return false;
        }
        let mut offset = 0;
        while self
            .peek(offset)
            .is_some_and(|token| token.kind == TokenKind::Dedent)
        {
            offset += 1;
        }
        self.peek(offset)
            .is_some_and(|token| token.kind == TokenKind::End)
    }

    fn token_origin(&self, token: Token) -> OriginMap {
        if let Some(context) = self.embedded.last() {
            context.origin.slice(token.start)
        } else {
            OriginMap::new(token.start)
        }
    }

    pub(crate) fn origin_line(&self, origin: OriginMap) -> u32 {
        let start = origin.offset(0);
        let bytes = self.source.as_bytes();
        let mut position = 0;
        let mut line = 1_u32;
        while position < start {
            match bytes[position] {
                b'\r' => {
                    position += 1;
                    if bytes.get(position) == Some(&b'\n') {
                        position += 1;
                    }
                    line = line.saturating_add(1);
                }
                b'\n' => {
                    position += 1;
                    line = line.saturating_add(1);
                }
                _ => position += 1,
            }
        }
        line
    }

    fn advance(&mut self) {
        if let Some(context) = self.embedded.last_mut() {
            context.position += 1;
            let token = context.tokens[context.position];
            let offset = context.origin.offset(token.start);
            self.session.note_error_position(token.line, offset);
        } else {
            self.position += 1;
            let token = self.token();
            self.session.note_error_position(token.line, token.start);
        }
    }

    fn allocate_node(&mut self, text_len: usize) -> Result<(), Error> {
        self.session.work(1)?;
        self.session
            .allocate_temporary(AST_NODE_BYTES + text_len as u64)?;
        self.nodes += 1;
        Ok(())
    }

    fn temporary_string(session: &mut CompileSession<'_>, text: &str) -> Result<String, Error> {
        let mut value = String::new();
        value
            .try_reserve_exact(text.len())
            .map_err(|_| Error::internal("temporary string allocation failed"))?;
        if value.capacity() != 0 {
            session.allocate_temporary(value.capacity() as u64)?;
        }
        value.push_str(text);
        Ok(value)
    }

    fn nesting_error() -> Error {
        Error::compile_resource(ResourceKind::SyntaxNesting, "syntax nesting limit exceeded")
    }

    fn enter_delimiter(&mut self) -> Result<(), Error> {
        self.depth = self.depth.checked_add(1).ok_or_else(Self::nesting_error)?;
        if self.depth > self.session.limits.max_syntax_nesting {
            return Err(Self::nesting_error());
        }
        Ok(())
    }

    fn leave_delimiter(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn target_name_allowed(name: &str) -> bool {
        target_name_allowed(name)
    }
}

mod expression;
mod statement;
