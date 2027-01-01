use crate::Kernel;

use crate::accounting::{
    AccountId, AccountRoute, AllocationReceipt, Meter, PrimitiveContext, ResourceLimits,
};
use crate::decimal::DecimalParseJob;
use crate::error::{Error, ErrorKind, ResourceKind, SyntaxContinuation};
use crate::float_parse::FloatParseJob;
use crate::fstring::{self, Conversion, OriginMap, RawPart, SourceRegion};
use crate::heap::{BigInt, Handle, StringValue, decode_codepoint};
use crate::isa::{
    CALL_OPERAND_BYTES, CODE_OVERHEAD_BYTES, CONSTANT_SLOT_BYTES, CallArgumentKind,
    CallContinuation, CallOperand, CaptureOperand, CodeUnit, CompareOp, ContractOperand,
    ContractOperandKind, ExceptionBinding, ExceptionFilter, ExceptionHandler, ExitAction,
    FieldOperand, FunctionDefinition, INSTRUCTION_BYTES, Instruction, KEYWORD_SLOT_BYTES,
    NATIVE_ARGUMENT_BYTES, NATIVE_MISSING_ARGUMENT, NativeFunction, VARIABLE_REGISTER_BYTES,
    VARIABLE_SLOT_BYTES, VacuumAction, ValueRoute,
};
use crate::job::Progress;
use crate::metered::MeteredVec;
use crate::module::{CodeIdentity, ModuleMetadata};
use crate::trace::Trace;
use crate::unicode_identifiers::{is_identifier_continue, is_identifier_start};
use crate::value::{ContractTag, SequenceKind, Value};

