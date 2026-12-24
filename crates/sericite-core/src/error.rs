use std::rc::Rc;

use crate::accounting::AccountId;
use crate::module::CodeIdentity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    ResourceExhausted,
    CompileResourceExhausted,
    ConversionError,
    SyntaxError,
    NameError,
    TypeError,
    RuntimeError,
    ZeroDivision,
    IndexError,
    KeyError,
    ValueError,
    ArityError,
    ContractError,
    AttributeError,
    RaiseError,
    InputError,
    ImportError,
    FileNotFound,
    FileExists,
    IsDirectory,
    NotDirectory,
    FileLimitError,
    AddonError,
    HostError,
    InternalError,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ResourceExhausted => "resource_exhausted",
            Self::CompileResourceExhausted => "compile_resource_exhausted",
            Self::ConversionError => "conversion_error",
            Self::SyntaxError => "syntax_error",
            Self::NameError => "name_error",
            Self::TypeError => "type_error",
            Self::RuntimeError => "runtime_error",
            Self::ZeroDivision => "zero_division",
            Self::IndexError => "index_error",
            Self::KeyError => "key_error",
            Self::ValueError => "value_error",
            Self::ArityError => "arity_error",
            Self::ContractError => "contract_error",
            Self::AttributeError => "attribute_error",
            Self::RaiseError => "raise_error",
            Self::InputError => "input_error",
            Self::ImportError => "import_error",
            Self::FileNotFound => "file_not_found",
            Self::FileExists => "file_exists",
            Self::IsDirectory => "is_directory",
            Self::NotDirectory => "not_directory",
            Self::FileLimitError => "file_limit_error",
            Self::AddonError => "addon_error",
            Self::HostError => "host_error",
            Self::InternalError => "internal_error",
        }
    }

    pub fn from_filter(name: &str) -> Option<Self> {
        Some(match name.as_bytes() {
            b"resource_exhausted" => Self::ResourceExhausted,
            b"compile_resource_exhausted" => Self::CompileResourceExhausted,
            b"conversion_error" => Self::ConversionError,
            b"syntax_error" => Self::SyntaxError,
            b"name_error" => Self::NameError,
            b"type_error" => Self::TypeError,
            b"runtime_error" => Self::RuntimeError,
            b"zero_division" => Self::ZeroDivision,
            b"index_error" => Self::IndexError,
            b"key_error" => Self::KeyError,
            b"value_error" => Self::ValueError,
            b"arity_error" => Self::ArityError,
            b"contract_error" => Self::ContractError,
            b"attribute_error" => Self::AttributeError,
            b"raise_error" => Self::RaiseError,
            b"input_error" => Self::InputError,
            b"import_error" => Self::ImportError,
            b"file_not_found" => Self::FileNotFound,
            b"file_exists" => Self::FileExists,
            b"is_directory" => Self::IsDirectory,
            b"not_directory" => Self::NotDirectory,
            b"file_limit_error" => Self::FileLimitError,
            b"addon_error" => Self::AddonError,
            _ => return None,
        })
    }

    pub fn from_host(name: &str) -> Option<Self> {
        match name.as_bytes() {
            b"host_error" => Some(Self::HostError),
            b"internal_error" => Some(Self::InternalError),
            _ => Self::from_filter(name),
        }
    }

    pub fn is_catchable(self) -> bool {
        !matches!(self, Self::HostError | Self::InternalError)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyntaxContinuation {
    BlockHeader,
    OpenBlock,
    Decorator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Work,
    LiveHeapBytes,
    AllocationBytes,
    HeapObjects,
    IntegerBits,
    TextCodepoints,
    SequenceLength,
    MappingEntries,
    NestingDepth,
    LiveDescendants,
    OutputOctets,
    SourceBytes,
    SyntaxNesting,
    EmittedInstructions,
    Frames,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticData {
    text: Rc<str>,
}

impl DiagnosticData {
    pub fn new(text: String) -> Self {
        Self {
            text: Rc::from(text),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorFrame {
    pub function: String,
    pub line: Option<u32>,
    pub filename: Option<String>,
    pub source: Option<CodeIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorLocation {
    pub filename: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub source: CodeIdentity,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ErrorDiagnostics {
    location: Option<ErrorLocation>,
    origin_frames: Option<Rc<Vec<ErrorFrame>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: &'static str,
    pub diagnostic: Option<DiagnosticData>,
    diagnostics: Option<Box<ErrorDiagnostics>>,
    syntax_continuation: Option<SyntaxContinuation>,
    pub account: Option<AccountId>,
    pub resource: Option<ResourceKind>,
    pub frames: Rc<Vec<ErrorFrame>>,
    pub(crate) trace_captured: bool,
}

impl Error {
    pub fn new(kind: ErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            message,
            diagnostic: None,
            diagnostics: None,
            syntax_continuation: None,
            account: None,
            resource: None,
            frames: Rc::new(Vec::new()),
            trace_captured: false,
        }
    }

    pub fn resource(resource: ResourceKind, account: AccountId, message: &'static str) -> Self {
        Self {
            kind: ErrorKind::ResourceExhausted,
            message,
            diagnostic: None,
            diagnostics: None,
            syntax_continuation: None,
            account: Some(account),
            resource: Some(resource),
            frames: Rc::new(Vec::new()),
            trace_captured: false,
        }
    }

    pub fn conversion(message: &'static str) -> Self {
        Self::new(ErrorKind::ConversionError, message)
    }

    pub fn compile_resource(resource: ResourceKind, message: &'static str) -> Self {
        Self {
            kind: ErrorKind::CompileResourceExhausted,
            message,
            diagnostic: None,
            diagnostics: None,
            syntax_continuation: None,
            account: None,
            resource: Some(resource),
            frames: Rc::new(Vec::new()),
            trace_captured: false,
        }
    }

    pub fn syntax(message: &'static str) -> Self {
        Self::new(ErrorKind::SyntaxError, message)
    }

    pub(crate) fn syntax_incomplete(
        message: &'static str,
        continuation: SyntaxContinuation,
    ) -> Self {
        let mut error = Self::syntax(message);
        error.syntax_continuation = Some(continuation);
        error
    }

    pub(crate) fn syntax_continuation(&self) -> Option<SyntaxContinuation> {
        self.syntax_continuation
    }

    pub fn name(message: &'static str) -> Self {
        Self::new(ErrorKind::NameError, message)
    }

    pub fn type_error(message: &'static str) -> Self {
        Self::new(ErrorKind::TypeError, message)
    }

    pub fn zero_division(message: &'static str) -> Self {
        Self::new(ErrorKind::ZeroDivision, message)
    }

    pub fn index(message: &'static str) -> Self {
        Self::new(ErrorKind::IndexError, message)
    }

    pub fn key(message: &'static str) -> Self {
        Self::new(ErrorKind::KeyError, message)
    }

    pub fn value(message: &'static str) -> Self {
        Self::new(ErrorKind::ValueError, message)
    }

    pub fn arity(message: &'static str) -> Self {
        Self::new(ErrorKind::ArityError, message)
    }

    pub fn contract(message: &'static str) -> Self {
        Self::new(ErrorKind::ContractError, message)
    }

    pub fn attribute(message: &'static str) -> Self {
        Self::new(ErrorKind::AttributeError, message)
    }

    pub fn text(&self) -> &str {
        self.diagnostic
            .as_ref()
            .map_or(self.message, DiagnosticData::text)
    }

    pub fn contract_diagnostic(text: String) -> Self {
        Self::new(ErrorKind::ContractError, "contract requirement failed").with_diagnostic(text)
    }

    pub fn attribute_diagnostic(text: String) -> Self {
        Self::new(ErrorKind::AttributeError, "attribute access failed").with_diagnostic(text)
    }

    pub fn with_diagnostic(mut self, text: String) -> Self {
        self.diagnostic = Some(DiagnosticData::new(text));
        self
    }

    pub fn with_location(
        mut self,
        source: CodeIdentity,
        filename: String,
        line: Option<u32>,
        column: Option<u32>,
    ) -> Self {
        self.diagnostics
            .get_or_insert_with(Default::default)
            .location = Some(ErrorLocation {
            filename,
            line,
            column,
            source,
        });
        self
    }

    pub fn source(&self) -> Option<CodeIdentity> {
        self.diagnostics
            .as_deref()
            .and_then(|diagnostics| diagnostics.location.as_ref())
            .map(|location| location.source)
    }

    pub fn hide_definition_location(&mut self) {
        if let Some(diagnostics) = self.diagnostics.as_deref_mut() {
            diagnostics.location = None;
        }
    }

    pub fn filename(&self) -> Option<&str> {
        self.diagnostics
            .as_deref()
            .and_then(|diagnostics| diagnostics.location.as_ref())
            .map(|location| location.filename.as_str())
    }

    pub fn line(&self) -> Option<u32> {
        self.diagnostics
            .as_deref()
            .and_then(|diagnostics| diagnostics.location.as_ref())
            .and_then(|location| location.line)
    }

    pub fn column(&self) -> Option<u32> {
        self.diagnostics
            .as_deref()
            .and_then(|diagnostics| diagnostics.location.as_ref())
            .and_then(|location| location.column)
    }

    pub fn host_frames(&self) -> &[ErrorFrame] {
        self.diagnostics
            .as_deref()
            .and_then(|diagnostics| diagnostics.origin_frames.as_deref())
            .unwrap_or(&self.frames)
    }

    pub(crate) fn reset_trace_for_caller(&mut self) {
        let diagnostics = self.diagnostics.get_or_insert_with(Default::default);
        if diagnostics.origin_frames.is_none() {
            diagnostics.origin_frames = Some(Rc::clone(&self.frames));
        }
        self.frames = Rc::new(Vec::new());
        self.trace_captured = false;
    }

    pub fn internal(message: &'static str) -> Self {
        Self::new(ErrorKind::InternalError, message)
    }

    pub fn after_cleanup(self, cleanup: Self) -> Self {
        if matches!(
            self.kind,
            ErrorKind::InternalError | ErrorKind::HostError | ErrorKind::ResourceExhausted
        ) {
            self
        } else {
            cleanup
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultCode {
    InvalidState,
    Bounds,
    StaleHandle,
    InvalidGraph,
    InternalBudget,
    Allocation,
    Protocol,
    Unexpected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InternalFault {
    pub code: FaultCode,
    pub subsystem: &'static str,
    pub operation: &'static str,
}

impl InternalFault {
    pub const fn new(code: FaultCode, subsystem: &'static str, operation: &'static str) -> Self {
        Self {
            code,
            subsystem,
            operation,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostFault {
    error: Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreError {
    Language(Box<Error>),
    Internal(InternalFault),
    Host(Box<HostFault>),
}

impl CoreError {
    pub const fn internal(fault: InternalFault) -> Self {
        Self::Internal(fault)
    }

    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::Language(error) => error.kind,
            Self::Internal(_) => ErrorKind::InternalError,
            Self::Host(_) => ErrorKind::HostError,
        }
    }
}

impl From<Error> for CoreError {
    fn from(error: Error) -> Self {
        match error.kind {
            ErrorKind::InternalError => Self::Internal(InternalFault::new(
                FaultCode::Unexpected,
                "core",
                error.message,
            )),
            ErrorKind::HostError => Self::Host(Box::new(HostFault { error })),
            _ => Self::Language(Box::new(error)),
        }
    }
}

impl From<CoreError> for Error {
    fn from(error: CoreError) -> Self {
        match error {
            CoreError::Language(error) => *error,
            CoreError::Internal(fault) => Error::internal(fault.operation),
            CoreError::Host(fault) => fault.error,
        }
    }
}

pub type CoreResult<T> = Result<T, CoreError>;

pub fn with_cleanup<T>(primary: Result<T, Error>, cleanup: Result<(), Error>) -> Result<T, Error> {
    match (primary, cleanup) {
        (Err(primary), Err(cleanup)) => Err(primary.after_cleanup(cleanup)),
        (primary, Ok(())) => primary,
        (Ok(_), Err(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_preserves_terminal_faults_and_upgrades_incomplete_failures() {
        let internal = with_cleanup::<()>(
            Err(Error::internal("primary")),
            Err(Error::internal("cleanup")),
        )
        .unwrap_err();
        assert_eq!(internal.message, "primary");

        let upgraded = with_cleanup::<()>(
            Err(Error::type_error("primary")),
            Err(Error::internal("cleanup")),
        )
        .unwrap_err();
        assert_eq!(upgraded.kind, ErrorKind::InternalError);
        assert_eq!(upgraded.message, "cleanup");

        let cleanup = with_cleanup(Ok(()), Err(Error::internal("cleanup"))).unwrap_err();
        assert_eq!(cleanup.kind, ErrorKind::InternalError);
    }
}
