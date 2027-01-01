use crate::heap::Handle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SequenceKind {
    List,
    Tuple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractTag {
    Any,
    None,
    Int,
    Float,
    Str,
    Bool,
    List,
    Dict,
    Tuple,
    Function,
    Record,
}

impl ContractTag {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::None => "None",
            Self::Int => "int",
            Self::Float => "float",
            Self::Str => "str",
            Self::Bool => "bool",
            Self::List => "list",
            Self::Dict => "dict",
            Self::Tuple => "tuple",
            Self::Function => "function",
            Self::Record => "record",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Contract {
    Atom(ContractTag),
    Schema(Handle),
    NullableAtom(ContractTag),
    NullableSchema(Handle),
}

impl Contract {
    pub const fn schema_handle(self) -> Option<Handle> {
        match self {
            Self::Schema(handle) | Self::NullableSchema(handle) => Some(handle),
            Self::Atom(_) | Self::NullableAtom(_) => None,
        }
    }

    pub fn trace_handles(self, visitor: &mut dyn FnMut(Handle)) {
        if let Some(handle) = self.schema_handle() {
            visitor(handle);
        }
    }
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
    Schema(Handle),
    Record(Handle),
    Module(Handle),
    Vm(Handle),
    Vfs(Handle),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnPayload {
    Value(Value),
    Vacuum,
}

impl Value {
    pub(crate) const fn type_name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Bool(_) => "bool",
            Self::BigInt(_) => "int",
            Self::Float(_) => "float",
            Self::String(_) => "str",
            Self::List(_) => "list",
            Self::Tuple(_) => "tuple",
            Self::Dict(_) => "dict",
            Self::Function(_) => "function",
            Self::Schema(_) => "schema",
            Self::Record(_) => "record",
            Self::Module(_) => "module",
            Self::Vm(_) => "VM",
            Self::Vfs(_) => "VFS",
        }
    }

    pub const fn as_handle(self) -> Option<Handle> {
        match self {
            Self::BigInt(handle)
            | Self::String(handle)
            | Self::List(handle)
            | Self::Tuple(handle)
            | Self::Dict(handle)
            | Self::Function(handle)
            | Self::Schema(handle)
            | Self::Record(handle)
            | Self::Module(handle)
            | Self::Vm(handle)
            | Self::Vfs(handle) => Some(handle),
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

    pub const fn as_schema(self) -> Option<Handle> {
        match self {
            Self::Schema(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_record(self) -> Option<Handle> {
        match self {
            Self::Record(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_vm(self) -> Option<Handle> {
        match self {
            Self::Vm(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_module(self) -> Option<Handle> {
        match self {
            Self::Module(handle) => Some(handle),
            _ => None,
        }
    }

    pub const fn as_vfs(self) -> Option<Handle> {
        match self {
            Self::Vfs(handle) => Some(handle),
            _ => None,
        }
    }
}
