use crate::heap::Handle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceKind {
    List,
    Tuple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    None,
    Bool(bool),
    BigInt(Handle),
    Float(u64),
    String(Handle),
    List(Handle),
    Tuple(Handle),
    Dict(Handle),
    Function(Handle),
    Vm(Handle),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnPayload {
    Value(Value),
    Vacuum,
}

impl Value {
    pub const fn as_handle(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle)
            | Self::String(handle)
            | Self::List(handle)
            | Self::Tuple(handle)
            | Self::Dict(handle)
            | Self::Function(handle)
            | Self::Vm(handle) => Some(handle),
            Self::None | Self::Bool(_) | Self::Float(_) => None,
        }
    }

    pub const fn as_bigint(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_float(self) -> Option<u64> {
        match self {
            Self::Float(bits) => Some(bits),
            _ => None,
        }
    }

    pub const fn as_string(self) -> Option<Handle> {
        match self {
            Self::String(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_sequence(self) -> Option<(Handle, SequenceKind)> {
        match self {
            Self::List(handle) => Some((handle, SequenceKind::List)),
            Self::Tuple(handle) => Some((handle, SequenceKind::Tuple)),
            _ => None,
        }
    }

    pub const fn as_dict(self) -> Option<Handle> {
        match self {
            Self::Dict(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_function(self) -> Option<Handle> {
        match self {
            Self::Function(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_vm(self) -> Option<Handle> {
        match self {
            Self::Vm(handle) => Some(handle),
            _ => None,
        }
    }
}
