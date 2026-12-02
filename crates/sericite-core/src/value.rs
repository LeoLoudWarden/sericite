use crate::heap::Handle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    None,
    Bool(bool),
    BigInt(Handle),
}

impl Value {
    pub const fn as_handle(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle) => Some(handle),
            Self::None | Self::Bool(_) => None,
        }
    }

    pub const fn as_bigint(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle) => Some(handle),
            Self::None | Self::Bool(_) => None,
        }
    }
}
