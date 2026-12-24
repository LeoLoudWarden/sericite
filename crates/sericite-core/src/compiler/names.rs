use crate::isa::NativeFunction;

#[derive(Clone, Copy, Debug)]
pub(crate) struct QualifiedNativeSpec {
    pub(crate) qualifier: &'static str,
    pub(crate) member: &'static str,
    pub(crate) path: &'static str,
    pub(crate) function: NativeFunction,
}

pub(crate) const QUALIFIED_NATIVES: &[QualifiedNativeSpec] = &[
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
    if matches!(
        name,
        "any"
            | "record"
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
    ) {
        return NAME_FLAG_BUILTIN;
    }
    0
}

pub(crate) fn is_native_name(name: &str) -> bool {
    matches!(
        name,
        "input"
            | "VFS"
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
            | "record"
            | "wrap"
            | "unwrap"
            | "VM"
    )
}

pub(crate) fn target_name_allowed(name: &str) -> bool {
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
                | "record"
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
