use crate::error::ErrorKind;
use crate::value::{ContractTag, SequenceKind, Value};

pub const CODE_OVERHEAD_BYTES: u64 = size_of::<CodeUnit>() as u64;
pub const INSTRUCTION_BYTES: u64 = size_of::<Instruction>() as u64;
pub const CONSTANT_SLOT_BYTES: u64 = size_of::<Value>() as u64;
pub const VARIABLE_SLOT_BYTES: u64 = 24;
pub const VARIABLE_REGISTER_BYTES: u64 = 4;
pub const NATIVE_ARGUMENT_BYTES: u64 = 4;
pub const NATIVE_MISSING_ARGUMENT: u32 = u32::MAX;
pub const CALL_OPERAND_BYTES: u64 = size_of::<CallOperand>() as u64;
pub const KEYWORD_SLOT_BYTES: u64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

impl CompareOp {
    pub(crate) const fn is_equality(self) -> bool {
        matches!(self, Self::Equal | Self::NotEqual)
    }

    pub(crate) const fn equality(self, equal: bool) -> bool {
        match self {
            Self::Equal => equal,
            Self::NotEqual => !equal,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeFunction {
    Input,
    Vm,
    Vfs,
    ReadFile,
    PathExists,
    WriteFile,
    DeleteFile,
    MakeDir,
    ListDir,
    RenameFile,
    CopyFile,
    DeleteDir,
    RenameDir,
    CopyDir,
    Int,
    Len,
    Float,
    Bool,
    Str,
    Repr,
    Type,
    Ascii,
    Format,
    Range,
    List,
    Tuple,
    TupleFromFloat,
    Dict,
    Record,
    DictFromRecord,
    SchemaFromRecord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeMethod {
    VmRun,
    VmExec,
    VmFeedInput,
    VmAddBreakpoint,
    VmRemoveBreakpoint,
    VmBreakpoints,
    VmStep,
    VmStepInstruction,
    VmSnapshot,
    VmStdout,
    VmTerminate,
    VmDispose,
    VmTakeFs,
    VfsReadFile,
    VfsWriteFile,
    VfsDeleteFile,
    VfsRenameFile,
    VfsCopyFile,
    VfsMakeDir,
    VfsDeleteDir,
    VfsRenameDir,
    VfsCopyDir,
    VfsListDir,
    VfsPathExists,
    ListAppend,
    ListPop,
    ListCount,
    ListIndex,
    TupleCount,
    TupleIndex,
    DictKeys,
    DictValues,
    DictItems,
    DictGet,
    DictPop,
    StringStrip,
    StringLstrip,
    StringRstrip,
    StringSplit,
    StringSplitlines,
    StringJoin,
    StringFind,
    StringReplace,
    StringPartition,
    StringRpartition,
}

impl NativeMethod {
    pub fn resolve(target: Value, name: &str) -> Option<Self> {
        match target {
            Value::Vm(_) => Some(match name {
                "run" => Self::VmRun,
                "exec" => Self::VmExec,
                "feed_input" => Self::VmFeedInput,
                "add_breakpoint" => Self::VmAddBreakpoint,
                "remove_breakpoint" => Self::VmRemoveBreakpoint,
                "breakpoints" => Self::VmBreakpoints,
                "step" => Self::VmStep,
                "step_instruction" => Self::VmStepInstruction,
                "snapshot" => Self::VmSnapshot,
                "stdout" => Self::VmStdout,
                "terminate" => Self::VmTerminate,
                "dispose" => Self::VmDispose,
                "take_fs" => Self::VmTakeFs,
                _ => return None,
            }),
            Value::Vfs(_) => Some(match name {
                "read_file" => Self::VfsReadFile,
                "write_file" => Self::VfsWriteFile,
                "delete_file" => Self::VfsDeleteFile,
                "rename_file" => Self::VfsRenameFile,
                "copy_file" => Self::VfsCopyFile,
                "make_dir" => Self::VfsMakeDir,
                "delete_dir" => Self::VfsDeleteDir,
                "rename_dir" => Self::VfsRenameDir,
                "copy_dir" => Self::VfsCopyDir,
                "list_dir" => Self::VfsListDir,
                "path_exists" => Self::VfsPathExists,
                _ => return None,
            }),
            Value::List(_) => Some(match name {
                "append" => Self::ListAppend,
                "pop" => Self::ListPop,
                "count" => Self::ListCount,
                "index" => Self::ListIndex,
                _ => return None,
            }),
            Value::Tuple(_) => Some(match name {
                "count" => Self::TupleCount,
                "index" => Self::TupleIndex,
                _ => return None,
            }),
            Value::Dict(_) => Some(match name {
                "keys" => Self::DictKeys,
                "values" => Self::DictValues,
                "items" => Self::DictItems,
                "get" => Self::DictGet,
                "pop" => Self::DictPop,
                _ => return None,
            }),
            Value::String(_) => Some(match name {
                "strip" => Self::StringStrip,
                "lstrip" => Self::StringLstrip,
                "rstrip" => Self::StringRstrip,
                "split" => Self::StringSplit,
                "splitlines" => Self::StringSplitlines,
                "join" => Self::StringJoin,
                "find" => Self::StringFind,
                "replace" => Self::StringReplace,
                "partition" => Self::StringPartition,
                "rpartition" => Self::StringRpartition,
                _ => return None,
            }),
            _ => None,
        }
    }

    pub fn signature(self) -> &'static [&'static str] {
        match self {
            Self::VmRun => &["inputs"],
            Self::VmFeedInput => &["value"],
            Self::VmAddBreakpoint | Self::VmRemoveBreakpoint => &["line", "path"],
            Self::VmExec => &["source"],
            Self::VmTerminate
            | Self::VmDispose
            | Self::VmTakeFs
            | Self::VmStdout
            | Self::VmSnapshot
            | Self::VmBreakpoints
            | Self::VmStep
            | Self::VmStepInstruction => &[],
            Self::VfsReadFile
            | Self::VfsDeleteFile
            | Self::VfsMakeDir
            | Self::VfsDeleteDir
            | Self::VfsListDir
            | Self::VfsPathExists => &["path"],
            Self::VfsWriteFile => &["path", "text"],
            Self::VfsRenameFile | Self::VfsRenameDir => &["old_path", "new_path"],
            Self::VfsCopyFile | Self::VfsCopyDir => &["source_path", "destination_path"],
            Self::ListAppend | Self::ListCount | Self::TupleCount => &["value"],
            Self::ListPop => &["index"],
            Self::ListIndex | Self::TupleIndex => &["value", "start", "stop"],
            Self::DictKeys | Self::DictValues | Self::DictItems => &[],
            Self::DictGet | Self::DictPop => &["key", "default"],
            Self::StringStrip | Self::StringLstrip | Self::StringRstrip => &["chars"],
            Self::StringSplit => &["sep", "maxsplit"],
            Self::StringSplitlines => &["keepends"],
            Self::StringJoin => &["values"],
            Self::StringFind => &["sub", "start", "end"],
            Self::StringReplace => &["old", "new", "count"],
            Self::StringPartition | Self::StringRpartition => &["sep"],
        }
    }

    pub fn is_sequence(self) -> bool {
        matches!(
            self,
            Self::ListAppend
                | Self::ListPop
                | Self::ListCount
                | Self::ListIndex
                | Self::TupleCount
                | Self::TupleIndex
        )
    }

    pub fn is_dict(self) -> bool {
        matches!(
            self,
            Self::DictKeys | Self::DictValues | Self::DictItems | Self::DictGet | Self::DictPop
        )
    }

    pub fn is_text(self) -> bool {
        matches!(
            self,
            Self::StringStrip
                | Self::StringLstrip
                | Self::StringRstrip
                | Self::StringSplit
                | Self::StringSplitlines
                | Self::StringJoin
                | Self::StringFind
                | Self::StringReplace
                | Self::StringPartition
                | Self::StringRpartition
        )
    }

    pub fn is_positional_only(self) -> bool {
        self.is_sequence() || self.is_dict() || self.is_text()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VacuumAction {
    MaterializeNone,
    Branch { next: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueRoute {
    pub destination: u32,
    pub next: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallContinuation {
    pub on_value: ValueRoute,
    pub on_vacuum: VacuumAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallArgumentKind {
    Positional,
    Keyword { name: u32, key: u32 },
    ExpandSequence,
    ExpandMapping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallOperand {
    pub register: u32,
    pub kind: CallArgumentKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureOperand {
    Cell(u32),
    Value(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractOperandKind {
    Omitted,
    Atom(ContractTag),
    Schema(u32),
    NullableAtom(ContractTag),
    NullableSchema(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractOperand {
    pub kind: ContractOperandKind,
    pub label: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldOperand {
    pub name: u32,
    pub contract: ContractOperand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionFilter {
    Any,
    Kind(ErrorKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExceptionHandler {
    pub start: u32,
    pub end: u32,
    pub target: u32,
    pub error_slot: u32,
    pub filter: ExceptionFilter,
    pub finally: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionBinding {
    Register(u32),
    Cell(u32),
    Global(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitAction {
    Return { source: Option<u32> },
    Break { target: u32 },
    Continue { target: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instruction {
    LoadConst {
        dst: u32,
        constant: u32,
    },
    ImportAddon {
        dst: u32,
        name: u32,
    },
    ImportModule {
        continuation: CallContinuation,
        name: u32,
        level: u32,
    },
    ImportFrom {
        continuation: CallContinuation,
        module: u32,
        name: u32,
    },
    Move {
        dst: u32,
        src: u32,
    },
    Add {
        dst: u32,
        left: u32,
        right: u32,
    },
    Subtract {
        dst: u32,
        left: u32,
        right: u32,
    },
    Multiply {
        dst: u32,
        left: u32,
        right: u32,
    },
    FloorDivide {
        dst: u32,
        left: u32,
        right: u32,
    },
    Divide {
        dst: u32,
        left: u32,
        right: u32,
    },
    Modulo {
        dst: u32,
        left: u32,
        right: u32,
    },
    Power {
        dst: u32,
        left: u32,
        right: u32,
    },
    Negate {
        dst: u32,
        src: u32,
    },
    BuildSequence {
        dst: u32,
        kind: SequenceKind,
        elements_start: u32,
        elements_len: u32,
    },
    BuildDict {
        dst: u32,
        entries_start: u32,
        entries_len: u32,
    },
    ListAppend {
        target: u32,
        value: u32,
    },
    GetIndex {
        dst: u32,
        target: u32,
        index: u32,
    },
    Slice {
        dst: u32,
        target: u32,
        start: u32,
        stop: u32,
        step: u32,
    },
    SetIndex {
        target: u32,
        index: u32,
        value: u32,
    },
    Not {
        dst: u32,
        src: u32,
    },
    Len {
        dst: u32,
        src: u32,
    },
    Compare {
        dst: u32,
        left: u32,
        right: u32,
        op: CompareOp,
    },
    Contains {
        dst: u32,
        item: u32,
        container: u32,
        negated: bool,
    },
    Jump {
        target: u32,
    },
    JumpIfFalse {
        src: u32,
        target: u32,
    },
    JumpIfTrue {
        src: u32,
        target: u32,
    },
    NativeCall {
        continuation: CallContinuation,
        function: NativeFunction,
        arguments_start: u32,
        arguments_len: u32,
        arguments_valid: bool,
        diagnostic_label: Option<u32>,
    },
    ExpandedNativeCall {
        continuation: CallContinuation,
        function: NativeFunction,
        operands_start: u32,
        operands_len: u32,
        diagnostic_label: Option<u32>,
    },
    Call {
        continuation: CallContinuation,
        target: u32,
        arguments_start: u32,
        arguments_len: u32,
        diagnostic_label: Option<u32>,
    },
    MakeFunction {
        dst: u32,
        definition: u32,
        defaults_start: u32,
        defaults_len: u32,
        captures_start: u32,
        captures_len: u32,
        contracts_start: u32,
        contracts_len: u32,
    },
    MakeSchema {
        dst: u32,
        fields_start: u32,
        fields_len: u32,
    },
    CheckContract {
        continuation: CallContinuation,
        contract: u32,
        src: u32,
    },
    GetAttribute {
        dst: u32,
        target: u32,
        attribute: u32,
        diagnostic_label: Option<u32>,
    },
    SetAttribute {
        target: u32,
        attribute: u32,
        value: u32,
        diagnostic_label: Option<u32>,
    },
    LoadCell {
        dst: u32,
        cell: u32,
    },
    StoreCell {
        cell: u32,
        src: u32,
    },
    LoadGlobal {
        dst: u32,
        source: u32,
    },
    LoadName {
        dst: u32,
        name: u32,
    },
    StoreGlobal {
        target: u32,
        src: u32,
    },
    CheckProducer {
        source: u32,
    },
    IterReset {
        iterator: u32,
    },
    IterNext {
        iterator: u32,
        source: u32,
        continuation: CallContinuation,
    },
    IterDrop {
        iterator: u32,
    },
    Unpack {
        source: u32,
        destinations_start: u32,
        destinations_len: u32,
    },
    Print {
        continuation: CallContinuation,
        operands_start: u32,
        operands_len: u32,
    },
    Raise {
        source: Option<u32>,
        scopes_start: u32,
        scopes_len: u32,
    },
    BindException {
        error_slot: u32,
        binding: ExceptionBinding,
    },
    EnterFinally {
        target: u32,
        error_slot: u32,
    },
    FinishFinally {
        next: u32,
    },
    Unwind {
        action: ExitAction,
    },
    Return {
        source: Option<u32>,
    },
    Stop,
}

#[derive(Debug, Default)]
pub struct CodeUnit {
    pub instructions: Vec<Instruction>,
    pub constants: Vec<Value>,
    pub variables: Vec<String>,
    pub variable_registers: Vec<u32>,
    pub native_arguments: Vec<u32>,
    pub call_operands: Vec<CallOperand>,
    pub call_keywords: Vec<String>,
    pub cell_operands: Vec<CaptureOperand>,
    pub contract_operands: Vec<ContractOperand>,
    pub field_operands: Vec<FieldOperand>,
    pub handlers: Vec<ExceptionHandler>,
    pub error_scope_operands: Vec<u32>,
    pub source_lines: Vec<u32>,
    pub statement_lines: Vec<Option<u32>>,
    pub statement_starts: Vec<u64>,
    pub live_registers: Vec<u64>,
    pub live_words: u32,
    pub register_count: u32,
    pub iterator_count: u32,
    pub error_count: u32,
}

impl CodeUnit {
    pub fn statement_line(&self, pc: usize) -> Option<u32> {
        self.statement_lines.get(pc).copied().flatten()
    }

    pub fn is_statement_start(&self, pc: usize) -> bool {
        self.statement_starts
            .get(pc / 64)
            .is_some_and(|word| word & (1_u64 << (pc % 64)) != 0)
    }
}

#[derive(Debug)]
pub struct FunctionDefinition {
    pub name: String,
    pub parameters: Vec<String>,
    pub parameter_labels: Vec<Option<u32>>,
    pub required: usize,
    pub varargs: Option<usize>,
    pub varargs_name: Option<String>,
    pub kwargs: Option<usize>,
    pub kwargs_name: Option<String>,
    pub captures: Vec<String>,
    pub return_label: Option<u32>,
    pub code: CodeUnit,
}
