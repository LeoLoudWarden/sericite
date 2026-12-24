use super::*;

pub(super) struct GeneratedExpression {
    pub(super) register: u32,
    pub(super) terminal_call: Option<usize>,
}

#[derive(Clone, Copy)]
enum ListItem {
    Expression(ExpressionId),
    None,
}

struct ListFrame {
    node: ExpressionId,
    items: Vec<ListItem>,
    index: usize,
    registers: Vec<u32>,
    native_slots: bool,
    label: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CallKind {
    Call,
    Print,
}

struct CallFrame {
    node: ExpressionId,
    kind: CallKind,
    label: Option<u32>,
    target: Option<u32>,
    index: usize,
    operands: Vec<CallOperand>,
}

struct NativeFrame {
    node: ExpressionId,
    function: NativeFunction,
    label: Option<u32>,
    expanded: bool,
    index: usize,
    evaluated: Vec<u32>,
    operands: Vec<CallOperand>,
}

struct FStringFrame {
    parts: FStringPartsId,
    index: usize,
    output: Option<u32>,
    raw_text: bool,
    pending: Option<u32>,
    spec: bool,
}

struct ComprehensionFrame {
    node: ExpressionId,
    result: u32,
    first_source: u32,
    clause: usize,
    loops: Vec<ComprehensionLoop>,
    current: Option<ComprehensionLoop>,
}

enum Task {
    Visit(ExpressionId),
    VisitTerminal(ExpressionId),
    TerminalCall,
    ResultElseLeft {
        fallback: ExpressionId,
        dst: u32,
        terminal: bool,
    },
    ResultElseFallback {
        dst: u32,
        call: usize,
    },
    List(ListFrame),
    ListValue(ListFrame),
    CallTarget(CallFrame),
    CallArguments(CallFrame),
    CallArgument(CallFrame),
    NativeArguments(NativeFrame),
    NativeArgument(NativeFrame),
    BooleanLeft {
        right: ExpressionId,
        is_or: bool,
    },
    BooleanRight {
        dst: u32,
        jump: usize,
    },
    ConditionalCondition {
        value: ExpressionId,
        fallback: ExpressionId,
    },
    ConditionalValue {
        dst: u32,
        false_jump: usize,
        fallback: ExpressionId,
    },
    ConditionalFallback {
        dst: u32,
        exit_jump: usize,
    },
    FStringStep,
    FStringValue,
    FStringSpec,
    ComprehensionFirst(ExpressionId),
    ComprehensionLoop(ComprehensionFrame),
    ComprehensionSource(ComprehensionFrame),
    ComprehensionConditions(ComprehensionFrame),
    ComprehensionCondition(ComprehensionFrame),
    ComprehensionBody(ComprehensionFrame),
    ComprehensionListBody(ComprehensionFrame),
    ComprehensionDictKey(ComprehensionFrame),
    ComprehensionDictValue(ComprehensionFrame, u32),
}

impl CodeGenerator<'_, '_, '_> {
    fn task(&mut self, tasks: &mut Vec<Task>, task: Task) -> Result<(), Error> {
        self.session.push_temporary(tasks, task)
    }

    fn value(&mut self, values: &mut Vec<u32>, value: u32) -> Result<(), Error> {
        self.session.push_temporary(values, value)
    }

    fn pop_value(values: &mut Vec<u32>) -> Result<u32, Error> {
        values
            .pop()
            .ok_or_else(|| Error::internal("codegen expression value stack is empty"))
    }

    fn list(
        &mut self,
        tasks: &mut Vec<Task>,
        node: ExpressionId,
        items: impl IntoIterator<Item = ListItem>,
        native_slots: bool,
        label: Option<u32>,
    ) -> Result<(), Error> {
        let mut owned = Vec::new();
        for item in items {
            self.session.push_temporary(&mut owned, item)?;
        }
        self.task(
            tasks,
            Task::List(ListFrame {
                node,
                items: owned,
                index: 0,
                registers: Vec::new(),
                native_slots,
                label,
            }),
        )
    }

