use crate::accounting::AccountId;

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
    InternalError,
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
    text: String,
}

impl DiagnosticData {
    pub fn new(text: String) -> Self {
        Self { text }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: &'static str,
    pub diagnostic: Option<DiagnosticData>,
    pub account: Option<AccountId>,
    pub resource: Option<ResourceKind>,
}

impl Error {
    pub const fn new(kind: ErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            message,
            diagnostic: None,
            account: None,
            resource: None,
        }
    }

    pub const fn resource(
        resource: ResourceKind,
        account: AccountId,
        message: &'static str,
    ) -> Self {
        Self {
            kind: ErrorKind::ResourceExhausted,
            message,
            diagnostic: None,
            account: Some(account),
            resource: Some(resource),
        }
    }

    pub const fn conversion(message: &'static str) -> Self {
        Self::new(ErrorKind::ConversionError, message)
    }

    pub const fn compile_resource(resource: ResourceKind, message: &'static str) -> Self {
        Self {
            kind: ErrorKind::CompileResourceExhausted,
            message,
            diagnostic: None,
            account: None,
            resource: Some(resource),
        }
    }

    pub const fn syntax(message: &'static str) -> Self {
        Self::new(ErrorKind::SyntaxError, message)
    }

    pub const fn name(message: &'static str) -> Self {
        Self::new(ErrorKind::NameError, message)
    }

    pub const fn type_error(message: &'static str) -> Self {
        Self::new(ErrorKind::TypeError, message)
    }

    pub const fn zero_division(message: &'static str) -> Self {
        Self::new(ErrorKind::ZeroDivision, message)
    }

    pub const fn index(message: &'static str) -> Self {
        Self::new(ErrorKind::IndexError, message)
    }

    pub const fn key(message: &'static str) -> Self {
        Self::new(ErrorKind::KeyError, message)
    }

    pub const fn value(message: &'static str) -> Self {
        Self::new(ErrorKind::ValueError, message)
    }

    pub const fn arity(message: &'static str) -> Self {
        Self::new(ErrorKind::ArityError, message)
    }

    pub const fn contract(message: &'static str) -> Self {
        Self::new(ErrorKind::ContractError, message)
    }

    pub const fn attribute(message: &'static str) -> Self {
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

    pub const fn internal(message: &'static str) -> Self {
        Self::new(ErrorKind::InternalError, message)
    }
}