const TOKEN_BYTES: u64 = 32;
const AST_NODE_BYTES: u64 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputStatus {
    Complete,
    Continue,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputContinuation {
    Delimiter,
    Literal,
    BlockHeader,
    OpenBlock,
    Decorator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputAnalysis {
    pub status: InputStatus,
    pub continuation: Option<InputContinuation>,
    pub expression: bool,
}

impl InputAnalysis {
    fn complete(expression: bool) -> Self {
        Self {
            status: InputStatus::Complete,
            continuation: None,
            expression,
        }
    }

    fn invalid() -> Self {
        Self {
            status: InputStatus::Invalid,
            continuation: None,
            expression: false,
        }
    }

    fn continuing(continuation: InputContinuation) -> Self {
        Self {
            status: InputStatus::Continue,
            continuation: Some(continuation),
            expression: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompileLimits {
    pub max_compile_work: u64,
    pub max_compile_heap_bytes: u64,
    pub max_source_octets: u64,
    pub max_syntax_nesting: u32,
    pub max_emitted_instructions: u64,
}

impl CompileLimits {
    pub(crate) fn tighten(&mut self, ceiling: &Self) {
        self.max_compile_work = self.max_compile_work.min(ceiling.max_compile_work);
        self.max_compile_heap_bytes = self
            .max_compile_heap_bytes
            .min(ceiling.max_compile_heap_bytes);
        self.max_source_octets = self.max_source_octets.min(ceiling.max_source_octets);
        self.max_syntax_nesting = self.max_syntax_nesting.min(ceiling.max_syntax_nesting);
        self.max_emitted_instructions = self
            .max_emitted_instructions
            .min(ceiling.max_emitted_instructions);
    }
}

impl Default for CompileLimits {
    fn default() -> Self {
        Self {
            max_compile_work: 10_000_000,
            max_compile_heap_bytes: 16 * 1024 * 1024,
            max_source_octets: 64 * 1024,
            max_syntax_nesting: 64,
            max_emitted_instructions: 100_000,
        }
    }
}

pub struct CompileSession<'a> {
    meter: Meter<'a>,
    owner: AccountId,
    identity: CodeIdentity,
    metadata: ModuleMetadata,
    error_line: u32,
    error_offset: Option<usize>,
    limits: CompileLimits,
    work_used: u64,
    emitted_instructions: u64,
    temporary: Vec<AllocationReceipt>,
    functions: Vec<FunctionDefinition>,
    diagnostic_names: Vec<DiagnosticLabel>,
    diagnostic_receipts: Vec<AllocationReceipt>,
    persistent_route: Option<AccountRoute>,
    charge_runtime: bool,
    exec_mode: bool,
}

impl<'a> CompileSession<'a> {
    pub fn new(
        meter: Meter<'a>,
        owner: AccountId,
        identity: CodeIdentity,
        limits: CompileLimits,
        source_len: usize,
    ) -> Result<Self, Error> {
        if source_len as u64 > limits.max_source_octets {
            return Err(Error::compile_resource(
                ResourceKind::SourceBytes,
                "source size limit exceeded",
            ));
        }
        Ok(Self {
            meter,
            owner,
            identity,
            metadata: ModuleMetadata::default(),
            error_line: 1,
            error_offset: Some(0),
            limits,
            work_used: 0,
            emitted_instructions: 0,
            temporary: Vec::new(),
            functions: Vec::new(),
            diagnostic_names: Vec::new(),
            diagnostic_receipts: Vec::new(),
            persistent_route: None,
            charge_runtime: false,
            exec_mode: false,
        })
    }

    fn nested(
        meter: Meter<'a>,
        owner: AccountId,
        identity: CodeIdentity,
        limits: CompileLimits,
        source_len: usize,
        persistent_route: AccountRoute,
    ) -> Result<Self, Error> {
        let mut session = Self::new(meter, owner, identity, limits, source_len)?;
        session.persistent_route = Some(persistent_route);
        session.charge_runtime = true;
        Ok(session)
    }

    pub fn work_used(&self) -> u64 {
        self.work_used
    }

    pub(crate) fn max_syntax_nesting(&self) -> u32 {
        self.limits.max_syntax_nesting
    }

    pub(crate) fn set_metadata(&mut self, metadata: ModuleMetadata) {
        self.metadata = metadata;
    }

    fn note_error_position(&mut self, line: u32, offset: usize) {
        self.error_line = line;
        self.error_offset = Some(offset);
    }

    fn locate_error(&self, source: &str, error: Error) -> Error {
        if error.kind != ErrorKind::SyntaxError {
            return error;
        }
        let column = self.error_offset.map(|offset| {
            let line_start = source.as_bytes()[..offset]
                .iter()
                .rposition(|byte| matches!(byte, b'\r' | b'\n'))
                .map_or(0, |index| index + 1);
            u32::try_from(source[line_start..offset].chars().count() + 1).unwrap_or(u32::MAX)
        });
        error.with_location(
            self.identity,
            self.metadata.logical_path().to_owned(),
            Some(self.error_line),
            column,
        )
    }

    fn intern_diagnostic_label(&mut self, name: &str) -> Result<u32, Error> {
        for index in 0..self.diagnostic_names.len() {
            let matches = self.diagnostic_names[index].text == name
                && self.diagnostic_names[index].fields.is_empty();
            self.work(1)?;
            if matches {
                return Ok(index as u32);
            }
        }
        let index = self.diagnostic_names.len() as u32;
        self.diagnostic_names.push(DiagnosticLabel {
            text: name.to_owned(),
            fields: Vec::new(),
        });
        let receipt = self.allocate_persistent(4 + name.len() as u64)?;
        self.diagnostic_receipts.push(receipt);
        Ok(index)
    }

    fn intern_schema_label(
        &mut self,
        name: &str,
        fields: Vec<(String, u32)>,
    ) -> Result<u32, Error> {
        for index in 0..self.diagnostic_names.len() {
            let matches = self.diagnostic_names[index].text == name
                && self.diagnostic_names[index].fields == fields;
            self.work(1)?;
            if matches {
                return Ok(index as u32);
            }
        }
        let index = self.diagnostic_names.len() as u32;
        let field_bytes = fields
            .iter()
            .map(|(name, _)| name.len() as u64 + 8)
            .sum::<u64>();
        self.diagnostic_names.push(DiagnosticLabel {
            text: name.to_owned(),
            fields,
        });
        let receipt = self.allocate_persistent(4 + name.len() as u64 + field_bytes)?;
        self.diagnostic_receipts.push(receipt);
        Ok(index)
    }

    fn check_heap(&self) -> Result<(), Error> {
        if self.meter.live_heap_bytes(self.owner)? > self.limits.max_compile_heap_bytes {
            return Err(Error::compile_resource(
                ResourceKind::LiveHeapBytes,
                "compile heap limit exceeded",
            ));
        }
        Ok(())
    }

    pub(crate) fn allocate_temporary(&mut self, bytes: u64) -> Result<(), Error> {
        let receipt = self.meter.allocate_scratch(bytes)?;
        if let Err(error) = self.check_heap() {
            self.meter.release_scratch(receipt);
            return Err(error);
        }
        self.temporary.push(receipt);
        Ok(())
    }

    pub(crate) fn reserve_temporary<T>(&mut self, values: &mut Vec<T>) -> Result<(), Error> {
        if values.capacity() > values.len() {
            return Ok(());
        }
        let element_bytes = size_of::<T>().max(1) as u64;
        self.allocate_temporary(element_bytes)?;
        let capacity = values.capacity();
        if values.try_reserve(1).is_err() {
            if let Some(receipt) = self.temporary.pop() {
                self.meter.release_scratch(receipt);
            }
            return Err(Error::internal("temporary buffer allocation failed"));
        }
        let grown = values.capacity().saturating_sub(capacity);
        if grown > 1 {
            let additional = (grown as u64 - 1)
                .checked_mul(element_bytes)
                .ok_or_else(|| Error::internal("temporary buffer size overflow"))?;
            self.allocate_temporary(additional)?;
        }
        Ok(())
    }

    pub(crate) fn push_temporary<T>(&mut self, values: &mut Vec<T>, value: T) -> Result<(), Error> {
        self.reserve_temporary(values)?;
        values.push(value);
        Ok(())
    }

    pub(crate) fn copy_temporary_string(&mut self, text: &str) -> Result<String, Error> {
        self.allocate_temporary(text.len() as u64)?;
        let mut copied = String::new();
        if copied.try_reserve_exact(text.len()).is_err() {
            return Err(Error::internal("temporary string allocation failed"));
        }
        if copied.capacity() > text.len() {
            self.allocate_temporary((copied.capacity() - text.len()) as u64)?;
        }
        copied.push_str(text);
        Ok(copied)
    }

    fn value_route(&self) -> &AccountRoute {
        self.persistent_route.as_ref().unwrap_or(&self.meter.route)
    }

    fn with_persistent<T>(
        &mut self,
        operation: impl FnOnce(&mut Meter<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let Some(mut route) = self.persistent_route.take() else {
            return operation(&mut self.meter);
        };
        self.meter.swap_route(&mut route);
        let result = operation(&mut self.meter);
        self.meter.swap_route(&mut route);
        self.persistent_route = Some(route);
        result
    }

    fn allocate_persistent(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        let receipt = self.with_persistent(|meter| meter.allocate_scratch(bytes))?;
        if let Err(error) = self.check_heap() {
            self.meter.release_scratch(receipt);
            return Err(error);
        }
        Ok(receipt)
    }

    pub(crate) fn temporary_checkpoint(&self) -> usize {
        self.temporary.len()
    }

    pub(crate) fn release_temporary_since(&mut self, checkpoint: usize) {
        if checkpoint > self.temporary.len() {
            return;
        }
        for receipt in self.temporary.drain(checkpoint..) {
            self.meter.release_scratch(receipt);
        }
    }

    fn release_temporary(&mut self) {
        self.release_temporary_since(0);
    }
}

impl PrimitiveContext for CompileSession<'_> {
    fn current_account(&self) -> AccountId {
        self.owner
    }

    fn work(&mut self, amount: u64) -> Result<(), Error> {
        let work = self.work_used.checked_add(amount).ok_or_else(|| {
            Error::compile_resource(ResourceKind::Work, "compile work accounting overflow")
        })?;
        if work > self.limits.max_compile_work {
            return Err(Error::compile_resource(
                ResourceKind::Work,
                "compile work limit exceeded",
            ));
        }
        if self.charge_runtime {
            self.meter.work(amount)?;
        }
        self.work_used = work;
        Ok(())
    }

    fn allocate_bigint(&mut self, capacity: usize) -> Result<Handle, Error> {
        let handle = self.with_persistent(|meter| meter.allocate_bigint(capacity))?;
        if let Err(error) = self.check_heap() {
            self.meter.release(handle)?;
            return Err(error);
        }
        Ok(handle)
    }

    fn bigint(&self, handle: Handle) -> Result<&BigInt, Error> {
        self.meter.bigint(handle)
    }

    fn bigint_mut(&mut self, handle: Handle) -> Result<&mut BigInt, Error> {
        self.meter.bigint_mut(handle)
    }

    fn allocate_string(&mut self, capacity: usize) -> Result<Handle, Error> {
        let handle = self.with_persistent(|meter| meter.allocate_string(capacity))?;
        if let Err(error) = self.check_heap() {
            self.meter.release(handle)?;
            return Err(error);
        }
        Ok(handle)
    }

    fn string(&self, handle: Handle) -> Result<&StringValue, Error> {
        self.meter.string(handle)
    }

    fn string_mut(&mut self, handle: Handle) -> Result<&mut StringValue, Error> {
        self.meter.string_mut(handle)
    }

    fn check_integer_bits(&self, bits: u32) -> Result<(), Error> {
        self.meter.check_integer_bits_for(self.value_route(), bits)
    }

    fn check_integer_power_bits(&self, base_bits: u32, exponent: &BigInt) -> Result<(), Error> {
        self.meter.check_integer_power_bits(base_bits, exponent)
    }

    fn check_text_codepoints(&self, codepoints: u64) -> Result<(), Error> {
        self.meter
            .check_text_codepoints_for(self.value_route(), codepoints)
    }

    fn check_sequence_length(&self, length: u64) -> Result<(), Error> {
        self.meter.check_sequence_length(length)
    }

    fn check_sequence_repeat(&self, length: u64, count: &BigInt) -> Result<(), Error> {
        self.meter.check_sequence_repeat(length, count)
    }

    fn allocate_sequence(
        &mut self,
        kind: crate::value::SequenceKind,
        capacity: usize,
    ) -> Result<Handle, Error> {
        self.meter.allocate_sequence(kind, capacity)
    }

    fn sequence(&self, handle: Handle) -> Result<&crate::heap::SequenceValue, Error> {
        self.meter.sequence(handle)
    }

    fn sequence_mut(&mut self, handle: Handle) -> Result<&mut crate::heap::SequenceValue, Error> {
        self.meter.sequence_mut(handle)
    }

    fn release(&mut self, handle: Handle) -> Result<(), Error> {
        self.meter.release(handle)
    }

    fn allocate_scratch(&mut self, bytes: u64) -> Result<AllocationReceipt, Error> {
        self.allocate_persistent(bytes)
    }

    fn grow_scratch(
        &mut self,
        receipt: &mut AllocationReceipt,
        additional: u64,
    ) -> Result<(), Error> {
        self.meter.grow_scratch(receipt, additional)
    }

    fn release_scratch_bytes(
        &mut self,
        receipt: &mut AllocationReceipt,
        bytes: u64,
    ) -> Result<(), Error> {
        self.meter.release_scratch_bytes(receipt, bytes)
    }

    fn release_scratch(&mut self, receipt: AllocationReceipt) {
        self.meter.release_scratch(receipt);
    }
}

mod lexer;
use lexer::*;
pub(crate) mod names;
#[doc(hidden)]
pub use lexer::{LexDiagnostic, LexDiagnosticKind, LexOutput, Token, TokenKind, lex_analysis};
use names::*;

mod syntax;
pub(crate) use syntax::*;

mod parser;
pub(crate) use parser::*;

struct LoopContext {
    continue_target: u32,
    break_jumps: Vec<usize>,
}

#[derive(Clone)]
struct OuterScope {
    locals: Vec<String>,
    labels: Vec<Option<u32>>,
    globals: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OuterBinding {
    Missing,
    Local,
    Global,
}

#[derive(Default)]
struct ScopeUse {
    assigned: Vec<String>,
    loaded: Vec<String>,
    globals: Vec<String>,
    nonlocals: Vec<String>,
}

#[derive(Default)]
struct ComprehensionScope {
    variables: Vec<(String, u32)>,
}

struct ComprehensionLoop {
    iterator: u32,
    start: u32,
    next: usize,
    condition_jumps: Vec<usize>,
}

trait ExpressionOperand {
    fn expression_id(self) -> ExpressionId;
}

impl ExpressionOperand for ExpressionId {
    fn expression_id(self) -> ExpressionId {
        self
    }
}

impl ExpressionOperand for &ExpressionId {
    fn expression_id(self) -> ExpressionId {
        *self
    }
}

trait TargetOperand {
    fn target_id(self) -> TargetId;
}

impl TargetOperand for TargetId {
    fn target_id(self) -> TargetId {
        self
    }
}

impl TargetOperand for &TargetId {
    fn target_id(self) -> TargetId {
        *self
    }
}

#[derive(Clone, Copy)]
enum ScopeExpressionTask {
    Expression(ExpressionId),
    FString(FStringPartsId),
}

enum DeclarationTask {
    Statement(StatementId),
    Expression(ExpressionId),
    Target(TargetId),
    Write(String),
    BeginFunction(StatementId),
    FinishFunction,
}

struct CodeGenerator<'a, 'b, 'syntax> {
    session: &'b mut CompileSession<'a>,
    syntax: &'syntax Syntax,
    code: CodeUnit,
    receipts: Vec<AllocationReceipt>,
    loops: Vec<LoopContext>,
    comprehension_scopes: Vec<ComprehensionScope>,
    globals: Option<Vec<(String, u32, Option<u32>)>>,
    outer_scopes: Vec<OuterScope>,
    global_declarations: Vec<String>,
    nonlocal_declarations: Vec<String>,
    captures: Vec<String>,
    labels: Vec<Option<u32>>,
    capture_labels: Vec<Option<u32>>,
    in_function: bool,
    current_line: u32,
    current_statement_line: Option<u32>,
    statement_pending: bool,
    error_scopes: Vec<u32>,
}

impl CodeGenerator<'_, '_, '_> {
    fn emit(&mut self, instruction: Instruction) -> Result<usize, Error> {
        self.emit_with_statement(instruction, self.current_statement_line)
    }

    fn emit_synthetic(&mut self, instruction: Instruction) -> Result<usize, Error> {
        self.emit_with_statement(instruction, None)
    }

    fn emit_with_statement(
        &mut self,
        instruction: Instruction,
        statement_line: Option<u32>,
    ) -> Result<usize, Error> {
        if self.session.emitted_instructions >= self.session.limits.max_emitted_instructions {
            return Err(Error::compile_resource(
                ResourceKind::EmittedInstructions,
                "emitted instruction limit exceeded",
            ));
        }
        self.session.work(1)?;
        self.session.emitted_instructions += 1;
        let index = self.code.instructions.len();
        self.code.instructions.push(instruction);
        self.code.source_lines.push(self.current_line);
        self.code.statement_lines.push(statement_line);
        if statement_line.is_some() && self.statement_pending {
            let word = index / 64;
            self.code.statement_starts[word] |= 1_u64 << (index % 64);
            self.statement_pending = false;
        }
        Ok(index)
    }

    fn current_target(&self) -> Result<u32, Error> {
        u32::try_from(self.code.instructions.len())
            .map_err(|_| Error::internal("jump target overflow"))
    }

    fn patch_jump(&mut self, index: usize, target: u32) -> Result<(), Error> {
        self.session.work(1)?;
        let instruction = self
            .code
            .instructions
            .get_mut(index)
            .ok_or_else(|| Error::internal("jump index is out of bounds"))?;
        match instruction {
            Instruction::Jump {
                target: destination,
            }
            | Instruction::JumpIfFalse {
                target: destination,
                ..
            }
            | Instruction::JumpIfTrue {
                target: destination,
                ..
            }
            | Instruction::EnterFinally {
                target: destination,
                ..
            } => *destination = target,
            Instruction::FinishFinally { next } => *next = target,
            Instruction::Unwind {
                action:
                    ExitAction::Break {
                        target: destination,
                    },
            } => *destination = target,
            _ => return Err(Error::internal("attempted to patch a non-jump instruction")),
        }
        Ok(())
    }

    fn patch_loop_value(&mut self, index: usize, target: u32) -> Result<(), Error> {
        self.session.work(1)?;
        match &mut self.code.instructions[index] {
            Instruction::Call { continuation, .. } | Instruction::IterNext { continuation, .. } => {
                continuation.on_value.next = target;
            }
            _ => {
                return Err(Error::internal(
                    "attempted to patch a non-loop continuation",
                ));
            }
        }
        Ok(())
    }

    fn patch_loop_no_value(&mut self, index: usize, target: u32) -> Result<(), Error> {
        self.session.work(1)?;
        match &mut self.code.instructions[index] {
            Instruction::Call { continuation, .. } | Instruction::IterNext { continuation, .. } => {
                continuation.on_vacuum = VacuumAction::Branch { next: target };
            }
            _ => {
                return Err(Error::internal(
                    "attempted to patch a non-loop continuation",
                ));
            }
        }
        Ok(())
    }

    fn temporary(&mut self) -> Result<u32, Error> {
        self.session.work(1)?;
        self.code.register_count = self
            .code
            .register_count
            .checked_add(1)
            .ok_or_else(|| Error::internal("register index overflow"))?;
        Ok(self.code.register_count - 1)
    }

    fn ordinary_continuation(&self, dst: u32) -> Result<CallContinuation, Error> {
        let next = self
            .current_target()?
            .checked_add(1)
            .ok_or_else(|| Error::internal("call successor overflow"))?;
        Ok(CallContinuation {
            on_value: ValueRoute {
                destination: dst,
                next,
            },
            on_vacuum: VacuumAction::MaterializeNone,
        })
    }

    fn update_call_continuation(
        &mut self,
        index: usize,
        update: impl FnOnce(&mut CallContinuation),
    ) -> Result<(), Error> {
        self.session.work(1)?;
        let instruction = self
            .code
            .instructions
            .get_mut(index)
            .ok_or_else(|| Error::internal("call continuation index is out of bounds"))?;
        let continuation = match instruction {
            Instruction::Call { continuation, .. }
            | Instruction::NativeCall { continuation, .. }
            | Instruction::ExpandedNativeCall { continuation, .. }
            | Instruction::Print { continuation, .. } => continuation,
            _ => return Err(Error::internal("result-else target is not a call")),
        };
        update(continuation);
        Ok(())
    }

    fn variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        for scope in self.comprehension_scopes.iter().rev() {
            for (candidate, register) in &scope.variables {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(Some(*register));
                }
            }
        }
        for (index, candidate) in self.code.variables.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return self
                    .code
                    .variable_registers
                    .get(index)
                    .copied()
                    .ok_or_else(|| Error::internal("variable register mapping is missing"))
                    .map(Some);
            }
        }
        Ok(None)
    }

    fn code_variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        for (index, candidate) in self.code.variables.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return self
                    .code
                    .variable_registers
                    .get(index)
                    .copied()
                    .ok_or_else(|| Error::internal("variable register mapping is missing"))
                    .map(Some);
            }
        }
        Ok(None)
    }

    fn declared_global(&self, name: &str) -> bool {
        self.global_declarations
            .iter()
            .any(|candidate| candidate == name)
    }

    fn declared_nonlocal(&self, name: &str) -> bool {
        self.nonlocal_declarations
            .iter()
            .any(|candidate| candidate == name)
    }

    fn outer_binding(&mut self, name: &str) -> Result<OuterBinding, Error> {
        for scope in &self.outer_scopes {
            for candidate in &scope.locals {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(OuterBinding::Local);
                }
            }
            for candidate in &scope.globals {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(OuterBinding::Global);
                }
            }
        }
        Ok(OuterBinding::Missing)
    }

    fn capture(&mut self, name: &str) -> Result<u32, Error> {
        if self.outer_binding(name)? != OuterBinding::Local {
            if self.declared_nonlocal(name) {
                return Err(Error::syntax("nonlocal binding was not found"));
            }
            return Err(Error::name("undefined name in minimal compiler"));
        }
        for (index, candidate) in self.captures.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return Ok((self.code.variables.len() + index) as u32);
            }
        }
        let index = self.code.variables.len() + self.captures.len();
        let label = self.label_for_name(name)?;
        self.captures.push(name.to_owned());
        self.capture_labels.push(label);
        let receipt = self
            .session
            .allocate_persistent(VARIABLE_SLOT_BYTES + NATIVE_ARGUMENT_BYTES + name.len() as u64)?;
        self.receipts.push(receipt);
        Ok(index as u32)
    }

    fn local_or_captured_cell(&mut self, name: &str) -> Result<Option<u32>, Error> {
        if self.declared_global(name) {
            return Ok(None);
        }
        if let Some(register) = self.code_variable(name)? {
            return Ok(Some(register));
        }
        if self.declared_nonlocal(name) || self.outer_binding(name)? == OuterBinding::Local {
            return self.capture(name).map(Some);
        }
        Ok(None)
    }

    fn global_variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        let Some(globals) = &self.globals else {
            return Ok(None);
        };
        for (candidate, register, _) in globals {
            self.session.work(1)?;
            if candidate == name {
                return Ok(Some(*register));
            }
        }
        Ok(None)
    }

    fn label_for_name(&mut self, name: &str) -> Result<Option<u32>, Error> {
        if let Some(register) = self.code_variable(name)? {
            return Ok(self.labels.get(register as usize).copied().flatten());
        }
        for (index, candidate) in self.captures.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return Ok(self.capture_labels.get(index).copied().flatten());
            }
        }
        for scope in &self.outer_scopes {
            for (index, candidate) in scope.locals.iter().enumerate() {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(scope.labels.get(index).copied().flatten());
                }
            }
        }
        if let Some(globals) = &self.globals {
            for (candidate, _, label) in globals {
                self.session.work(1)?;
                if candidate == name {
                    return Ok(*label);
                }
            }
        }
        Ok(None)
    }

    fn expression_label(
        &mut self,
        expression: impl ExpressionOperand,
    ) -> Result<Option<u32>, Error> {
        let mut expression = expression.expression_id();
        loop {
            match self.syntax.expression(expression) {
                Expression::Name(name) => return self.label_for_name(name),
                Expression::Call { target, .. } => expression = *target,
                _ => return Ok(None),
            }
        }
    }

    fn join_labels(environments: &[Vec<Option<u32>>]) -> Vec<Option<u32>> {
        let mut result = environments.first().cloned().unwrap_or_default();
        for environment in &environments[1..] {
            for (index, label) in result.iter_mut().enumerate() {
                if environment.get(index).copied().flatten() != *label {
                    *label = None;
                }
            }
        }
        result
    }

    fn clear_target_labels(&mut self, target: impl TargetOperand) -> Result<(), Error> {
        let mut targets = Vec::new();
        self.session
            .push_temporary(&mut targets, target.target_id())?;
        while let Some(target) = targets.pop() {
            match self.syntax.target(target) {
                Target::Name(name) => self.set_label(name, None)?,
                Target::Tuple(children) => {
                    for child in children.iter().rev().copied() {
                        self.session.push_temporary(&mut targets, child)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn clear_assigned_labels(&mut self, statements: &[StatementId]) -> Result<(), Error> {
        enum ClearTask {
            Statement(StatementId),
            Name(String),
        }
        let mut tasks = Vec::new();
        for statement in statements.iter().rev().copied() {
            self.session
                .push_temporary(&mut tasks, ClearTask::Statement(statement))?;
        }
        while let Some(task) = tasks.pop() {
            let statement = match task {
                ClearTask::Name(name) => {
                    self.set_label(&name, None)?;
                    continue;
                }
                ClearTask::Statement(statement) => statement,
            };
            match &self.syntax.statement(statement).kind {
                StatementKind::ImportAddon(bindings) => {
                    for (_, local) in bindings.iter().rev() {
                        let name = self.session.copy_temporary_string(local)?;
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Name(name))?;
                    }
                }
                StatementKind::Assignment {
                    target, else_body, ..
                } => {
                    match target {
                        AssignmentTarget::Pattern(target) => self.clear_target_labels(*target)?,
                        AssignmentTarget::Place(Place::Name(name)) => {
                            let name = name.clone();
                            self.set_label(&name, None)?;
                        }
                        AssignmentTarget::Place(Place::Index { .. } | Place::Attribute { .. }) => {}
                    }
                    if let Some(body) = else_body {
                        for child in body.iter().rev().copied() {
                            self.session
                                .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                        }
                    }
                }
                StatementKind::ChainAssignment { targets, .. } => {
                    for target in targets {
                        self.clear_target_labels(target)?;
                    }
                }
                StatementKind::AugmentedAssignment {
                    target: Place::Name(name),
                    ..
                } => {
                    let name = name.clone();
                    self.set_label(&name, None)?;
                }
                StatementKind::AnnotatedAssignment { name, .. }
                | StatementKind::Function { name, .. }
                | StatementKind::Schema { name, .. } => self.set_label(name, None)?,
                StatementKind::If {
                    branches,
                    else_body,
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                    for (_, body) in branches.iter().rev() {
                        for child in body.iter().rev().copied() {
                            self.session
                                .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                        }
                    }
                }
                StatementKind::While {
                    body, else_body, ..
                } => {
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                    for child in body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                }
                StatementKind::For {
                    target,
                    body,
                    else_body,
                    ..
                } => {
                    self.clear_target_labels(target)?;
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                    for child in body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                }
                StatementKind::Try {
                    body,
                    handlers,
                    else_body,
                    finally_body,
                } => {
                    for child in finally_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                    for child in else_body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                    for handler in handlers.iter().rev() {
                        for child in handler.body.iter().rev().copied() {
                            self.session
                                .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                        }
                        if let Some(name) = &handler.binding {
                            let name = self.session.copy_temporary_string(name)?;
                            self.session
                                .push_temporary(&mut tasks, ClearTask::Name(name))?;
                        }
                    }
                    for child in body.iter().rev().copied() {
                        self.session
                            .push_temporary(&mut tasks, ClearTask::Statement(child))?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticLabel {
    text: String,
    fields: Vec<(String, u32)>,
}

#[derive(Debug)]
pub struct CompiledProgram {
    identity: CodeIdentity,
    metadata: ModuleMetadata,
    compound: bool,
    pub code: CodeUnit,
    pub functions: Vec<FunctionDefinition>,
    diagnostic_names: Vec<DiagnosticLabel>,
    receipts: Vec<AllocationReceipt>,
    history: MeteredVec<CodeIdentity>,
    compile_work: u64,
    constant_unit: usize,
}

impl Trace for CompiledProgram {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for value in &self.code.constants {
            value.trace_handles(visitor);
        }
        for function in &self.functions {
            for value in &function.code.constants {
                value.trace_handles(visitor);
            }
        }
    }
}

impl CompiledProgram {
    pub fn identity(&self) -> CodeIdentity {
        self.identity
    }

    pub fn metadata(&self) -> &ModuleMetadata {
        &self.metadata
    }

    pub(crate) fn history_id(&self) -> Option<CodeIdentity> {
        self.history.first().copied()
    }

    pub(crate) fn reserve_history(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        debug_assert!(self.history.is_empty());
        self.history.try_reserve(1, meter)
    }

    pub(crate) fn push_history_reserved(&mut self, program: CodeIdentity) {
        self.history.push_reserved(program);
    }

    pub(crate) fn pop_program(&mut self) -> Option<CodeIdentity> {
        self.history.pop()
    }

    pub(crate) fn has_history(&self) -> bool {
        !self.history.is_empty()
    }

    pub fn compile_work(&self) -> u64 {
        self.compile_work
    }

    pub fn diagnostic_name(&self, index: Option<u32>) -> Option<&str> {
        self.diagnostic_names
            .get(index? as usize)
            .map(|label| label.text.as_str())
    }

    pub fn diagnostic_field_label(&self, index: Option<u32>, field: &str) -> Option<u32> {
        self.diagnostic_names
            .get(index? as usize)?
            .fields
            .iter()
            .find(|(name, _)| name == field)
            .map(|(_, label)| *label)
    }

    pub(crate) fn code_unit(&self, function: Option<u32>) -> Result<&CodeUnit, Error> {
        match function {
            None => Ok(&self.code),
            Some(index) => self
                .function_definition(index)
                .map(|function| &function.code),
        }
    }

    pub(crate) fn function_definition(&self, index: u32) -> Result<&FunctionDefinition, Error> {
        self.functions
            .get(index as usize)
            .ok_or_else(|| Error::internal("function definition is out of bounds"))
    }

    pub(crate) fn gc_constant(&self, mut remaining: usize) -> Option<Value> {
        let root_len = self.code.constants.len();
        if remaining < root_len {
            return self.code.constants.get(remaining).copied();
        }
        remaining -= root_len;
        for function in &self.functions {
            if remaining < function.code.constants.len() {
                return function.code.constants.get(remaining).copied();
            }
            remaining -= function.code.constants.len();
        }
        None
    }

    pub(crate) fn constant_count(&self) -> usize {
        self.code.constants.len()
            + self
                .functions
                .iter()
                .map(|function| function.code.constants.len())
                .sum::<usize>()
    }

    pub fn variable(&self, name: &str) -> Option<u32> {
        let index = self
            .code
            .variables
            .iter()
            .position(|candidate| candidate == name)?;
        self.code.variable_registers.get(index).copied()
    }

    pub(crate) fn pop_constant(&mut self) -> Option<crate::value::Value> {
        loop {
            let value = if self.constant_unit == 0 {
                self.code.constants.pop()
            } else {
                self.functions
                    .get_mut(self.constant_unit - 1)
                    .and_then(|function| function.code.constants.pop())
            };
            if value.is_some() {
                return value;
            }
            if self.constant_unit == self.functions.len() {
                return None;
            }
            self.constant_unit += 1;
        }
    }

    pub(crate) fn pop_receipt(&mut self) -> Option<AllocationReceipt> {
        self.receipts.pop().or_else(|| self.history.take_receipt())
    }

    pub(crate) fn has_receipts(&self) -> bool {
        !self.receipts.is_empty() || self.history.has_receipt()
    }

    pub(crate) fn has_constants(&self) -> bool {
        !self.code.constants.is_empty()
            || self
                .functions
                .iter()
                .any(|function| !function.code.constants.is_empty())
    }

    pub(crate) fn dispose_owned(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        for value in self.code.constants.drain(..) {
            if value
                .as_handle()
                .is_some_and(|handle| !meter.is_live(handle))
            {
                continue;
            }
            meter.release_value(value)?;
        }
        for function in &mut self.functions {
            for value in function.code.constants.drain(..) {
                if value
                    .as_handle()
                    .is_some_and(|handle| !meter.is_live(handle))
                {
                    continue;
                }
                meter.release_value(value)?;
            }
        }
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
        if let Some(receipt) = self.history.take_receipt() {
            meter.release_scratch(receipt);
        }
        Ok(())
    }

    pub fn dispose(self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.has_history() {
            return Err(Error::internal(
                "program history must be disposed through the program store",
            ));
        }
        self.dispose_owned(meter)
    }
}

mod helpers;
mod scope;
mod statements;

mod codegen;

mod liveness;
use liveness::*;

fn reserve_code(
    nodes: usize,
    session: &mut CompileSession<'_>,
) -> Result<(CodeUnit, Vec<AllocationReceipt>), Error> {
    let instruction_capacity = nodes
        .checked_mul(4)
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| Error::internal("instruction capacity overflow"))?;
    let base_bytes = CODE_OVERHEAD_BYTES
        + instruction_capacity as u64 * INSTRUCTION_BYTES
        + nodes as u64 * CONSTANT_SLOT_BYTES
        + nodes as u64 * (VARIABLE_SLOT_BYTES + VARIABLE_REGISTER_BYTES)
        + nodes as u64 * NATIVE_ARGUMENT_BYTES
        + nodes as u64 * (CALL_OPERAND_BYTES + KEYWORD_SLOT_BYTES)
        + nodes as u64 * size_of::<CaptureOperand>() as u64
        + nodes as u64 * (size_of::<ContractOperand>() + size_of::<FieldOperand>()) as u64
        + instruction_capacity as u64 * 4
        + instruction_capacity as u64 * size_of::<Option<u32>>() as u64
        + instruction_capacity.div_ceil(64) as u64 * 8
        + nodes as u64 * size_of::<ExceptionHandler>() as u64
        + nodes as u64 * NATIVE_ARGUMENT_BYTES;
    let base = session.allocate_persistent(base_bytes)?;
    let mut code = CodeUnit {
        instructions: Vec::new(),
        constants: Vec::new(),
        variables: Vec::new(),
        variable_registers: Vec::new(),
        native_arguments: Vec::new(),
        call_operands: Vec::new(),
        call_keywords: Vec::new(),
        cell_operands: Vec::new(),
        contract_operands: Vec::new(),
        field_operands: Vec::new(),
        handlers: Vec::new(),
        error_scope_operands: Vec::new(),
        source_lines: Vec::new(),
        statement_lines: Vec::new(),
        statement_starts: Vec::new(),
        live_registers: Vec::new(),
        live_words: 0,
        register_count: 0,
        iterator_count: 0,
        error_count: 0,
    };
    if code
        .instructions
        .try_reserve_exact(instruction_capacity)
        .is_err()
        || code.constants.try_reserve_exact(nodes).is_err()
        || code.variables.try_reserve_exact(nodes).is_err()
        || code.variable_registers.try_reserve_exact(nodes).is_err()
        || code.native_arguments.try_reserve_exact(nodes).is_err()
        || code.call_operands.try_reserve_exact(nodes).is_err()
        || code.call_keywords.try_reserve_exact(nodes).is_err()
        || code.cell_operands.try_reserve_exact(nodes).is_err()
        || code.contract_operands.try_reserve_exact(nodes).is_err()
        || code.field_operands.try_reserve_exact(nodes).is_err()
        || code.handlers.try_reserve_exact(nodes).is_err()
        || code.error_scope_operands.try_reserve_exact(nodes).is_err()
        || code
            .source_lines
            .try_reserve_exact(instruction_capacity)
            .is_err()
        || code
            .statement_lines
            .try_reserve_exact(instruction_capacity)
            .is_err()
        || code
            .statement_starts
            .try_reserve_exact(instruction_capacity.div_ceil(64))
            .is_err()
    {
        session.meter.release_scratch(base);
        return Err(Error::internal("code buffer allocation failed"));
    }
    for _ in 0..instruction_capacity.div_ceil(64) {
        if let Err(error) = session.work(1) {
            session.meter.release_scratch(base);
            return Err(error);
        }
        code.statement_starts.push(0);
    }
    let actual = CODE_OVERHEAD_BYTES
        + code.instructions.capacity() as u64 * INSTRUCTION_BYTES
        + code.constants.capacity() as u64 * CONSTANT_SLOT_BYTES
        + code.variables.capacity() as u64 * VARIABLE_SLOT_BYTES
        + code.variable_registers.capacity() as u64 * VARIABLE_REGISTER_BYTES
        + code.native_arguments.capacity() as u64 * NATIVE_ARGUMENT_BYTES
        + code.call_operands.capacity() as u64 * CALL_OPERAND_BYTES
        + code.call_keywords.capacity() as u64 * KEYWORD_SLOT_BYTES
        + code.cell_operands.capacity() as u64 * size_of::<CaptureOperand>() as u64
        + code.contract_operands.capacity() as u64 * size_of::<ContractOperand>() as u64
        + code.field_operands.capacity() as u64 * size_of::<FieldOperand>() as u64
        + code.handlers.capacity() as u64 * size_of::<ExceptionHandler>() as u64
        + code.error_scope_operands.capacity() as u64 * NATIVE_ARGUMENT_BYTES
        + code.source_lines.capacity() as u64 * 4
        + code.statement_lines.capacity() as u64 * size_of::<Option<u32>>() as u64
        + code.statement_starts.capacity() as u64 * 8;
    let mut receipts = vec![base];
    if actual > base_bytes {
        match session.allocate_persistent(actual - base_bytes) {
            Ok(extra) => receipts.push(extra),
            Err(error) => {
                for receipt in receipts {
                    session.meter.release_scratch(receipt);
                }
                return Err(error);
            }
        }
    }
    Ok((code, receipts))
}

fn compile_inner(source: &str, session: &mut CompileSession<'_>) -> Result<CompiledProgram, Error> {
    let tokens = lex(source, session).map_err(|error| session.locate_error(source, error))?;
    let mut parser = Parser {
        source,
        tokens: &tokens,
        position: 0,
        depth: 0,
        loop_depth: 0,
        function_depth: 0,
        nodes: 0,
        session,
        syntax: Syntax::default(),
        embedded: Vec::new(),
        defer_bodies: false,
        stop_at_in: false,
    };
    let token = parser.token();
    parser.session.note_error_position(token.line, token.start);
    let ParsedModule {
        syntax,
        statements,
        nodes,
        compound,
    } = match parser.parse() {
        Ok(parsed) => parsed,
        Err(error) => return Err(parser.session.locate_error(source, error)),
    };
    let (code, receipts) =
        reserve_code(nodes, session).map_err(|error| session.locate_error(source, error))?;
    let mut generator = CodeGenerator {
        session,
        syntax: &syntax,
        code,
        receipts,
        loops: Vec::new(),
        comprehension_scopes: Vec::new(),
        globals: Some(Vec::new()),
        outer_scopes: Vec::new(),
        global_declarations: Vec::new(),
        nonlocal_declarations: Vec::new(),
        captures: Vec::new(),
        labels: Vec::new(),
        capture_labels: Vec::new(),
        in_function: false,
        current_line: 0,
        current_statement_line: None,
        statement_pending: false,
        error_scopes: Vec::new(),
    };
    let generated: Result<(), Error> = (|| {
        generator.predeclare_declarations(&statements)?;
        generator.predeclare_root_globals(&statements)?;
        generator.validate_declaration_order(&statements, &[])?;
        generator.predeclare_statements(&statements)?;
        generator.statements(&statements)?;
        generator.emit_synthetic(Instruction::Stop)?;
        let receipt = compute_liveness(&mut generator.code, generator.session)?;
        generator.receipts.push(receipt);
        let metadata_bytes = generator.session.metadata.storage_bytes();
        if metadata_bytes != 0 {
            let receipt = generator.session.allocate_persistent(metadata_bytes)?;
            generator.receipts.push(receipt);
        }
        Ok(())
    })();
    if let Err(error) = generated {
        if error.kind == ErrorKind::SyntaxError && generator.current_line != 0 {
            generator.session.error_line = generator.current_line;
            generator.session.error_offset = None;
        }
        let error = generator.session.locate_error(source, error);
        for value in generator.code.constants.drain(..) {
            generator.session.meter.release_value(value)?;
        }
        for function in &mut generator.session.functions {
            for value in function.code.constants.drain(..) {
                generator.session.meter.release_value(value)?;
            }
        }
        for receipt in generator.receipts.drain(..) {
            generator.session.meter.release_scratch(receipt);
        }
        for receipt in generator.session.diagnostic_receipts.drain(..) {
            generator.session.meter.release_scratch(receipt);
        }
        generator.session.release_temporary();
        return Err(error);
    }
    generator.session.release_temporary();
    generator
        .receipts
        .append(&mut generator.session.diagnostic_receipts);
    Ok(CompiledProgram {
        identity: generator.session.identity,
        metadata: std::mem::take(&mut generator.session.metadata),
        compound,
        code: generator.code,
        functions: std::mem::take(&mut generator.session.functions),
        diagnostic_names: std::mem::take(&mut generator.session.diagnostic_names),
        receipts: generator.receipts,
        history: MeteredVec::default(),
        compile_work: generator.session.work_used,
        constant_unit: 0,
    })
}

impl Meter<'_> {
    pub fn compile_module(
        &mut self,
        source: &str,
        metadata: crate::module::ModuleMetadata,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        let owner = self.current_account();
        let persistent_route = self.route.clone();
        let mut meter = self.reborrow();
        let identity = meter.next_code_identity();
        let mut session = CompileSession::nested(
            meter,
            owner,
            identity,
            limits,
            source.len(),
            persistent_route,
        )?;
        session.set_metadata(metadata);
        match compile_inner(source, &mut session) {
            Ok(program) => Ok(program),
            Err(error) => {
                session.release_temporary();
                Err(error)
            }
        }
    }

    pub fn compile_nested(
        &mut self,
        source: &str,
        limits: CompileLimits,
        resource_limits: ResourceLimits,
    ) -> Result<(AccountId, CompiledProgram), Error> {
        self.compile_nested_with_metadata(
            source,
            ModuleMetadata::default(),
            limits,
            resource_limits,
        )
    }

    pub fn compile_nested_with_metadata(
        &mut self,
        source: &str,
        metadata: ModuleMetadata,
        limits: CompileLimits,
        resource_limits: ResourceLimits,
    ) -> Result<(AccountId, CompiledProgram), Error> {
        let owner = self.current_account();
        let (child, persistent_route) = self.create_nested_target(resource_limits)?;
        let mut meter = self.reborrow();
        let identity = meter.next_code_identity();
        let mut session = match CompileSession::nested(
            meter,
            owner,
            identity,
            limits,
            source.len(),
            persistent_route,
        ) {
            Ok(session) => session,
            Err(error) => {
                self.retire_nested_target(child)?;
                return Err(error);
            }
        };
        session.set_metadata(metadata);
        match compile_inner(source, &mut session) {
            Ok(program) => Ok((child, program)),
            Err(error) => {
                session.release_temporary();
                drop(session);
                self.retire_nested_target(child)?;
                Err(error)
            }
        }
    }
    pub fn compile_exec(
        &mut self,
        target: crate::heap::Handle,
        source: &str,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        let owner = self.current_account();
        let persistent_route = self.vm_operation_route(target)?;
        let mut meter = self.reborrow();
        let identity = meter.next_code_identity();
        let mut session = CompileSession::nested(
            meter,
            owner,
            identity,
            limits,
            source.len(),
            persistent_route,
        )?;
        session.exec_mode = true;
        match compile_inner(source, &mut session) {
            Ok(program) => Ok(program),
            Err(error) => {
                session.release_temporary();
                Err(error)
            }
        }
    }
}

impl Kernel {
    pub fn analyze(
        &mut self,
        account: AccountId,
        source: &str,
        limits: CompileLimits,
    ) -> Result<LexOutput, Error> {
        let route: AccountRoute = self.route(&[account])?;
        let mut meter = self.meter(route);
        let identity = meter.next_code_identity();
        let mut session = CompileSession::new(meter, account, identity, limits, source.len())?;
        let result = lex_analysis(source, &mut session);
        session.release_temporary();
        result
    }

    pub fn analyze_input(
        &mut self,
        account: AccountId,
        source: &str,
        limits: CompileLimits,
    ) -> Result<InputAnalysis, Error> {
        let analysis = self.analyze(account, source, limits)?;
        if analysis.diagnostics.iter().any(|item| {
            matches!(
                item.kind,
                LexDiagnosticKind::TokenError | LexDiagnosticKind::IndentError
            )
        }) {
            return Ok(InputAnalysis::invalid());
        }
        if analysis
            .diagnostics
            .iter()
            .any(|item| item.kind == LexDiagnosticKind::IncompleteLiteral)
        {
            return Ok(InputAnalysis::continuing(InputContinuation::Literal));
        }
        let significant = |token: &&Token| {
            token.kind.is_parser()
                && !matches!(
                    token.kind,
                    TokenKind::Newline | TokenKind::Indent | TokenKind::Dedent | TokenKind::End
                )
        };
        let first = analysis.tokens.iter().find(significant).copied();
        let Some(first) = first else {
            return Ok(InputAnalysis::complete(false));
        };
        let first_text = &source[first.start..first.end];
        let terminal_blank = source.bytes().any(|byte| matches!(byte, b'\r' | b'\n'))
            && source
                .rsplit(['\r', '\n'])
                .next()
                .is_some_and(|line| line.trim().is_empty());
        let mut delimiters = Vec::new();
        let mut expression = !matches!(
            first_text,
            "import"
                | "from"
                | "return"
                | "raise"
                | "pass"
                | "break"
                | "continue"
                | "global"
                | "nonlocal"
                | "def"
                | "schema"
                | "class"
                | "if"
                | "elif"
                | "else"
                | "while"
                | "for"
                | "try"
                | "except"
                | "finally"
        ) && first.kind != TokenKind::At;
        for token in analysis.tokens.iter().filter(significant) {
            let expected = match token.kind {
                TokenKind::LeftParen => Some(TokenKind::RightParen),
                TokenKind::LeftBracket => Some(TokenKind::RightBracket),
                TokenKind::LeftBrace => Some(TokenKind::RightBrace),
                _ => None,
            };
            if let Some(expected) = expected {
                delimiters.push(expected);
                continue;
            }
            if matches!(
                token.kind,
                TokenKind::RightParen | TokenKind::RightBracket | TokenKind::RightBrace
            ) && delimiters.pop() != Some(token.kind)
            {
                return Ok(InputAnalysis::invalid());
            }
            if delimiters.is_empty()
                && matches!(
                    token.kind,
                    TokenKind::Equal
                        | TokenKind::PlusEqual
                        | TokenKind::MinusEqual
                        | TokenKind::StarEqual
                        | TokenKind::DoubleStarEqual
                        | TokenKind::DoubleSlashEqual
                        | TokenKind::SlashEqual
                        | TokenKind::PercentEqual
                        | TokenKind::Semicolon
                )
            {
                expression = false;
            }
        }
        if !delimiters.is_empty() {
            return Ok(InputAnalysis::continuing(InputContinuation::Delimiter));
        }
        match self.compile_root(account, source, limits) {
            Err(error) if error.kind == ErrorKind::SyntaxError => {
                if !terminal_blank {
                    let continuation = match error.syntax_continuation() {
                        Some(SyntaxContinuation::BlockHeader) => {
                            Some(InputContinuation::BlockHeader)
                        }
                        Some(SyntaxContinuation::OpenBlock) => Some(InputContinuation::OpenBlock),
                        Some(SyntaxContinuation::Decorator) => Some(InputContinuation::Decorator),
                        None => None,
                    };
                    if let Some(continuation) = continuation {
                        return Ok(InputAnalysis::continuing(continuation));
                    }
                }
                Ok(InputAnalysis::invalid())
            }
            Err(error) => Err(error),
            Ok(program) => {
                let compound = program.compound;
                let mut indentation = 0_usize;
                let mut final_indentation = 0;
                for token in &analysis.tokens {
                    match token.kind {
                        TokenKind::Indent => indentation += 1,
                        TokenKind::Dedent => indentation -= 1,
                        TokenKind::Newline | TokenKind::End => {}
                        _ if token.kind.is_parser() => final_indentation = indentation,
                        _ => {}
                    }
                }
                let route = self.route(&[account])?;
                program.dispose(&mut self.meter(route))?;
                if compound && !terminal_blank && final_indentation != 0 {
                    return Ok(InputAnalysis::continuing(InputContinuation::OpenBlock));
                }
                Ok(InputAnalysis::complete(expression))
            }
        }
    }

    pub fn compile_root(
        &mut self,
        account: AccountId,
        source: &str,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        self.compile_root_with_metadata(account, source, ModuleMetadata::default(), limits)
    }

    pub fn compile_root_with_metadata(
        &mut self,
        account: AccountId,
        source: &str,
        metadata: ModuleMetadata,
        limits: CompileLimits,
    ) -> Result<CompiledProgram, Error> {
        let route: AccountRoute = self.route(&[account])?;
        let mut meter = self.meter(route);
        let identity = meter.next_code_identity();
        let mut session = CompileSession::new(meter, account, identity, limits, source.len())?;
        session.set_metadata(metadata);
        match compile_inner(source, &mut session) {
            Ok(program) => Ok(program),
            Err(error) => {
                session.release_temporary();
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod liveness_tests {
    use super::*;
    use crate::accounting::ResourceLimits;
    use crate::value::Value;

    fn measured_work(register_count: u32, operands: usize) -> u64 {
        let mut kernel = Kernel::new(ResourceLimits::default());
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let meter = kernel.meter(route);
        let mut session =
            CompileSession::new(meter, root, CodeIdentity(0), CompileLimits::default(), 0).unwrap();
        let mut code = CodeUnit {
            instructions: vec![
                Instruction::BuildSequence {
                    dst: 0,
                    kind: crate::value::SequenceKind::List,
                    elements_start: 0,
                    elements_len: operands as u32,
                },
                Instruction::LoadConst {
                    dst: 1,
                    constant: 0,
                },
                Instruction::Stop,
            ],
            constants: vec![Value::None],
            variables: Vec::new(),
            variable_registers: Vec::new(),
            native_arguments: vec![0; operands],
            call_operands: Vec::new(),
            call_keywords: Vec::new(),
            cell_operands: Vec::new(),
            contract_operands: Vec::new(),
            field_operands: Vec::new(),
            handlers: Vec::new(),
            error_scope_operands: Vec::new(),
            source_lines: vec![0; 3],
            statement_lines: vec![None; 3],
            statement_starts: vec![0; 1],
            live_registers: Vec::new(),
            live_words: 0,
            register_count,
            iterator_count: 0,
            error_count: 0,
        };
        let receipt = compute_liveness(&mut code, &mut session).unwrap();
        let work = session.work_used();
        session.meter.release_scratch(receipt);
        session.release_temporary();
        assert_eq!(session.meter.live_heap_bytes(root).unwrap(), 0);
        work
    }

    #[test]
    fn bitmap_initialization_merges_and_operand_reads_have_exact_costs() {
        assert_eq!(measured_work(2, 4), 34);
        assert_eq!(measured_work(130, 4), 74);
    }

    #[test]
    fn via_factory_uses_value_capture_and_no_runtime_contracts() {
        let mut kernel = Kernel::default();
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "schema Box via make_box:\n    value: int = 1\nprint(make_box().value)\n",
                CompileLimits::default(),
            )
            .unwrap();
        let make = program
            .code
            .instructions
            .iter()
            .find_map(|instruction| match instruction {
                Instruction::MakeFunction {
                    captures_start,
                    contracts_start,
                    contracts_len,
                    ..
                } => Some((*captures_start, *contracts_start, *contracts_len)),
                _ => None,
            })
            .unwrap();
        assert!(matches!(
            program.code.cell_operands[make.0 as usize],
            CaptureOperand::Value(_)
        ));
        assert_eq!(make.2, 2);
        assert!(
            program.code.contract_operands[make.1 as usize..(make.1 + make.2) as usize]
                .iter()
                .all(|contract| contract.kind == ContractOperandKind::Omitted)
        );
        let factory = program.function_definition(0).unwrap();
        assert_eq!(factory.required, 0);
        assert!(factory.parameter_labels.iter().all(Option::is_none));
        assert_eq!(factory.return_label, None);
        assert_eq!(factory.captures, [String::new()]);
        assert!(factory.code.statement_lines.iter().all(Option::is_none));
        assert!(factory.code.statement_starts.iter().all(|word| *word == 0));
        let required = program.compile_work();
        let route = kernel.route(&[root]).unwrap();
        program.dispose(&mut kernel.meter(route)).unwrap();
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);

        let source = "schema Box via make_box:\n    value: int = 1\nprint(make_box().value)\n";
        let error = kernel
            .compile_root(
                root,
                source,
                CompileLimits {
                    max_compile_work: required - 1,
                    ..CompileLimits::default()
                },
            )
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::CompileResourceExhausted);
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
        let program = kernel
            .compile_root(
                root,
                source,
                CompileLimits {
                    max_compile_work: required,
                    ..CompileLimits::default()
                },
            )
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        program.dispose(&mut kernel.meter(route)).unwrap();
        assert_eq!(kernel.account(root).unwrap().live_heap_bytes(), 0);
    }
}
