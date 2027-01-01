use crate::isa::NativeFunction;
use crate::value::ContractTag;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectCallKind {
    Native(NativeFunction),
    Len,
    Print,
    None,
}

struct BuiltinSpec {
    name: &'static str,
    direct_call: DirectCallKind,
    contract_tag: Option<ContractTag>,
    type_keyword: bool,
}

const fn builtin(
    name: &'static str,
    direct_call: DirectCallKind,
    contract_tag: Option<ContractTag>,
) -> BuiltinSpec {
    BuiltinSpec {
        name,
        direct_call,
        contract_tag,
        type_keyword: false,
    }
}

const fn type_builtin(
    name: &'static str,
    direct_call: DirectCallKind,
    contract_tag: Option<ContractTag>,
) -> BuiltinSpec {
    BuiltinSpec {
        name,
        direct_call,
        contract_tag,
        type_keyword: true,
    }
}

const BUILTINS: &[BuiltinSpec] = &[
    builtin("any", DirectCallKind::None, Some(ContractTag::Any)),
    builtin("None", DirectCallKind::None, Some(ContractTag::None)),
    builtin(
        "function",
        DirectCallKind::None,
        Some(ContractTag::Function),
    ),
    type_builtin(
        "record",
        DirectCallKind::Native(NativeFunction::Record),
        Some(ContractTag::Record),
    ),
    builtin("input", DirectCallKind::Native(NativeFunction::Input), None),
    builtin(
        "read_file",
        DirectCallKind::Native(NativeFunction::ReadFile),
        None,
    ),
    builtin(
        "path_exists",
        DirectCallKind::Native(NativeFunction::PathExists),
        None,
    ),
    builtin(
        "write_file",
        DirectCallKind::Native(NativeFunction::WriteFile),
        None,
    ),
    builtin(
        "delete_file",
        DirectCallKind::Native(NativeFunction::DeleteFile),
        None,
    ),
    builtin(
        "make_dir",
        DirectCallKind::Native(NativeFunction::MakeDir),
        None,
    ),
    builtin(
        "list_dir",
        DirectCallKind::Native(NativeFunction::ListDir),
        None,
    ),
    builtin(
        "rename_file",
        DirectCallKind::Native(NativeFunction::RenameFile),
        None,
    ),
    builtin(
        "copy_file",
        DirectCallKind::Native(NativeFunction::CopyFile),
        None,
    ),
    builtin(
        "delete_dir",
        DirectCallKind::Native(NativeFunction::DeleteDir),
        None,
    ),
    builtin(
        "rename_dir",
        DirectCallKind::Native(NativeFunction::RenameDir),
        None,
    ),
    builtin(
        "copy_dir",
        DirectCallKind::Native(NativeFunction::CopyDir),
        None,
    ),
    type_builtin(
        "int",
        DirectCallKind::Native(NativeFunction::Int),
        Some(ContractTag::Int),
    ),
    type_builtin(
        "float",
        DirectCallKind::Native(NativeFunction::Float),
        Some(ContractTag::Float),
    ),
    type_builtin(
        "bool",
        DirectCallKind::Native(NativeFunction::Bool),
        Some(ContractTag::Bool),
    ),
    type_builtin(
        "str",
        DirectCallKind::Native(NativeFunction::Str),
        Some(ContractTag::Str),
    ),
    builtin("repr", DirectCallKind::Native(NativeFunction::Repr), None),
    builtin("type", DirectCallKind::Native(NativeFunction::Type), None),
    builtin("range", DirectCallKind::Native(NativeFunction::Range), None),
    type_builtin(
        "list",
        DirectCallKind::Native(NativeFunction::List),
        Some(ContractTag::List),
    ),
    type_builtin(
        "tuple",
        DirectCallKind::Native(NativeFunction::Tuple),
        Some(ContractTag::Tuple),
    ),
    type_builtin(
        "dict",
        DirectCallKind::Native(NativeFunction::Dict),
        Some(ContractTag::Dict),
    ),
    builtin("len", DirectCallKind::Len, None),
    builtin("print", DirectCallKind::Print, None),
    type_builtin("VM", DirectCallKind::Native(NativeFunction::Vm), None),
    type_builtin("VFS", DirectCallKind::Native(NativeFunction::Vfs), None),
];