    fn append_native_registers(&mut self, registers: &[u32]) -> Result<u32, Error> {
        let start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("native argument index overflow"))?;
        for register in registers.iter().copied() {
            self.session.work(1)?;
            self.code.native_arguments.push(register);
        }
        Ok(start)
    }

    fn finish_list(&mut self, frame: ListFrame) -> Result<u32, Error> {
        let registers = frame.registers;
        match self.syntax.expression(frame.node) {
            Expression::Not(_) => {
                let src = *registers
                    .first()
                    .ok_or_else(|| Error::internal("not operand is missing"))?;
                let dst = self.temporary()?;
                self.emit(Instruction::Not { dst, src })?;
                Ok(dst)
            }
            Expression::Len(_) => {
                let src = *registers
                    .first()
                    .ok_or_else(|| Error::internal("len operand is missing"))?;
                let dst = self.temporary()?;
                self.emit(Instruction::Len { dst, src })?;
                Ok(dst)
            }
            Expression::Negate(_) => {
                let src = *registers
                    .first()
                    .ok_or_else(|| Error::internal("negation operand is missing"))?;
                let dst = self.temporary()?;
                self.emit(Instruction::Negate { dst, src })?;
                Ok(dst)
            }
            Expression::Sequence { kind, elements } => {
                let start = self.append_native_registers(&registers)?;
                let len = u32::try_from(elements.len())
                    .map_err(|_| Error::internal("sequence element count overflow"))?;
                let dst = self.temporary()?;
                self.emit(Instruction::BuildSequence {
                    dst,
                    kind: *kind,
                    elements_start: start,
                    elements_len: len,
                })?;
                Ok(dst)
            }
            Expression::Dict { entries } => {
                let start = self.append_native_registers(&registers)?;
                let pairs = u32::try_from(entries.len())
                    .map_err(|_| Error::internal("dict entry count overflow"))?;
                let dst = self.temporary()?;
                self.emit(Instruction::BuildDict {
                    dst,
                    entries_start: start,
                    entries_len: pairs,
                })?;
                Ok(dst)
            }
            Expression::Index { .. } => {
                let target = *registers
                    .first()
                    .ok_or_else(|| Error::internal("index target is missing"))?;
                let index = *registers
                    .get(1)
                    .ok_or_else(|| Error::internal("index operand is missing"))?;
                let dst = self.temporary()?;
                self.emit(Instruction::GetIndex { dst, target, index })?;
                Ok(dst)
            }
            Expression::GetAttribute { name, .. } => {
                let target = *registers
                    .first()
                    .ok_or_else(|| Error::internal("attribute target is missing"))?;
                let attribute = self.call_keyword(name)?;
                let dst = self.temporary()?;
                self.emit(Instruction::GetAttribute {
                    dst,
                    target,
                    attribute,
                    diagnostic_label: frame.label,
                })?;
                Ok(dst)
            }
            Expression::Slice { .. } => {
                if registers.len() != 4 {
                    return Err(Error::internal("slice operand count is invalid"));
                }
                let dst = self.temporary()?;
                self.emit(Instruction::Slice {
                    dst,
                    target: registers[0],
                    start: registers[1],
                    stop: registers[2],
                    step: registers[3],
                })?;
                Ok(dst)
            }
            Expression::Contains { negated, .. } => {
                if registers.len() != 2 {
                    return Err(Error::internal("membership operand count is invalid"));
                }
                let dst = self.temporary()?;
                self.emit(Instruction::Contains {
                    dst,
                    item: registers[0],
                    container: registers[1],
                    negated: *negated,
                })?;
                Ok(dst)
            }
            Expression::Compare(_, _, op) => {
                if registers.len() != 2 {
                    return Err(Error::internal("comparison operand count is invalid"));
                }
                let dst = self.temporary()?;
                self.emit(Instruction::Compare {
                    dst,
                    left: registers[0],
                    right: registers[1],
                    op: *op,
                })?;
                Ok(dst)
            }
            Expression::Add(_, _) => self.finish_binary(registers, BinaryInstruction::Add),
            Expression::Subtract(_, _) => {
                self.finish_binary(registers, BinaryInstruction::Subtract)
            }
            Expression::Multiply(_, _) => {
                self.finish_binary(registers, BinaryInstruction::Multiply)
            }
            Expression::FloorDivide(_, _) => {
                self.finish_binary(registers, BinaryInstruction::FloorDivide)
            }
            Expression::Divide(_, _) => self.finish_binary(registers, BinaryInstruction::Divide),
            Expression::Modulo(_, _) => self.finish_binary(registers, BinaryInstruction::Modulo),
            Expression::Power(_, _) => self.finish_binary(registers, BinaryInstruction::Power),
            _ => Err(Error::internal("invalid expression list continuation")),
        }
    }

    fn finish_binary(
        &mut self,
        registers: Vec<u32>,
        instruction: BinaryInstruction,
    ) -> Result<u32, Error> {
        if registers.len() != 2 {
            return Err(Error::internal("binary operand count is invalid"));
        }
        let left = registers[0];
        let right = registers[1];
        let dst = self.temporary()?;
        match instruction {
            BinaryInstruction::Add => {
                self.emit(Instruction::Add { dst, left, right })?;
            }
            BinaryInstruction::Subtract => {
                self.emit(Instruction::Subtract { dst, left, right })?;
            }
            BinaryInstruction::Multiply => {
                self.emit(Instruction::Multiply { dst, left, right })?;
            }
            BinaryInstruction::FloorDivide => {
                self.emit(Instruction::FloorDivide { dst, left, right })?;
            }
            BinaryInstruction::Divide => {
                self.emit(Instruction::Divide { dst, left, right })?;
            }
            BinaryInstruction::Modulo => {
                self.emit(Instruction::Modulo { dst, left, right })?;
            }
            BinaryInstruction::Power => {
                self.emit(Instruction::Power { dst, left, right })?;
            }
        }
        Ok(dst)
    }

    fn native_function(name: &str) -> Result<NativeFunction, Error> {
        if let Some(function) = qualified_native_function(name) {
            return Ok(function);
        }
        match name {
            "input" => Ok(NativeFunction::Input),
            "VM" => Ok(NativeFunction::Vm),
            "VFS" => Ok(NativeFunction::Vfs),
            "read_file" => Ok(NativeFunction::ReadFile),
            "path_exists" => Ok(NativeFunction::PathExists),
            "write_file" => Ok(NativeFunction::WriteFile),
            "delete_file" => Ok(NativeFunction::DeleteFile),
            "make_dir" => Ok(NativeFunction::MakeDir),
            "list_dir" => Ok(NativeFunction::ListDir),
            "rename_file" => Ok(NativeFunction::RenameFile),
            "copy_file" => Ok(NativeFunction::CopyFile),
            "delete_dir" => Ok(NativeFunction::DeleteDir),
            "rename_dir" => Ok(NativeFunction::RenameDir),
            "copy_dir" => Ok(NativeFunction::CopyDir),
            "int" => Ok(NativeFunction::Int),
            "len" => Ok(NativeFunction::Len),
            "float" => Ok(NativeFunction::Float),
            "bool" => Ok(NativeFunction::Bool),
            "str" => Ok(NativeFunction::Str),
            "repr" => Ok(NativeFunction::Repr),
            "range" => Ok(NativeFunction::Range),
            "list" => Ok(NativeFunction::List),
            "tuple" => Ok(NativeFunction::Tuple),
            "dict" => Ok(NativeFunction::Dict),
            "record" => Ok(NativeFunction::Record),
            "wrap" => Ok(NativeFunction::Wrap),
            "unwrap" => Ok(NativeFunction::Unwrap),
            _ => Err(Error::name("unknown native function")),
        }
    }

    fn call_operand(&mut self, argument: &Argument, register: u32) -> Result<CallOperand, Error> {
        let kind = match &argument.kind {
            ArgumentKind::Keyword(name) => {
                let handle = self.parse_string_constant(&format!("\"{name}\""))?;
                let key = self.scalar(Value::String(handle))?;
                CallArgumentKind::Keyword {
                    name: self.call_keyword(name)?,
                    key,
                }
            }
            ArgumentKind::Positional => CallArgumentKind::Positional,
            ArgumentKind::ExpandSequence => CallArgumentKind::ExpandSequence,
            ArgumentKind::ExpandMapping => CallArgumentKind::ExpandMapping,
        };
        Ok(CallOperand { register, kind })
    }

    fn finish_native(&mut self, frame: NativeFrame) -> Result<u32, Error> {
        let Expression::NativeCall { arguments, .. } = self.syntax.expression(frame.node) else {
            return Err(Error::internal("native call continuation is invalid"));
        };
        if frame.expanded {
            let operands_start = u32::try_from(self.code.call_operands.len())
                .map_err(|_| Error::internal("call operand index overflow"))?;
            self.code.call_operands.extend(frame.operands);
            let operands_len = u32::try_from(arguments.len())
                .map_err(|_| Error::internal("native argument count overflow"))?;
            let dst = self.temporary()?;
            let continuation = self.ordinary_continuation(dst)?;
            self.emit(Instruction::ExpandedNativeCall {
                continuation,
                function: frame.function,
                operands_start,
                operands_len,
                diagnostic_label: frame.label,
            })?;
            return Ok(dst);
        }
        let (arguments_start, arguments_len, arguments_valid) =
            if frame.function == NativeFunction::Dict {
                let mut source = NATIVE_MISSING_ARGUMENT;
                let mut source_seen = false;
                let mut valid = true;
                let mut keyword_pairs = Vec::new();
                for (argument, value_register) in arguments.iter().zip(frame.evaluated) {
                    match &argument.kind {
                        ArgumentKind::Positional => {
                            if source_seen {
                                valid = false;
                            } else {
                                source_seen = true;
                                source = value_register;
                            }
                        }
                        ArgumentKind::Keyword(name) => {
                            let key = self.text_operand(name)?;
                            self.session.push_temporary(&mut keyword_pairs, key)?;
                            self.session
                                .push_temporary(&mut keyword_pairs, value_register)?;
                        }
                        ArgumentKind::ExpandSequence | ArgumentKind::ExpandMapping => {
                            return Err(Error::internal(
                                "expanded native call reached fixed-slot argument binding",
                            ));
                        }
                    }
                }
                let mut slots = Vec::new();
                self.session.push_temporary(&mut slots, source)?;
                for pair in keyword_pairs {
                    self.session.push_temporary(&mut slots, pair)?;
                }
                let start = self.append_native_registers(&slots)?;
                let len = u32::try_from(slots.len())
                    .map_err(|_| Error::internal("native argument count overflow"))?;
                (start, len, valid)
            } else {
                let (signature, empty_is_zero_slots) = native_function_signature(frame.function);
                let single_positional_slot =
                    native_single_positional_slot(frame.function, arguments.len(), 0);
                let slot_count = if empty_is_zero_slots && arguments.is_empty() {
                    0
                } else {
                    signature.len()
                };
                let mut slots = Vec::new();
                for _ in 0..slot_count {
                    self.session
                        .push_temporary(&mut slots, NATIVE_MISSING_ARGUMENT)?;
                }
                let mut valid = true;
                let mut next_positional = 0;
                for (register, argument) in frame.evaluated.into_iter().zip(arguments) {
                    let slot = match &argument.kind {
                        ArgumentKind::Positional => {
                            let slot = if next_positional == 0 {
                                single_positional_slot.unwrap_or(next_positional)
                            } else {
                                next_positional
                            };
                            next_positional += 1;
                            (slot < slot_count).then_some(slot)
                        }
                        ArgumentKind::Keyword(name) => {
                            let mut found = None;
                            for (index, candidate) in signature.iter().enumerate() {
                                self.session.work(1)?;
                                if candidate == name {
                                    found = Some(index);
                                }
                            }
                            found
                        }
                        ArgumentKind::ExpandSequence | ArgumentKind::ExpandMapping => {
                            return Err(Error::internal(
                                "expanded native call reached fixed-slot argument binding",
                            ));
                        }
                    };
                    let Some(slot) = slot else {
                        valid = false;
                        continue;
                    };
                    if slots[slot] != NATIVE_MISSING_ARGUMENT {
                        valid = false;
                    } else {
                        slots[slot] = register;
                    }
                }
                let start = self.append_native_registers(&slots)?;
                let len = u32::try_from(slot_count)
                    .map_err(|_| Error::internal("native argument count overflow"))?;
                (start, len, valid)
            };
        let dst = self.temporary()?;
        let continuation = self.ordinary_continuation(dst)?;
        self.emit(Instruction::NativeCall {
            continuation,
            function: frame.function,
            arguments_start,
            arguments_len,
            arguments_valid,
            diagnostic_label: frame.label,
        })?;
        Ok(dst)
    }

    fn finish_call(&mut self, frame: CallFrame) -> Result<u32, Error> {
        let arguments = match self.syntax.expression(frame.node) {
            Expression::Call { arguments, .. } | Expression::Print { arguments } => arguments,
            _ => return Err(Error::internal("call continuation is invalid")),
        };
        let start = u32::try_from(self.code.call_operands.len())
            .map_err(|_| Error::internal("call operand index overflow"))?;
        self.code.call_operands.extend(frame.operands);
        let len = u32::try_from(arguments.len())
            .map_err(|_| Error::internal("call argument count overflow"))?;
        let dst = self.temporary()?;
        let continuation = self.ordinary_continuation(dst)?;
        if frame.kind == CallKind::Print {
            self.emit(Instruction::Print {
                continuation,
                operands_start: start,
                operands_len: len,
            })?;
        } else {
            let target = frame
                .target
                .ok_or_else(|| Error::internal("call target register is missing"))?;
            self.emit(Instruction::Call {
                continuation,
                target,
                arguments_start: start,
                arguments_len: len,
                diagnostic_label: frame.label,
            })?;
        }
        Ok(dst)
    }

    fn start_comprehension_loop(
        &mut self,
        tasks: &mut Vec<Task>,
        mut frame: ComprehensionFrame,
        source: u32,
    ) -> Result<(), Error> {
        let (Expression::ListComprehension { clauses, .. }
        | Expression::DictComprehension { clauses, .. }) = self.syntax.expression(frame.node)
        else {
            return Err(Error::internal("comprehension continuation is invalid"));
        };
        let clause = clauses
            .get(frame.clause)
            .ok_or_else(|| Error::internal("comprehension clause is missing"))?;
        let iterator = self.code.iterator_count;
        self.code.iterator_count = self
            .code
            .iterator_count
            .checked_add(1)
            .ok_or_else(|| Error::internal("iterator index overflow"))?;
        self.emit(Instruction::IterReset { iterator })?;
        let start = self.current_target()?;
        let destination = match self.syntax.target(clause.target) {
            Target::Name(name) => match self.comprehension_variable(name)? {
                Some(register) => register,
                None => self.define_comprehension_variable(name)?,
            },
            Target::Tuple(_) => self.temporary()?,
        };
        let next = self.emit(Instruction::IterNext {
            iterator,
            source,
            continuation: CallContinuation {
                on_value: ValueRoute {
                    destination,
                    next: 0,
                },
                on_vacuum: VacuumAction::Branch { next: 0 },
            },
        })?;
        let item_target = self.current_target()?;
        self.patch_loop_value(next, item_target)?;
        if matches!(self.syntax.target(clause.target), Target::Tuple(_)) {
            self.bind_comprehension_target(clause.target, destination)?;
        }
        frame.current = Some(ComprehensionLoop {
            iterator,
            start,
            next,
            condition_jumps: Vec::new(),
        });
        self.task(tasks, Task::ComprehensionConditions(frame))
    }

    fn finish_comprehension(
        &mut self,
        values: &mut Vec<u32>,
        frame: ComprehensionFrame,
    ) -> Result<(), Error> {
        for context in frame.loops.iter().rev() {
            self.emit_synthetic(Instruction::Jump {
                target: context.start,
            })?;
            let normal_exit = self.current_target()?;
            self.patch_loop_no_value(context.next, normal_exit)?;
            for jump in context.condition_jumps.iter().copied() {
                self.patch_jump(jump, context.start)?;
            }
            self.emit_synthetic(Instruction::IterDrop {
                iterator: context.iterator,
            })?;
        }
        self.comprehension_scopes
            .pop()
            .ok_or_else(|| Error::internal("comprehension scope is missing"))?;
        self.value(values, frame.result)
    }

    fn codegen_expression_mode(
        &mut self,
        expression: ExpressionId,
        terminal: bool,
    ) -> Result<GeneratedExpression, Error> {
        let mut tasks = Vec::new();
        let mut values = Vec::new();
        let mut fstrings = Vec::new();
        let mut terminal_call = None;
        if terminal {
            self.task(&mut tasks, Task::VisitTerminal(expression))?;
        } else {
            self.task(&mut tasks, Task::Visit(expression))?;
        }
        while let Some(task) = tasks.pop() {
            match task {
                Task::VisitTerminal(id) => match self.syntax.expression(id) {
                    Expression::ResultElse { value, fallback } => {
                        let dst = self.temporary()?;
                        self.task(
                            &mut tasks,
                            Task::ResultElseLeft {
                                fallback: *fallback,
                                dst,
                                terminal: true,
                            },
                        )?;
                        self.task(&mut tasks, Task::Visit(*value))?;
                    }
                    Expression::Call { .. }
                    | Expression::NativeCall { .. }
                    | Expression::Print { .. } => {
                        self.task(&mut tasks, Task::TerminalCall)?;
                        self.task(&mut tasks, Task::Visit(id))?;
                    }
                    _ => {
                        return Err(Error::internal(
                            "terminal result-else expression is not a call chain",
                        ));
                    }
                },
                Task::Visit(id) => match self.syntax.expression(id) {
                    Expression::None => {
                        let value = self.scalar(Value::None)?;
                        self.value(&mut values, value)?;
                    }
                    Expression::Bool(value) => {
                        let value = self.scalar(Value::Bool(*value))?;
                        self.value(&mut values, value)?;
                    }
                    Expression::Integer(text) => {
                        let handle = self.parse_constant(text)?;
                        let constant = self.code.constants.len() as u32;
                        self.code.constants.push(Value::BigInt(handle));
                        let dst = self.temporary()?;
                        self.emit(Instruction::LoadConst { dst, constant })?;
                        self.value(&mut values, dst)?;
                    }
                    Expression::Float(text) => {
                        let bits = self.parse_float_constant(text)?;
                        let value = self.scalar(Value::Float(bits))?;
                        self.value(&mut values, value)?;
                    }
                    Expression::String(text) => {
                        let handle = self.parse_string_constant(text)?;
                        let constant = self.code.constants.len() as u32;
                        self.code.constants.push(Value::String(handle));
                        let dst = self.temporary()?;
                        self.emit(Instruction::LoadConst { dst, constant })?;
                        self.value(&mut values, dst)?;
                    }
                    Expression::Name(name) => {
                        let value = self.name(name)?;
                        self.value(&mut values, value)?;
                    }
                    Expression::Not(value) | Expression::Len(value) | Expression::Negate(value) => {
                        self.list(&mut tasks, id, [ListItem::Expression(*value)], false, None)?;
                    }
                    Expression::Sequence { elements, .. } => {
                        self.list(
                            &mut tasks,
                            id,
                            elements.iter().copied().map(ListItem::Expression),
                            true,
                            None,
                        )?;
                    }
                    Expression::Dict { entries } => {
                        self.list(
                            &mut tasks,
                            id,
                            entries.iter().flat_map(|(key, value)| {
                                [ListItem::Expression(*key), ListItem::Expression(*value)]
                            }),
                            true,
                            None,
                        )?;
                    }
                    Expression::Index { target, index } => {
                        self.list(
                            &mut tasks,
                            id,
                            [ListItem::Expression(*target), ListItem::Expression(*index)],
                            false,
                            None,
                        )?;
                    }
                    Expression::GetAttribute { target, .. } => {
                        let label = self.expression_label(*target)?;
                        self.list(
                            &mut tasks,
                            id,
                            [ListItem::Expression(*target)],
                            false,
                            label,
                        )?;
                    }
                    Expression::Slice {
                        target,
                        start,
                        stop,
                        step,
                    } => {
                        self.list(
                            &mut tasks,
                            id,
                            [
                                ListItem::Expression(*target),
                                start.map_or(ListItem::None, ListItem::Expression),
                                stop.map_or(ListItem::None, ListItem::Expression),
                                step.map_or(ListItem::None, ListItem::Expression),
                            ],
                            false,
                            None,
                        )?;
                    }
                    Expression::Contains {
                        item, container, ..
                    } => {
                        self.list(
                            &mut tasks,
                            id,
                            [
                                ListItem::Expression(*item),
                                ListItem::Expression(*container),
                            ],
                            false,
                            None,
                        )?;
                    }
                    Expression::Compare(left, right, _)
                    | Expression::Add(left, right)
                    | Expression::Subtract(left, right)
                    | Expression::Multiply(left, right)
                    | Expression::FloorDivide(left, right)
                    | Expression::Divide(left, right)
                    | Expression::Modulo(left, right)
                    | Expression::Power(left, right) => {
                        self.list(
                            &mut tasks,
                            id,
                            [ListItem::Expression(*left), ListItem::Expression(*right)],
                            false,
                            None,
                        )?;
                    }
                    Expression::And(left, right) | Expression::Or(left, right) => {
                        let is_or = matches!(self.syntax.expression(id), Expression::Or(_, _));
                        self.task(
                            &mut tasks,
                            Task::BooleanLeft {
                                right: *right,
                                is_or,
                            },
                        )?;
                        self.task(&mut tasks, Task::Visit(*left))?;
                    }
                    Expression::Conditional {
                        value,
                        condition,
                        fallback,
                    } => {
                        self.task(
                            &mut tasks,
                            Task::ConditionalCondition {
                                value: *value,
                                fallback: *fallback,
                            },
                        )?;
                        self.task(&mut tasks, Task::Visit(*condition))?;
                    }
                    Expression::ResultElse { value, fallback } => {
                        let dst = self.temporary()?;
                        self.task(
                            &mut tasks,
                            Task::ResultElseLeft {
                                fallback: *fallback,
                                dst,
                                terminal: false,
                            },
                        )?;
                        self.task(&mut tasks, Task::Visit(*value))?;
                    }
                    Expression::Call { target, .. } => {
                        let label = self.expression_label(*target)?;
                        self.task(
                            &mut tasks,
                            Task::CallTarget(CallFrame {
                                node: id,
                                kind: CallKind::Call,
                                label,
                                target: None,
                                index: 0,
                                operands: Vec::new(),
                            }),
                        )?;
                        self.task(&mut tasks, Task::Visit(*target))?;
                    }
                    Expression::Print { .. } => {
                        self.task(
                            &mut tasks,
                            Task::CallArguments(CallFrame {
                                node: id,
                                kind: CallKind::Print,
                                label: None,
                                target: None,
                                index: 0,
                                operands: Vec::new(),
                            }),
                        )?;
                    }
                    Expression::NativeCall { name, arguments } => {
                        let function = Self::native_function(name)?;
                        let expanded = arguments.iter().any(|argument| {
                            matches!(
                                &argument.kind,
                                ArgumentKind::ExpandSequence | ArgumentKind::ExpandMapping
                            )
                        });
                        let label =
                            if matches!(function, NativeFunction::Record | NativeFunction::Wrap)
                                && !expanded
                            {
                                match arguments.first() {
                                    Some(schema) => self.expression_label(schema.value)?,
                                    None => None,
                                }
                            } else {
                                None
                            };
                        self.task(
                            &mut tasks,
                            Task::NativeArguments(NativeFrame {
                                node: id,
                                function,
                                label,
                                expanded,
                                index: 0,
                                evaluated: Vec::new(),
                                operands: Vec::new(),
                            }),
                        )?;
                    }
                    Expression::FString(parts) => {
                        self.session.push_temporary(
                            &mut fstrings,
                            FStringFrame {
                                parts: *parts,
                                index: 0,
                                output: None,
                                raw_text: false,
                                pending: None,
                                spec: false,
                            },
                        )?;
                        self.task(&mut tasks, Task::FStringStep)?;
                    }
                    Expression::ListComprehension { clauses, .. }
                    | Expression::DictComprehension { clauses, .. } => {
                        let first = clauses
                            .first()
                            .ok_or_else(|| Error::internal("comprehension has no clauses"))?;
                        self.task(&mut tasks, Task::ComprehensionFirst(id))?;
                        self.task(&mut tasks, Task::Visit(first.iterable))?;
                    }
                },
                Task::TerminalCall => {
                    let call = self
                        .code
                        .instructions
                        .len()
                        .checked_sub(1)
                        .ok_or_else(|| Error::internal("terminal result call is missing"))?;
                    if terminal_call.replace(call).is_some() {
                        return Err(Error::internal(
                            "multiple terminal result calls were emitted",
                        ));
                    }
                    self.update_call_continuation(call, |continuation| {
                        continuation.on_vacuum = VacuumAction::Branch { next: 0 };
                    })?;
                }
                Task::ResultElseLeft {
                    fallback,
                    dst,
                    terminal,
                } => {
                    Self::pop_value(&mut values)?;
                    let call = self
                        .code
                        .instructions
                        .len()
                        .checked_sub(1)
                        .ok_or_else(|| Error::internal("result-else call is missing"))?;
                    let fallback_target = self.current_target()?;
                    self.update_call_continuation(call, |continuation| {
                        continuation.on_value.destination = dst;
                        continuation.on_value.next = 0;
                        continuation.on_vacuum = VacuumAction::Branch {
                            next: fallback_target,
                        };
                    })?;
                    self.task(&mut tasks, Task::ResultElseFallback { dst, call })?;
                    if terminal {
                        self.task(&mut tasks, Task::VisitTerminal(fallback))?;
                    } else {
                        self.task(&mut tasks, Task::Visit(fallback))?;
                    }
                }
                Task::ResultElseFallback { dst, call } => {
                    let fallback = Self::pop_value(&mut values)?;
                    self.emit(Instruction::Move { dst, src: fallback })?;
                    let exit = self.current_target()?;
                    self.update_call_continuation(call, |continuation| {
                        continuation.on_value.next = exit;
                    })?;
                    self.value(&mut values, dst)?;
                }
                Task::List(mut frame) => {
                    if frame.index == frame.items.len() {
                        let value = self.finish_list(frame)?;
                        self.value(&mut values, value)?;
                        continue;
                    }
                    let item = frame.items[frame.index];
                    match item {
                        ListItem::None => {
                            let value = self.scalar(Value::None)?;
                            self.session.push_temporary(&mut frame.registers, value)?;
                            frame.index += 1;
                            self.task(&mut tasks, Task::List(frame))?;
                        }
                        ListItem::Expression(expression) => {
                            self.task(&mut tasks, Task::ListValue(frame))?;
                            self.task(&mut tasks, Task::Visit(expression))?;
                        }
                    }
                }
                Task::ListValue(mut frame) => {
                    let value = Self::pop_value(&mut values)?;
                    if frame.native_slots {
                        self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
                    }
                    self.session.push_temporary(&mut frame.registers, value)?;
                    frame.index += 1;
                    self.task(&mut tasks, Task::List(frame))?;
                }
                Task::CallTarget(mut frame) => {
                    frame.target = Some(Self::pop_value(&mut values)?);
                    self.task(&mut tasks, Task::CallArguments(frame))?;
                }
                Task::CallArguments(frame) => {
                    let arguments = match self.syntax.expression(frame.node) {
                        Expression::Call { arguments, .. } | Expression::Print { arguments } => {
                            arguments
                        }
                        _ => return Err(Error::internal("call argument continuation is invalid")),
                    };
                    if frame.index == arguments.len() {
                        let value = self.finish_call(frame)?;
                        self.value(&mut values, value)?;
                    } else {
                        let argument = arguments[frame.index].value;
                        self.task(&mut tasks, Task::CallArgument(frame))?;
                        self.task(&mut tasks, Task::Visit(argument))?;
                    }
                }
                Task::CallArgument(mut frame) => {
                    let register = Self::pop_value(&mut values)?;
                    let arguments = match self.syntax.expression(frame.node) {
                        Expression::Call { arguments, .. } | Expression::Print { arguments } => {
                            arguments
                        }
                        _ => return Err(Error::internal("call argument continuation is invalid")),
                    };
                    let argument = arguments
                        .get(frame.index)
                        .ok_or_else(|| Error::internal("call argument is missing"))?;
                    let operand = self.call_operand(argument, register)?;
                    self.session.allocate_temporary(CALL_OPERAND_BYTES)?;
                    self.session.push_temporary(&mut frame.operands, operand)?;
                    frame.index += 1;
                    self.task(&mut tasks, Task::CallArguments(frame))?;
                }
                Task::NativeArguments(frame) => {
                    let Expression::NativeCall { arguments, .. } =
                        self.syntax.expression(frame.node)
                    else {
                        return Err(Error::internal("native argument continuation is invalid"));
                    };
                    if frame.index == arguments.len() {
                        let value = self.finish_native(frame)?;
                        self.value(&mut values, value)?;
                    } else {
                        let argument = arguments[frame.index].value;
                        self.task(&mut tasks, Task::NativeArgument(frame))?;
                        self.task(&mut tasks, Task::Visit(argument))?;
                    }
                }
                Task::NativeArgument(mut frame) => {
                    let value = Self::pop_value(&mut values)?;
                    if frame.expanded {
                        let Expression::NativeCall { arguments, .. } =
                            self.syntax.expression(frame.node)
                        else {
                            return Err(Error::internal("native argument continuation is invalid"));
                        };
                        let argument = arguments
                            .get(frame.index)
                            .ok_or_else(|| Error::internal("native argument is missing"))?;
                        let operand = self.call_operand(argument, value)?;
                        self.session.allocate_temporary(CALL_OPERAND_BYTES)?;
                        self.session.push_temporary(&mut frame.operands, operand)?;
                    } else {
                        self.session.push_temporary(&mut frame.evaluated, value)?;
                        self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
                    }
                    frame.index += 1;
                    self.task(&mut tasks, Task::NativeArguments(frame))?;
                }
                Task::BooleanLeft { right, is_or } => {
                    let left = Self::pop_value(&mut values)?;
                    let dst = self.temporary()?;
                    self.emit(Instruction::Move { dst, src: left })?;
                    let jump = if is_or {
                        self.emit(Instruction::JumpIfTrue {
                            src: dst,
                            target: 0,
                        })?
                    } else {
                        self.emit(Instruction::JumpIfFalse {
                            src: dst,
                            target: 0,
                        })?
                    };
                    self.task(&mut tasks, Task::BooleanRight { dst, jump })?;
                    self.task(&mut tasks, Task::Visit(right))?;
                }
                Task::BooleanRight { dst, jump } => {
                    let right = Self::pop_value(&mut values)?;
                    self.emit(Instruction::Move { dst, src: right })?;
                    let target = self.current_target()?;
                    self.patch_jump(jump, target)?;
                    self.value(&mut values, dst)?;
                }
                Task::ConditionalCondition { value, fallback } => {
                    let condition = Self::pop_value(&mut values)?;
                    let dst = self.temporary()?;
                    let false_jump = self.emit(Instruction::JumpIfFalse {
                        src: condition,
                        target: 0,
                    })?;
                    self.task(
                        &mut tasks,
                        Task::ConditionalValue {
                            dst,
                            false_jump,
                            fallback,
                        },
                    )?;
                    self.task(&mut tasks, Task::Visit(value))?;
                }
                Task::ConditionalValue {
                    dst,
                    false_jump,
                    fallback,
                } => {
                    let value = Self::pop_value(&mut values)?;
                    self.emit(Instruction::Move { dst, src: value })?;
                    let exit_jump = self.emit(Instruction::Jump { target: 0 })?;
                    let fallback_target = self.current_target()?;
                    self.patch_jump(false_jump, fallback_target)?;
                    self.task(&mut tasks, Task::ConditionalFallback { dst, exit_jump })?;
                    self.task(&mut tasks, Task::Visit(fallback))?;
                }
                Task::ConditionalFallback { dst, exit_jump } => {
                    let fallback = Self::pop_value(&mut values)?;
                    self.emit(Instruction::Move { dst, src: fallback })?;
                    let exit_target = self.current_target()?;
                    self.patch_jump(exit_jump, exit_target)?;
                    self.value(&mut values, dst)?;
                }
                Task::FStringStep => {
                    let parts_id = fstrings
                        .last()
                        .ok_or_else(|| Error::internal("f-string codegen frame is missing"))?
                        .parts;
                    let parts = self.syntax.fstring_parts(parts_id);
                    let index = fstrings
                        .last()
                        .ok_or_else(|| Error::internal("f-string codegen frame is missing"))?
                        .index;
                    if index == parts.len() {
                        let frame = fstrings
                            .pop()
                            .ok_or_else(|| Error::internal("f-string codegen frame is missing"))?;
                        let output = match frame.output {
                            Some(output) => output,
                            None => {
                                let empty = self.raw_text_constant("")?;
                                self.scalar(Value::String(empty))?
                            }
                        };
                        if frame.spec {
                            self.value(&mut values, output)?;
                            self.task(&mut tasks, Task::FStringSpec)?;
                        } else {
                            self.value(&mut values, output)?;
                        }
                        continue;
                    }
                    match &parts[index] {
                        FStringPart::Text(text) => {
                            let frame = fstrings.last_mut().ok_or_else(|| {
                                Error::internal("f-string codegen frame is missing")
                            })?;
                            let handle = if frame.raw_text {
                                self.raw_text_constant(text)?
                            } else {
                                self.parse_string_inner(text.as_bytes(), 3)?
                            };
                            let value = self.scalar(Value::String(handle))?;
                            frame.output = Some(self.append_fstring_part(frame.output, value)?);
                            frame.index += 1;
                            self.task(&mut tasks, Task::FStringStep)?;
                        }
                        FStringPart::Expression(part) => {
                            let debug = if let Some(debug) = &part.debug {
                                self.session.allocate_temporary(debug.len() as u64)?;
                                Some(debug.clone())
                            } else {
                                None
                            };
                            let frame = fstrings.last_mut().ok_or_else(|| {
                                Error::internal("f-string codegen frame is missing")
                            })?;
                            if let Some(debug) = debug {
                                let handle = self.raw_text_constant(&debug)?;
                                let debug = self.scalar(Value::String(handle))?;
                                frame.output = Some(self.append_fstring_part(frame.output, debug)?);
                            }
                            self.task(&mut tasks, Task::FStringValue)?;
                            self.task(&mut tasks, Task::Visit(part.value))?;
                        }
                    }
                }
                Task::FStringValue => {
                    let value = Self::pop_value(&mut values)?;
                    let (spec, conversion) = {
                        let frame = fstrings
                            .last_mut()
                            .ok_or_else(|| Error::internal("f-string codegen frame is missing"))?;
                        let index = frame.index;
                        frame.pending = Some(value);
                        let FStringPart::Expression(part) =
                            &self.syntax.fstring_parts(frame.parts)[index]
                        else {
                            return Err(Error::internal("f-string expression part is missing"));
                        };
                        (part.spec, part.conversion)
                    };
                    if let Some(spec) = spec {
                        self.session.push_temporary(
                            &mut fstrings,
                            FStringFrame {
                                parts: spec,
                                index: 0,
                                output: None,
                                raw_text: true,
                                pending: None,
                                spec: true,
                            },
                        )?;
                        self.task(&mut tasks, Task::FStringStep)?;
                    } else {
                        let frame = fstrings
                            .last_mut()
                            .ok_or_else(|| Error::internal("f-string codegen frame is missing"))?;
                        let value = self.convert_value(value, conversion)?;
                        frame.output = Some(self.append_fstring_part(frame.output, value)?);
                        frame.pending = None;
                        frame.index += 1;
                        self.task(&mut tasks, Task::FStringStep)?;
                    }
                }
                Task::FStringSpec => {
                    let spec = Self::pop_value(&mut values)?;
                    let (value, conversion) = {
                        let frame = fstrings
                            .last()
                            .ok_or_else(|| Error::internal("f-string codegen frame is missing"))?;
                        let index = frame.index;
                        let value = frame
                            .pending
                            .ok_or_else(|| Error::internal("f-string value is missing"))?;
                        let FStringPart::Expression(part) =
                            &self.syntax.fstring_parts(frame.parts)[index]
                        else {
                            return Err(Error::internal("f-string expression part is missing"));
                        };
                        (value, part.conversion)
                    };
                    let value = if conversion == Conversion::Default {
                        value
                    } else {
                        self.convert_value(value, conversion)?
                    };
                    let value = self.format_value(value, spec)?;
                    let frame = fstrings
                        .last_mut()
                        .ok_or_else(|| Error::internal("f-string codegen frame is missing"))?;
                    frame.output = Some(self.append_fstring_part(frame.output, value)?);
                    frame.pending = None;
                    frame.index += 1;
                    self.task(&mut tasks, Task::FStringStep)?;
                }
                Task::ComprehensionFirst(id) => {
                    let first_source = Self::pop_value(&mut values)?;
                    let result = self.temporary()?;
                    match self.syntax.expression(id) {
                        Expression::ListComprehension { .. } => {
                            self.emit(Instruction::BuildSequence {
                                dst: result,
                                kind: SequenceKind::List,
                                elements_start: 0,
                                elements_len: 0,
                            })?;
                        }
                        Expression::DictComprehension { .. } => {
                            self.emit(Instruction::BuildDict {
                                dst: result,
                                entries_start: 0,
                                entries_len: 0,
                            })?;
                        }
                        _ => return Err(Error::internal("comprehension continuation is invalid")),
                    }
                    self.session
                        .allocate_temporary(size_of::<ComprehensionScope>() as u64)?;
                    self.session.push_temporary(
                        &mut self.comprehension_scopes,
                        ComprehensionScope::default(),
                    )?;
                    self.task(
                        &mut tasks,
                        Task::ComprehensionLoop(ComprehensionFrame {
                            node: id,
                            result,
                            first_source,
                            clause: 0,
                            loops: Vec::new(),
                            current: None,
                        }),
                    )?;
                }
                Task::ComprehensionLoop(frame) => {
                    if frame.clause == 0 {
                        let source = frame.first_source;
                        self.start_comprehension_loop(&mut tasks, frame, source)?;
                    } else {
                        let (Expression::ListComprehension { clauses, .. }
                        | Expression::DictComprehension { clauses, .. }) =
                            self.syntax.expression(frame.node)
                        else {
                            return Err(Error::internal("comprehension continuation is invalid"));
                        };
                        let iterable = clauses
                            .get(frame.clause)
                            .ok_or_else(|| Error::internal("comprehension clause is missing"))?
                            .iterable;
                        self.task(&mut tasks, Task::ComprehensionSource(frame))?;
                        self.task(&mut tasks, Task::Visit(iterable))?;
                    }
                }
                Task::ComprehensionSource(frame) => {
                    let source = Self::pop_value(&mut values)?;
                    self.start_comprehension_loop(&mut tasks, frame, source)?;
                }
                Task::ComprehensionConditions(frame) => {
                    let (Expression::ListComprehension { clauses, .. }
                    | Expression::DictComprehension { clauses, .. }) =
                        self.syntax.expression(frame.node)
                    else {
                        return Err(Error::internal("comprehension continuation is invalid"));
                    };
                    let clause = clauses
                        .get(frame.clause)
                        .ok_or_else(|| Error::internal("comprehension clause is missing"))?;
                    let condition_count = frame
                        .current
                        .as_ref()
                        .ok_or_else(|| Error::internal("comprehension loop is missing"))?
                        .condition_jumps
                        .len();
                    if condition_count < clause.conditions.len() {
                        let condition = clause.conditions[condition_count];
                        self.task(&mut tasks, Task::ComprehensionCondition(frame))?;
                        self.task(&mut tasks, Task::Visit(condition))?;
                    } else {
                        let mut frame = frame;
                        let current = frame
                            .current
                            .take()
                            .ok_or_else(|| Error::internal("comprehension loop is missing"))?;
                        self.session.push_temporary(&mut frame.loops, current)?;
                        frame.clause += 1;
                        if frame.clause < clauses.len() {
                            self.task(&mut tasks, Task::ComprehensionLoop(frame))?;
                        } else {
                            self.task(&mut tasks, Task::ComprehensionBody(frame))?;
                        }
                    }
                }
                Task::ComprehensionCondition(mut frame) => {
                    let source = Self::pop_value(&mut values)?;
                    self.session.allocate_temporary(4)?;
                    let current = frame
                        .current
                        .as_mut()
                        .ok_or_else(|| Error::internal("comprehension loop is missing"))?;
                    self.session
                        .reserve_temporary(&mut current.condition_jumps)?;
                    let jump = self.emit(Instruction::JumpIfFalse {
                        src: source,
                        target: 0,
                    })?;
                    current.condition_jumps.push(jump);
                    self.task(&mut tasks, Task::ComprehensionConditions(frame))?;
                }
                Task::ComprehensionBody(frame) => match self.syntax.expression(frame.node) {
                    Expression::ListComprehension { element, .. } => {
                        self.task(&mut tasks, Task::ComprehensionListBody(frame))?;
                        self.task(&mut tasks, Task::Visit(*element))?;
                    }
                    Expression::DictComprehension { key, .. } => {
                        self.task(&mut tasks, Task::ComprehensionDictKey(frame))?;
                        self.task(&mut tasks, Task::Visit(*key))?;
                    }
                    _ => return Err(Error::internal("comprehension body is invalid")),
                },
                Task::ComprehensionListBody(frame) => {
                    let value = Self::pop_value(&mut values)?;
                    self.emit(Instruction::ListAppend {
                        target: frame.result,
                        value,
                    })?;
                    self.finish_comprehension(&mut values, frame)?;
                }
                Task::ComprehensionDictKey(frame) => {
                    let key = Self::pop_value(&mut values)?;
                    let Expression::DictComprehension { value, .. } =
                        self.syntax.expression(frame.node)
                    else {
                        return Err(Error::internal("dict comprehension body is invalid"));
                    };
                    self.task(&mut tasks, Task::ComprehensionDictValue(frame, key))?;
                    self.task(&mut tasks, Task::Visit(*value))?;
                }
                Task::ComprehensionDictValue(frame, key) => {
                    let value = Self::pop_value(&mut values)?;
                    self.emit(Instruction::SetIndex {
                        target: frame.result,
                        index: key,
                        value,
                    })?;
                    self.finish_comprehension(&mut values, frame)?;
                }
            }
        }
        if values.len() != 1 || !fstrings.is_empty() {
            return Err(Error::internal(
                "expression codegen frames are inconsistent",
            ));
        }
        let register = Self::pop_value(&mut values)?;
        if terminal && terminal_call.is_none() {
            return Err(Error::internal("terminal result call was not emitted"));
        }
        Ok(GeneratedExpression {
            register,
            terminal_call,
        })
    }

    pub(super) fn codegen_expression(&mut self, expression: ExpressionId) -> Result<u32, Error> {
        Ok(self.codegen_expression_mode(expression, false)?.register)
    }

    pub(super) fn codegen_result_else(
        &mut self,
        expression: ExpressionId,
    ) -> Result<GeneratedExpression, Error> {
        self.codegen_expression_mode(expression, true)
    }
}

#[derive(Clone, Copy)]
enum BinaryInstruction {
    Add,
    Subtract,
    Multiply,
    FloorDivide,
    Divide,
    Modulo,
    Power,
}
