use crate::heap::Handle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    None,
    Bool(bool),
    BigInt(Handle),
    String(Handle),
}

impl Value {
    pub const fn as_handle(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle) | Self::String(handle) => Some(handle),
            Self::None | Self::Bool(_) => None,
        }
    }

    pub const fn as_bigint(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle) => Some(handle),
            Self::None | Self::Bool(_) | Self::String(_) => None,
        }
    }

    pub const fn as_string(self) -> Option<Handle> {
        match self {
            Self::String(handle) => Some(handle),
            Self::None | Self::Bool(_) | Self::BigInt(_) => None,
        }
    }
}