fn builtin_spec(name: &str) -> Option<&'static BuiltinSpec> {
    BUILTINS.iter().find(|spec| spec.name == name)
}

pub(crate) fn is_type_keyword(name: &str) -> bool {
    builtin_spec(name).is_some_and(|spec| spec.type_keyword)
}

pub(crate) fn contract_tag(name: &str) -> Option<ContractTag> {
    builtin_spec(name)?.contract_tag
}

pub(crate) fn has_direct_call(name: &str) -> bool {
    builtin_spec(name).is_some_and(|spec| spec.direct_call != DirectCallKind::None)
}

pub(crate) fn direct_native_function(name: &str) -> Option<NativeFunction> {
    match builtin_spec(name)?.direct_call {
        DirectCallKind::Native(function) => Some(function),
        DirectCallKind::Len => Some(NativeFunction::Len),
        DirectCallKind::Print | DirectCallKind::None => None,
    }
}

pub(crate) fn is_contract_only_name(name: &str) -> bool {
    builtin_spec(name)
        .is_some_and(|spec| spec.contract_tag.is_some() && spec.direct_call == DirectCallKind::None)
}

fn is_reserved_builtin(name: &str) -> bool {
    builtin_spec(name).is_some()
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct QualifiedNativeSpec {
    pub(crate) qualifier: &'static str,
    pub(crate) member: &'static str,
    pub(crate) path: &'static str,
    pub(crate) function: NativeFunction,
}

pub(crate) const QUALIFIED_NATIVES: &[QualifiedNativeSpec] = &[
    QualifiedNativeSpec {
        qualifier: "bool",
        member: "new",
        path: "bool.new",
        function: NativeFunction::Bool,
    },
    QualifiedNativeSpec {
        qualifier: "int",
        member: "new",
        path: "int.new",
        function: NativeFunction::Int,
    },
    QualifiedNativeSpec {
        qualifier: "float",
        member: "new",
        path: "float.new",
        function: NativeFunction::Float,
    },
    QualifiedNativeSpec {
        qualifier: "str",
        member: "new",
        path: "str.new",
        function: NativeFunction::Str,
    },
    QualifiedNativeSpec {
        qualifier: "list",
        member: "new",
        path: "list.new",
        function: NativeFunction::List,
    },
    QualifiedNativeSpec {
        qualifier: "tuple",
        member: "new",
        path: "tuple.new",
        function: NativeFunction::Tuple,
    },
    QualifiedNativeSpec {
        qualifier: "dict",
        member: "new",
        path: "dict.new",
        function: NativeFunction::Dict,
    },
    QualifiedNativeSpec {
        qualifier: "record",
        member: "new",
        path: "record.new",
        function: NativeFunction::Record,
    },
    QualifiedNativeSpec {
        qualifier: "VM",
        member: "new",
        path: "VM.new",
        function: NativeFunction::Vm,
    },
    QualifiedNativeSpec {
        qualifier: "VFS",
        member: "new",
        path: "VFS.new",
        function: NativeFunction::Vfs,
    },
    QualifiedNativeSpec {
        qualifier: "tuple",
        member: "from_float",
        path: "tuple.from_float",
        function: NativeFunction::TupleFromFloat,
    },
    QualifiedNativeSpec {
        qualifier: "dict",
        member: "from_record",
        path: "dict.from_record",
        function: NativeFunction::DictFromRecord,
    },
    QualifiedNativeSpec {
        qualifier: "schema",
        member: "from_record",
        path: "schema.from_record",
        function: NativeFunction::SchemaFromRecord,
    },
];

pub(crate) fn qualified_native(
    qualifier: &str,
    member: &str,
) -> Option<&'static QualifiedNativeSpec> {
    QUALIFIED_NATIVES
        .iter()
        .find(|spec| spec.qualifier == qualifier && spec.member == member)
}

pub(crate) fn qualified_native_function(path: &str) -> Option<NativeFunction> {
    QUALIFIED_NATIVES
        .iter()
        .find(|spec| spec.path == path)
        .map(|spec| spec.function)
}

