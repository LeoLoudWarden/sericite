use crate::heap::Handle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    None,
    Bool(bool),
    BigInt(Handle),
    Float(u64),
    String(Handle),
    Vm(Handle),
}

impl Value {
    pub const fn as_handle(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle) | Self::String(handle) | Self::Vm(handle) => Some(handle),
            Self::None | Self::Bool(_) | Self::Float(_) => None,
        }
    }

    pub const fn as_bigint(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle) => Some(handle),
            Self::None | Self::Bool(_) | Self::Float(_) | Self::String(_) | Self::Vm(_) => None,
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
            Self::None | Self::Bool(_) | Self::BigInt(_) | Self::Float(_) | Self::Vm(_) => None,
        }
    }

    pub const fn as_vm(self) -> Option<Handle> {
        match self {
            Self::Vm(handle) => Some(handle),
            Self::None | Self::Bool(_) | Self::BigInt(_) | Self::Float(_) | Self::String(_) => None,
        }
    }
}
