#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented
)]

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
pub(crate) struct EmbeddedContext {
    source: String,
    tokens: Vec<Token>,
    position: usize,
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

    fn advance(&mut self) {
        if let Some(context) = self.embedded.last_mut() {
            context.position += 1;
            let token = context.tokens[context.position];
            self.session.note_error_position(token.line, token.start);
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
                    | "schema"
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
}

mod expression;
mod statement;
