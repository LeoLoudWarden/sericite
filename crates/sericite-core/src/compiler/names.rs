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