#[cfg(target_arch = "wasm32")]
pub(crate) const NAME_FLAG_KEYWORD: u8 = 2;
#[cfg(target_arch = "wasm32")]
pub(crate) const NAME_FLAG_BUILTIN: u8 = 4;
#[cfg(target_arch = "wasm32")]
pub(crate) const NAME_FLAG_CONSTANT: u8 = 8;

#[cfg(target_arch = "wasm32")]
pub(crate) fn name_flag(name: &str) -> u8 {
    if matches!(name, "None" | "True" | "False") {
        return NAME_FLAG_CONSTANT;
    }
    if is_type_keyword(name) {
        return NAME_FLAG_KEYWORD;
    }
    if matches!(
        name,
        "not"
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
            | "import"
            | "from"
    ) {
        return NAME_FLAG_KEYWORD;
    }
    if is_reserved_builtin(name) {
        return NAME_FLAG_BUILTIN;
    }
    0
}

pub(crate) fn target_name_allowed(name: &str) -> bool {
    !name.starts_with("__")
        && !matches!(
            name,
            "True"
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
        )
        && !is_reserved_builtin(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_names_are_unique() {
        for (index, left) in BUILTINS.iter().enumerate() {
            for right in BUILTINS.iter().skip(index + 1) {
                assert_ne!(left.name, right.name);
            }
        }
    }

    #[test]
    fn builtin_contract_and_direct_call_roles_stay_aligned() {
        for tag in [
            ContractTag::Any,
            ContractTag::None,
            ContractTag::Int,
            ContractTag::Float,
            ContractTag::Str,
            ContractTag::Bool,
            ContractTag::List,
            ContractTag::Dict,
            ContractTag::Tuple,
            ContractTag::Function,
            ContractTag::Record,
        ] {
            assert_eq!(
                BUILTINS
                    .iter()
                    .filter(|spec| spec.contract_tag == Some(tag))
                    .count(),
                1
            );
            assert_eq!(contract_tag(tag.name()), Some(tag));
        }
        assert_eq!(
            direct_native_function("record"),
            Some(NativeFunction::Record)
        );
        assert_eq!(direct_native_function("len"), Some(NativeFunction::Len));
        assert_eq!(direct_native_function("type"), Some(NativeFunction::Type));
        assert_eq!(direct_native_function("print"), None);
        assert!(has_direct_call("len"));
        assert!(has_direct_call("type"));
        assert!(has_direct_call("print"));
        assert!(!has_direct_call("any"));
        assert!(!has_direct_call("function"));
        assert!(is_contract_only_name("any"));
        assert!(is_contract_only_name("function"));
        assert!(!is_contract_only_name("record"));
        assert!(!target_name_allowed("function"));
        assert!(!target_name_allowed("type"));
        assert!(!is_type_keyword("type"));
        assert!(!target_name_allowed("None"));
        assert!(target_name_allowed("Point"));
    }

    #[test]
    fn qualified_paths_are_unique_and_new_aliases_match_direct_calls() {
        for (index, left) in QUALIFIED_NATIVES.iter().enumerate() {
            for right in QUALIFIED_NATIVES.iter().skip(index + 1) {
                assert_ne!(left.path, right.path);
                assert!((left.qualifier, left.member) != (right.qualifier, right.member));
            }
        }
        for (name, function) in [
            ("bool", NativeFunction::Bool),
            ("int", NativeFunction::Int),
            ("float", NativeFunction::Float),
            ("str", NativeFunction::Str),
            ("list", NativeFunction::List),
            ("tuple", NativeFunction::Tuple),
            ("dict", NativeFunction::Dict),
            ("record", NativeFunction::Record),
            ("VM", NativeFunction::Vm),
            ("VFS", NativeFunction::Vfs),
        ] {
            assert!(is_type_keyword(name));
            assert_eq!(direct_native_function(name), Some(function));
            assert_eq!(
                qualified_native(name, "new").map(|spec| spec.function),
                Some(function)
            );
        }
        assert!(!is_type_keyword("function"));
        assert!(!is_type_keyword("schema"));
    }
}
