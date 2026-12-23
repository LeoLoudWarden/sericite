use super::*;

impl CodeGenerator<'_, '_, '_> {
    pub(super) fn set_label(&mut self, name: &str, label: Option<u32>) -> Result<(), Error> {
        if let Some(register) = self.code_variable(name)? {
            self.labels[register as usize] = label;
            return Ok(());
        }
        for (index, candidate) in self.captures.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                self.capture_labels[index] = label;
                break;
            }
        }
        Ok(())
    }

    pub(super) fn define_variable(&mut self, name: &str) -> Result<u32, Error> {
        let index = self.code.register_count;
        self.code.register_count = self
            .code
            .register_count
            .checked_add(1)
            .ok_or_else(|| Error::internal("register index overflow"))?;
        self.code.variables.push(name.to_owned());
        self.code.variable_registers.push(index);
        self.labels.push(None);
        if let Some(globals) = &mut self.globals {
            self.session
                .allocate_temporary(size_of::<(String, u32)>() as u64 + name.len() as u64)?;
            globals.push((name.to_owned(), index, self.labels[index as usize]));
        }
        let receipt = self.session.allocate_persistent(
            VARIABLE_SLOT_BYTES + VARIABLE_REGISTER_BYTES + name.len() as u64,
        )?;
        self.receipts.push(receipt);
        Ok(index)
    }

    pub(super) fn declare_variable(&mut self, name: &str) -> Result<(), Error> {
        if self.in_function && (self.declared_global(name) || self.declared_nonlocal(name)) {
            return Ok(());
        }
        if self.variable(name)?.is_none() {
            self.define_variable(name)?;
        }
        Ok(())
    }

    pub(super) fn comprehension_variable(&mut self, name: &str) -> Result<Option<u32>, Error> {
        let scope = self
            .comprehension_scopes
            .last()
            .ok_or_else(|| Error::internal("comprehension scope is missing"))?;
        for (candidate, register) in &scope.variables {
            self.session.work(1)?;
            if candidate == name {
                return Ok(Some(*register));
            }
        }
        Ok(None)
    }

    pub(super) fn define_comprehension_variable(&mut self, name: &str) -> Result<u32, Error> {
        let register = self.temporary()?;
        let name = self.session.copy_temporary_string(name)?;
        let scope = self
            .comprehension_scopes
            .last_mut()
            .ok_or_else(|| Error::internal("comprehension scope is missing"))?;
        self.session.reserve_temporary(&mut scope.variables)?;
        scope.variables.push((name, register));
        Ok(register)
    }

    pub(super) fn parse_constant(&mut self, text: &str) -> Result<Handle, Error> {
        let mut job = DecimalParseJob::new(text, self.session)?;
        loop {
            match job.step_with(self.session) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(handle)) => return Ok(handle),
                Err(error) => {
                    job.abort(self.session)?;
                    if error.kind == ErrorKind::ResourceExhausted
                        && error.resource == Some(ResourceKind::IntegerBits)
                    {
                        return Err(Error::compile_resource(
                            ResourceKind::IntegerBits,
                            "integer literal size limit exceeded",
                        ));
                    }
                    return Err(error);
                }
            }
        }
    }

    pub(super) fn parse_float_constant(&mut self, text: &str) -> Result<u64, Error> {
        let mut job = FloatParseJob::new(text, self.session)?;
        loop {
            match job.step_with(self.session) {
                Ok(Progress::Continue) => {}
                Ok(Progress::Done(bits)) => return Ok(bits),
                Err(error) => {
                    job.abort(self.session)?;
                    if error.kind == ErrorKind::ResourceExhausted {
                        return Err(Error::compile_resource(
                            error.resource.unwrap_or(ResourceKind::LiveHeapBytes),
                            "float literal resource limit exceeded",
                        ));
                    }
                    return Err(error);
                }
            }
        }
    }

    pub(super) fn addon_name_constant(&mut self, name: &str) -> Result<u32, Error> {
        self.session.work(1)?;
        let handle = self.session.allocate_string(name.len())?;
        for &byte in name.as_bytes() {
            self.session.work(1)?;
            self.session.string_mut(handle)?.bytes.push(byte);
        }
        self.session.string_mut(handle)?.codepoints = name.chars().count() as u64;
        self.session.work(1)?;
        let constant = self.code.constants.len() as u32;
        self.code.constants.push(Value::String(handle));
        Ok(constant)
    }

    pub(super) fn read_hex_escape(
        &mut self,
        inner: &[u8],
        position: &mut usize,
        digits: usize,
    ) -> Result<u32, Error> {
        let mut value = 0_u32;
        for _ in 0..digits {
            let byte = *inner
                .get(*position)
                .ok_or_else(|| Error::syntax("incomplete hexadecimal string escape"))?;
            let digit = (byte as char)
                .to_digit(16)
                .ok_or_else(|| Error::syntax("invalid hexadecimal string escape"))?;
            self.session.work(1)?;
            value = value * 16 + digit;
            *position += 1;
        }
        Ok(value)
    }

    pub(super) fn write_string_codepoint(
        &mut self,
        handle: Handle,
        codepoint: u32,
    ) -> Result<(), Error> {
        let character = char::from_u32(codepoint)
            .ok_or_else(|| Error::syntax("string escape is not a Unicode scalar value"))?;
        let mut encoded = [0_u8; 4];
        let text = character.encode_utf8(&mut encoded);
        self.session
            .string_mut(handle)?
            .bytes
            .extend_from_slice(text.as_bytes());
        Ok(())
    }

    pub(super) fn parse_string_constant(&mut self, text: &str) -> Result<Handle, Error> {
        let bytes = text.as_bytes();
        let quote = *bytes
            .first()
            .ok_or_else(|| Error::syntax("invalid string literal"))?;
        let delimiter = if bytes.len() >= 6
            && bytes.get(1) == Some(&quote)
            && bytes.get(2) == Some(&quote)
            && bytes.get(bytes.len() - 2) == Some(&quote)
            && bytes.get(bytes.len() - 3) == Some(&quote)
        {
            3
        } else {
            1
        };
        let inner = bytes
            .get(delimiter..bytes.len() - delimiter)
            .ok_or_else(|| Error::syntax("invalid string literal"))?;
        self.parse_string_inner(inner, delimiter)
    }

    pub(super) fn parse_string_inner(
        &mut self,
        inner: &[u8],
        delimiter: usize,
    ) -> Result<Handle, Error> {
        self.session.work(1)?;
        let handle = self.session.allocate_string(inner.len())?;
        let generated = (|| {
            let mut position = 0;
            let mut codepoints = 0_u64;
            while position < inner.len() {
                let mut already_written = false;
                let codepoint = if inner[position] == b'\\' {
                    self.session.work(1)?;
                    position += 1;
                    let escaped = *inner
                        .get(position)
                        .ok_or_else(|| Error::syntax("unterminated string escape"))?;
                    self.session.work(1)?;
                    position += 1;
                    match escaped {
                        b'\n' => None,
                        b'\r' => {
                            if inner.get(position) == Some(&b'\n') {
                                self.session.work(1)?;
                                position += 1;
                            }
                            None
                        }
                        b'a' => Some(0x07),
                        b'b' => Some(0x08),
                        b'f' => Some(0x0c),
                        b'v' => Some(0x0b),
                        b'n' => Some(0x0a),
                        b'r' => Some(0x0d),
                        b't' => Some(0x09),
                        b'\\' => Some(0x5c),
                        b'\'' => Some(0x27),
                        b'"' => Some(0x22),
                        b'x' => Some(self.read_hex_escape(inner, &mut position, 2)?),
                        b'u' => Some(self.read_hex_escape(inner, &mut position, 4)?),
                        b'U' => Some(self.read_hex_escape(inner, &mut position, 8)?),
                        b'0'..=b'7' => {
                            let mut value = u32::from(escaped - b'0');
                            let mut digits = 1;
                            while digits < 3
                                && let Some(byte @ b'0'..=b'7') = inner.get(position)
                            {
                                self.session.work(1)?;
                                value = value * 8 + u32::from(*byte - b'0');
                                position += 1;
                                digits += 1;
                            }
                            Some(value)
                        }
                        _ => return Err(Error::syntax("unsupported string escape")),
                    }
                } else if delimiter == 3 && matches!(inner[position], b'\r' | b'\n') {
                    let newline = inner[position];
                    self.session.work(1)?;
                    position += 1;
                    if newline == b'\r' && inner.get(position) == Some(&b'\n') {
                        self.session.work(1)?;
                        position += 1;
                    }
                    Some(0x0a)
                } else {
                    let (codepoint, width) = decode_codepoint(inner, position)
                        .ok_or_else(|| Error::syntax("invalid UTF-8 in string literal"))?;
                    self.session.work(width as u64)?;
                    self.session
                        .string_mut(handle)?
                        .bytes
                        .extend_from_slice(&inner[position..position + width]);
                    position += width;
                    already_written = true;
                    Some(codepoint)
                };
                let Some(codepoint) = codepoint else {
                    continue;
                };
                if !already_written {
                    self.write_string_codepoint(handle, codepoint)?;
                }
                codepoints = codepoints
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("text length overflow"))?;
                self.session.check_text_codepoints(codepoints)?;
            }
            self.session.string_mut(handle)?.codepoints = codepoints;
            Ok(())
        })();
        if let Err(error) = generated {
            self.session.meter.release(handle)?;
            if error.kind == ErrorKind::ResourceExhausted
                && error.resource == Some(ResourceKind::TextCodepoints)
            {
                return Err(Error::compile_resource(
                    ResourceKind::TextCodepoints,
                    "string literal size limit exceeded",
                ));
            }
            return Err(error);
        }
        Ok(handle)
    }

    pub(super) fn raw_text_constant(&mut self, text: &str) -> Result<Handle, Error> {
        self.session.work(1)?;
        let handle = self.session.allocate_string(text.len())?;
        let generated = (|| {
            let mut codepoints = 0_u64;
            for character in text.chars() {
                self.session.work(character.len_utf8() as u64)?;
                self.session
                    .string_mut(handle)?
                    .bytes
                    .extend_from_slice(character.encode_utf8(&mut [0_u8; 4]).as_bytes());
                codepoints += 1;
                self.session.check_text_codepoints(codepoints)?;
            }
            self.session.string_mut(handle)?.codepoints = codepoints;
            Ok(())
        })();
        if let Err(error) = generated {
            self.session.meter.release(handle)?;
            return Err(error);
        }
        Ok(handle)
    }

    pub(super) fn scalar(&mut self, value: Value) -> Result<u32, Error> {
        self.session.work(1)?;
        let constant = self.code.constants.len() as u32;
        self.code.constants.push(value);
        let dst = self.temporary()?;
        self.emit(Instruction::LoadConst { dst, constant })?;
        Ok(dst)
    }

    pub(super) fn call_keyword(&mut self, name: &str) -> Result<u32, Error> {
        for (index, candidate) in self.code.call_keywords.iter().enumerate() {
            self.session.work(1)?;
            if candidate == name {
                return Ok(index as u32);
            }
        }
        let index = self.code.call_keywords.len() as u32;
        self.code.call_keywords.push(name.to_owned());
        let receipt = self
            .session
            .allocate_persistent(KEYWORD_SLOT_BYTES + name.len() as u64)?;
        self.receipts.push(receipt);
        Ok(index)
    }

    pub(super) fn contract_operand(&mut self, annotation: &str) -> Result<ContractOperand, Error> {
        if annotation
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit)
        {
            let register = self.scalar(Value::None)?;
            return Ok(ContractOperand {
                tag: None,
                register,
                label: None,
            });
        }
        if let Some(tag) = ContractTag::from_name(annotation) {
            return Ok(ContractOperand {
                tag: Some(tag),
                register: u32::MAX,
                label: None,
            });
        }
        let label = self.session.intern_diagnostic_label(annotation)?;
        let register = self.name(annotation)?;
        Ok(ContractOperand {
            tag: None,
            register,
            label: Some(label),
        })
    }

    pub(super) fn omitted_contract() -> ContractOperand {
        ContractOperand {
            tag: None,
            register: u32::MAX,
            label: None,
        }
    }

    pub(super) fn text_operand(&mut self, text: &str) -> Result<u32, Error> {
        let handle = self.parse_string_constant(&format!("\"{text}\""))?;
        self.scalar(Value::String(handle))
    }

    pub(super) fn convert_value(
        &mut self,
        source: u32,
        conversion: Conversion,
    ) -> Result<u32, Error> {
        self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
        let arguments_start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("f-string argument index overflow"))?;
        self.session.work(1)?;
        self.code.native_arguments.push(source);
        let dst = self.temporary()?;
        let continuation = self.ordinary_continuation(dst)?;
        let function = match conversion {
            Conversion::Default | Conversion::Str => NativeFunction::Str,
            Conversion::Repr => NativeFunction::Repr,
            Conversion::Ascii => NativeFunction::Ascii,
        };
        self.emit(Instruction::NativeCall {
            continuation,
            function,
            arguments_start,
            arguments_len: 1,
            arguments_valid: true,
            diagnostic_label: None,
        })?;
        Ok(dst)
    }

    pub(super) fn format_value(&mut self, value: u32, spec: u32) -> Result<u32, Error> {
        self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES * 2)?;
        let arguments_start = u32::try_from(self.code.native_arguments.len())
            .map_err(|_| Error::internal("format argument index overflow"))?;
        self.session.work(1)?;
        self.code.native_arguments.push(value);
        self.session.work(1)?;
        self.code.native_arguments.push(spec);
        let dst = self.temporary()?;
        let continuation = self.ordinary_continuation(dst)?;
        self.emit(Instruction::NativeCall {
            continuation,
            function: NativeFunction::Format,
            arguments_start,
            arguments_len: 2,
            arguments_valid: true,
            diagnostic_label: None,
        })?;
        Ok(dst)
    }

    pub(super) fn append_fstring_part(
        &mut self,
        output: Option<u32>,
        value: u32,
    ) -> Result<u32, Error> {
        if let Some(left) = output {
            let dst = self.temporary()?;
            self.emit(Instruction::Add {
                dst,
                left,
                right: value,
            })?;
            Ok(dst)
        } else {
            Ok(value)
        }
    }

    pub(super) fn name(&mut self, name: &str) -> Result<u32, Error> {
        if let Some(register) = self.variable(name)? {
            if self.in_function && self.code_variable(name)? == Some(register) {
                let dst = self.temporary()?;
                self.emit(Instruction::LoadCell {
                    dst,
                    cell: register,
                })?;
                return Ok(dst);
            }
            return Ok(register);
        }
        if !self.declared_global(name)
            && (self.declared_nonlocal(name) || self.outer_binding(name)? == OuterBinding::Local)
        {
            let cell = self.capture(name)?;
            let dst = self.temporary()?;
            self.emit(Instruction::LoadCell { dst, cell })?;
            return Ok(dst);
        }
        if let Some(source) = self.global_variable(name)? {
            let dst = self.temporary()?;
            self.emit(Instruction::LoadGlobal { dst, source })?;
            return Ok(dst);
        }
        let name = self.call_keyword(name)?;
        let dst = self.temporary()?;
        self.emit(Instruction::LoadName { dst, name })?;
        Ok(dst)
    }

    pub(super) fn expression(&mut self, expression: impl ExpressionOperand) -> Result<u32, Error> {
        self.codegen_expression(expression.expression_id())
    }

    fn bind_place(&mut self, place: &Place, value: ExpressionId) -> Result<(), Error> {
        match place {
            Place::Name(name) => {
                let value = self.expression(value)?;
                self.store_name(name, value, false)
            }
            Place::Index { target, index } => {
                let target = self.expression(*target)?;
                let index = self.expression(*index)?;
                let value = self.expression(value)?;
                self.emit(Instruction::SetIndex {
                    target,
                    index,
                    value,
                })?;
                Ok(())
            }
            Place::Attribute { target, name } => {
                let diagnostic_label = self.expression_label(*target)?;
                let target = self.expression(*target)?;
                let attribute = self.call_keyword(name)?;
                let value = self.expression(value)?;
                self.emit(Instruction::SetAttribute {
                    target,
                    attribute,
                    value,
                    diagnostic_label,
                })?;
                Ok(())
            }
        }
    }

    pub(super) fn bind_target(
        &mut self,
        target: impl TargetOperand,
        source: u32,
    ) -> Result<(), Error> {
        self.bind_target_with_scope(target, source, false)
    }

    pub(super) fn bind_comprehension_target(
        &mut self,
        target: impl TargetOperand,
        source: u32,
    ) -> Result<(), Error> {
        self.bind_target_with_scope(target, source, true)
    }

    pub(super) fn binding_variable(
        &mut self,
        name: &str,
        comprehension_local: bool,
    ) -> Result<u32, Error> {
        let existing = if comprehension_local {
            self.comprehension_variable(name)?
        } else {
            self.variable(name)?
        };
        match existing {
            Some(register) => Ok(register),
            None if comprehension_local => self.define_comprehension_variable(name),
            None => self.define_variable(name),
        }
    }

    pub(super) fn store_name(
        &mut self,
        name: &str,
        source: u32,
        comprehension_local: bool,
    ) -> Result<(), Error> {
        if !comprehension_local {
            self.set_label(name, None)?;
        }
        if !comprehension_local && self.in_function {
            if self.declared_global(name) {
                let target = self
                    .global_variable(name)?
                    .ok_or_else(|| Error::internal("global target register is missing"))?;
                self.emit(Instruction::StoreGlobal {
                    target,
                    src: source,
                })?;
                return Ok(());
            }
            let cell = self
                .local_or_captured_cell(name)?
                .ok_or_else(|| Error::internal("local cell target is missing"))?;
            self.emit(Instruction::StoreCell { cell, src: source })?;
            return Ok(());
        }
        let dst = self.binding_variable(name, comprehension_local)?;
        if source != dst {
            self.emit(Instruction::Move { dst, src: source })?;
        }
        Ok(())
    }

    pub(super) fn bind_target_with_scope(
        &mut self,
        target: impl TargetOperand,
        source: u32,
        comprehension_local: bool,
    ) -> Result<(), Error> {
        enum BindTask {
            Target(TargetId, u32),
            Name(String, u32),
        }
        let mut tasks = Vec::new();
        self.session
            .push_temporary(&mut tasks, BindTask::Target(target.target_id(), source))?;
        while let Some(task) = tasks.pop() {
            let (target, source) = match task {
                BindTask::Name(name, source) => {
                    self.store_name(&name, source, false)?;
                    continue;
                }
                BindTask::Target(target, source) => (target, source),
            };
            match self.syntax.target(target) {
                Target::Name(name) => self.store_name(name, source, comprehension_local)?,
                Target::Tuple(targets) => {
                    let mut destinations = Vec::new();
                    for target in targets {
                        let register = match self.syntax.target(*target) {
                            Target::Name(name) if comprehension_local || !self.in_function => {
                                self.binding_variable(name, comprehension_local)?
                            }
                            Target::Name(_) | Target::Tuple(_) => self.temporary()?,
                        };
                        destinations.push(register);
                        self.session.allocate_temporary(NATIVE_ARGUMENT_BYTES)?;
                    }
                    let start = u32::try_from(self.code.native_arguments.len())
                        .map_err(|_| Error::internal("unpack destination index overflow"))?;
                    for register in destinations.iter().copied() {
                        self.session.work(1)?;
                        self.code.native_arguments.push(register);
                    }
                    self.emit(Instruction::Unpack {
                        source,
                        destinations_start: start,
                        destinations_len: targets.len() as u32,
                    })?;
                    for (target, register) in
                        targets.iter().rev().zip(destinations.iter().rev().copied())
                    {
                        match self.syntax.target(*target) {
                            Target::Name(name) if !comprehension_local && self.in_function => {
                                let name = self.session.copy_temporary_string(name)?;
                                self.session
                                    .push_temporary(&mut tasks, BindTask::Name(name, register))?;
                            }
                            Target::Tuple(_) => {
                                self.session.push_temporary(
                                    &mut tasks,
                                    BindTask::Target(*target, register),
                                )?;
                            }
                            Target::Name(_) => {}
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn augmented_operation(
        &mut self,
        operator: AugmentedOperator,
        dst: u32,
        left: u32,
        right: u32,
    ) -> Result<(), Error> {
        match operator {
            AugmentedOperator::Add => self.emit(Instruction::Add { dst, left, right }),
            AugmentedOperator::Subtract => self.emit(Instruction::Subtract { dst, left, right }),
            AugmentedOperator::Multiply => self.emit(Instruction::Multiply { dst, left, right }),
            AugmentedOperator::FloorDivide => {
                self.emit(Instruction::FloorDivide { dst, left, right })
            }
            AugmentedOperator::Divide => self.emit(Instruction::Divide { dst, left, right }),
            AugmentedOperator::Modulo => self.emit(Instruction::Modulo { dst, left, right }),
            AugmentedOperator::Power => self.emit(Instruction::Power { dst, left, right }),
        }?;
        Ok(())
    }

    pub(super) fn exception_binding(&mut self, name: &str) -> Result<ExceptionBinding, Error> {
        if self.in_function {
            if self.declared_global(name) {
                let target = self
                    .global_variable(name)?
                    .ok_or_else(|| Error::internal("exception global target is missing"))?;
                return Ok(ExceptionBinding::Global(target));
            }
            let cell = self
                .local_or_captured_cell(name)?
                .ok_or_else(|| Error::internal("exception cell target is missing"))?;
            return Ok(ExceptionBinding::Cell(cell));
        }
        let register = self
            .variable(name)?
            .ok_or_else(|| Error::internal("exception register target is missing"))?;
        Ok(ExceptionBinding::Register(register))
    }

    pub(super) fn add_exception_handler(
        &mut self,
        start: u32,
        end: u32,
        target: u32,
        error_slot: u32,
        filter: ExceptionFilter,
        finally: bool,
    ) -> Result<(), Error> {
        self.session.work(1)?;
        self.code.handlers.push(ExceptionHandler {
            start,
            end,
            target,
            error_slot,
            filter,
            finally,
        });
        Ok(())
    }

    pub(super) fn import_chain(
        &mut self,
        source: &str,
        level: u32,
        bind_root: bool,
    ) -> Result<(Option<u32>, u32), Error> {
        let segments = source.split('.').collect::<Vec<_>>();
        let mut prefix = String::new();
        let mut root = None;
        let mut target = None;
        for (index, segment) in segments.iter().enumerate() {
            if index != 0 {
                prefix.push('.');
            }
            prefix.push_str(segment);
            let dst = self.temporary()?;
            if index == 0 && bind_root {
                root = Some(dst);
            }
            let continuation = self.ordinary_continuation(dst)?;
            let name = self.addon_name_constant(&prefix)?;
            self.emit(Instruction::ImportModule {
                continuation,
                name,
                level,
            })?;
            target = Some(dst);
        }
        let target = target.ok_or_else(|| Error::internal("module import chain is empty"))?;
        Ok((root, target))
    }

    pub(super) fn statement(&mut self, statement: StatementId) -> Result<(), Error> {
        let statement = self.syntax.statement(statement);
        self.current_line = statement.line;
        self.current_statement_line = Some(statement.line);
        self.statement_pending = true;
        match &statement.kind {
            StatementKind::ImportAddon(bindings) => {
                for (exported, local) in bindings {
                    let dst = self
                        .variable(local)?
                        .ok_or_else(|| Error::internal("addon import destination is missing"))?;
                    let name = self.addon_name_constant(exported)?;
                    self.emit(Instruction::ImportAddon { dst, name })?;
                }
            }
            StatementKind::ImportModule {
                source,
                local,
                aliased,
            } => {
                let (root, target) = self.import_chain(source, 0, !*aliased)?;
                let value = if *aliased {
                    target
                } else {
                    root.ok_or_else(|| Error::internal("module import root is missing"))?
                };
                self.store_name(local, value, false)?;
            }
            StatementKind::ImportFrom {
                source,
                level,
                bindings,
            } => {
                let (_, module) = self.import_chain(source, *level, false)?;
                for (exported, local) in bindings {
                    let value = self.temporary()?;
                    let continuation = self.ordinary_continuation(value)?;
                    let name = self.addon_name_constant(exported)?;
                    self.emit(Instruction::ImportFrom {
                        continuation,
                        module,
                        name,
                    })?;
                    self.store_name(local, value, false)?;
                }
            }
            StatementKind::Assignment {
                target,
                value,
                else_body: None,
            } => {
                let label = self.expression_label(*value)?;
                match target {
                    AssignmentTarget::Pattern(target) => {
                        let value = self.expression(*value)?;
                        self.bind_target(*target, value)?;
                        if let Target::Name(name) = self.syntax.target(*target) {
                            self.set_label(name, label)?;
                        }
                    }
                    AssignmentTarget::Place(place) => {
                        self.bind_place(place, *value)?;
                        if let Place::Name(name) = place {
                            self.set_label(name, label)?;
                        }
                    }
                }
            }
            StatementKind::ChainAssignment { targets, value } => {
                let label = self.expression_label(*value)?;
                let value = self.expression(*value)?;
                for target in targets {
                    self.bind_target(*target, value)?;
                    if let Target::Name(name) = self.syntax.target(*target) {
                        self.set_label(name, label)?;
                    }
                }
            }
            StatementKind::AugmentedAssignment {
                target,
                operator,
                value,
            } => match target {
                Place::Name(name) => {
                    let left = self.name(name)?;
                    let right = self.expression(*value)?;
                    let result = self.temporary()?;
                    self.augmented_operation(*operator, result, left, right)?;
                    self.store_name(name, result, false)?;
                }
                Place::Index { target, index } => {
                    let container = self.expression(target)?;
                    let index = self.expression(index)?;
                    let left = self.temporary()?;
                    self.emit(Instruction::GetIndex {
                        dst: left,
                        target: container,
                        index,
                    })?;
                    let right = self.expression(*value)?;
                    let result = self.temporary()?;
                    self.augmented_operation(*operator, result, left, right)?;
                    self.emit(Instruction::SetIndex {
                        target: container,
                        index,
                        value: result,
                    })?;
                }
                Place::Attribute { target, name } => {
                    let diagnostic_label = self.expression_label(target)?;
                    let record = self.expression(target)?;
                    let attribute = self.call_keyword(name)?;
                    let left = self.temporary()?;
                    self.emit(Instruction::GetAttribute {
                        dst: left,
                        target: record,
                        attribute,
                        diagnostic_label,
                    })?;
                    let right = self.expression(*value)?;
                    let result = self.temporary()?;
                    self.augmented_operation(*operator, result, left, right)?;
                    self.emit(Instruction::SetAttribute {
                        target: record,
                        attribute,
                        value: result,
                        diagnostic_label,
                    })?;
                }
            },
            StatementKind::Scope { .. } => {}
            StatementKind::Schema { name, fields } => {
                let fields_start = self.code.field_operands.len() as u32;
                let mut label_fields = Vec::new();
                for field in fields {
                    let name_register = self.text_operand(&field.name)?;
                    let contract = match &field.annotation {
                        Some(annotation) => self.contract_operand(annotation)?,
                        None => ContractOperand {
                            tag: Some(ContractTag::Any),
                            register: u32::MAX,
                            label: None,
                        },
                    };
                    self.session
                        .allocate_temporary(size_of::<FieldOperand>() as u64)?;
                    if let Some(label) = contract.label {
                        label_fields.push((field.name.clone(), label));
                    }
                    self.code.field_operands.push(FieldOperand {
                        name: name_register,
                        contract,
                    });
                }
                let fields_len = self.code.field_operands.len() as u32 - fields_start;
                let dst = self.temporary()?;
                self.emit(Instruction::MakeSchema {
                    dst,
                    fields_start,
                    fields_len,
                })?;
                self.store_name(name, dst, false)?;
                let label = self.session.intern_schema_label(name, label_fields)?;
                self.set_label(name, Some(label))?;
            }
            StatementKind::AnnotatedAssignment {
                name,
                annotation,
                value,
            } => {
                let contract = self.contract_operand(annotation)?;
                let contract_index = self.code.contract_operands.len() as u32;
                self.code.contract_operands.push(contract);
                let src = self.expression(*value)?;
                let dst = self.temporary()?;
                let continuation = self.ordinary_continuation(dst)?;
                self.emit(Instruction::CheckContract {
                    continuation,
                    contract: contract_index,
                    src,
                })?;
                self.store_name(name, dst, false)?;
                let label = self.session.intern_diagnostic_label(annotation)?;
                self.set_label(name, Some(label))?;
            }
            StatementKind::Pass => {}
            StatementKind::Expression(value) => {
                self.expression(*value)?;
            }
            StatementKind::Return(value) => {
                if !self.in_function {
                    return Err(Error::internal("return generator used outside a function"));
                }
                let source = match value {
                    Some(value) => Some(self.expression(*value)?),
                    None => None,
                };
                self.emit(Instruction::Unwind {
                    action: ExitAction::Return { source },
                })?;
            }
            StatementKind::Raise(value) => {
                let source = match value {
                    Some(value) => Some(self.expression(*value)?),
                    None => None,
                };
                let scopes_start = self.code.error_scope_operands.len() as u32;
                if source.is_none() {
                    for slot in self.error_scopes.iter().copied() {
                        self.session.work(1)?;
                        self.code.error_scope_operands.push(slot);
                    }
                }
                let scopes_len = self.code.error_scope_operands.len() as u32 - scopes_start;
                self.emit(Instruction::Raise {
                    source,
                    scopes_start,
                    scopes_len,
                })?;
            }
            StatementKind::Break => {
                let loop_index = self
                    .loops
                    .len()
                    .checked_sub(1)
                    .ok_or_else(|| Error::internal("break outside a loop"))?;
                self.session
                    .reserve_temporary(&mut self.loops[loop_index].break_jumps)?;
                let jump = self.emit(Instruction::Unwind {
                    action: ExitAction::Break { target: 0 },
                })?;
                self.loops[loop_index].break_jumps.push(jump);
            }
            StatementKind::Continue => {
                let target = self
                    .loops
                    .last()
                    .ok_or_else(|| Error::internal("continue outside a loop"))?
                    .continue_target;
                self.emit(Instruction::Unwind {
                    action: ExitAction::Continue { target },
                })?;
            }
            StatementKind::Assignment {
                else_body: Some(_), ..
            }
            | StatementKind::Function { .. }
            | StatementKind::If { .. }
            | StatementKind::While { .. }
            | StatementKind::For { .. }
            | StatementKind::Try { .. } => {
                return Err(Error::internal(
                    "compound statement used outside the statement driver",
                ));
            }
        }
        self.end_statement();
        Ok(())
    }
}
