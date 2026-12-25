use super::*;

pub(super) fn for_each_read(
    code: &CodeUnit,
    instruction: &Instruction,
    mut visit: impl FnMut(u32) -> Result<(), Error>,
) -> Result<(), Error> {
    let pair = |left, right, visit: &mut dyn FnMut(u32) -> Result<(), Error>| {
        visit(left)?;
        visit(right)
    };
    match instruction {
        Instruction::LoadConst { .. }
        | Instruction::ImportAddon { .. }
        | Instruction::ImportModule { .. }
        | Instruction::LoadCell { .. }
        | Instruction::LoadGlobal { .. }
        | Instruction::LoadName { .. }
        | Instruction::Jump { .. }
        | Instruction::IterReset { .. }
        | Instruction::IterDrop { .. }
        | Instruction::BindException { .. }
        | Instruction::EnterFinally { .. }
        | Instruction::FinishFinally { .. }
        | Instruction::Stop => {}
        Instruction::Return { source } | Instruction::Raise { source, .. } => {
            if let Some(source) = source {
                visit(*source)?;
            }
        }
        Instruction::Unwind { action } => {
            if let ExitAction::Return {
                source: Some(source),
            } = action
            {
                visit(*source)?;
            }
        }
        Instruction::IterNext { source, .. }
        | Instruction::Unpack { source, .. }
        | Instruction::ImportFrom { module: source, .. } => {
            visit(*source)?;
        }
        Instruction::Move { src, .. }
        | Instruction::StoreCell { src, .. }
        | Instruction::StoreGlobal { src, .. }
        | Instruction::Negate { src, .. }
        | Instruction::Not { src, .. }
        | Instruction::Len { src, .. }
        | Instruction::CheckProducer { source: src }
        | Instruction::JumpIfFalse { src, .. }
        | Instruction::JumpIfTrue { src, .. } => visit(*src)?,
        Instruction::Print {
            operands_start,
            operands_len,
            ..
        }
        | Instruction::ExpandedNativeCall {
            operands_start,
            operands_len,
            ..
        } => {
            let end = operands_start
                .checked_add(*operands_len)
                .ok_or_else(|| Error::internal("liveness print operand overflow"))?;
            for operand in code
                .call_operands
                .get(*operands_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness print operands are out of bounds"))?
            {
                visit(operand.register)?;
                if let CallArgumentKind::Keyword { key, .. } = operand.kind {
                    visit(key)?;
                }
            }
        }
        Instruction::Add { left, right, .. }
        | Instruction::Subtract { left, right, .. }
        | Instruction::Multiply { left, right, .. }
        | Instruction::FloorDivide { left, right, .. }
        | Instruction::Divide { left, right, .. }
        | Instruction::Modulo { left, right, .. }
        | Instruction::Power { left, right, .. }
        | Instruction::Compare { left, right, .. } => pair(*left, *right, &mut visit)?,
        Instruction::ListAppend { target, value } => pair(*target, *value, &mut visit)?,
        Instruction::GetIndex { target, index, .. } => pair(*target, *index, &mut visit)?,
        Instruction::Contains {
            item, container, ..
        } => pair(*item, *container, &mut visit)?,
        Instruction::SetIndex {
            target,
            index,
            value,
        } => {
            visit(*target)?;
            visit(*index)?;
            visit(*value)?;
        }
        Instruction::Slice {
            target,
            start,
            stop,
            step,
            ..
        } => {
            visit(*target)?;
            visit(*start)?;
            visit(*stop)?;
            visit(*step)?;
        }
        Instruction::BuildSequence {
            elements_start,
            elements_len,
            ..
        }
        | Instruction::NativeCall {
            arguments_start: elements_start,
            arguments_len: elements_len,
            ..
        } => {
            let end = elements_start
                .checked_add(*elements_len)
                .ok_or_else(|| Error::internal("liveness operand range overflow"))?;
            for operand in code
                .native_arguments
                .get(*elements_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness operands are out of bounds"))?
            {
                if *operand != NATIVE_MISSING_ARGUMENT {
                    visit(*operand)?;
                }
            }
        }
        Instruction::MakeFunction {
            defaults_start,
            defaults_len,
            captures_start,
            captures_len,
            contracts_start,
            contracts_len,
            ..
        } => {
            let end = defaults_start + defaults_len;
            for register in code.native_arguments[*defaults_start as usize..end as usize]
                .iter()
                .copied()
            {
                visit(register)?;
            }
            let end = captures_start + captures_len;
            for operand in code.cell_operands[*captures_start as usize..end as usize].iter() {
                if let CaptureOperand::Value(register) = operand {
                    visit(*register)?;
                }
            }
            for contract in code.contract_operands
                [*contracts_start as usize..(*contracts_start + *contracts_len) as usize]
                .iter()
            {
                match contract.kind {
                    ContractOperandKind::Schema(register)
                    | ContractOperandKind::NullableSchema(register) => visit(register)?,
                    ContractOperandKind::Omitted
                    | ContractOperandKind::Atom(_)
                    | ContractOperandKind::NullableAtom(_) => {}
                }
            }
        }
        Instruction::MakeSchema {
            fields_start,
            fields_len,
            ..
        } => {
            for field in code.field_operands
                [*fields_start as usize..(*fields_start + *fields_len) as usize]
                .iter()
            {
                visit(field.name)?;
                match field.contract.kind {
                    ContractOperandKind::Schema(register)
                    | ContractOperandKind::NullableSchema(register) => visit(register)?,
                    ContractOperandKind::Omitted
                    | ContractOperandKind::Atom(_)
                    | ContractOperandKind::NullableAtom(_) => {}
                }
            }
        }
        Instruction::CheckContract { contract, src, .. } => {
            visit(*src)?;
            let contract = code.contract_operands[*contract as usize];
            match contract.kind {
                ContractOperandKind::Schema(register)
                | ContractOperandKind::NullableSchema(register) => {
                    visit(register)?;
                }
                ContractOperandKind::Omitted
                | ContractOperandKind::Atom(_)
                | ContractOperandKind::NullableAtom(_) => {}
            }
        }
        Instruction::GetAttribute { target, .. } => visit(*target)?,
        Instruction::SetAttribute { target, value, .. } => pair(*target, *value, &mut visit)?,
        Instruction::BuildDict {
            entries_start,
            entries_len,
            ..
        } => {
            let operands = entries_len
                .checked_mul(2)
                .ok_or_else(|| Error::internal("liveness dict operand overflow"))?;
            let end = entries_start
                .checked_add(operands)
                .ok_or_else(|| Error::internal("liveness operand range overflow"))?;
            for operand in code
                .native_arguments
                .get(*entries_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness operands are out of bounds"))?
            {
                visit(*operand)?;
            }
        }
        Instruction::Call {
            target,
            arguments_start,
            arguments_len,
            ..
        } => {
            visit(*target)?;
            let end = arguments_start
                .checked_add(*arguments_len)
                .ok_or_else(|| Error::internal("liveness call operand overflow"))?;
            for operand in code
                .call_operands
                .get(*arguments_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness call operands are out of bounds"))?
            {
                visit(operand.register)?;
                if let CallArgumentKind::Keyword { key, .. } = operand.kind {
                    visit(key)?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn for_each_definition(
    code: &CodeUnit,
    instruction: &Instruction,
    mut visit: impl FnMut(u32) -> Result<(), Error>,
) -> Result<(), Error> {
    match instruction {
        Instruction::LoadConst { dst, .. }
        | Instruction::ImportAddon { dst, .. }
        | Instruction::LoadCell { dst, .. }
        | Instruction::LoadGlobal { dst, .. }
        | Instruction::LoadName { dst, .. }
        | Instruction::Move { dst, .. }
        | Instruction::Add { dst, .. }
        | Instruction::Subtract { dst, .. }
        | Instruction::Multiply { dst, .. }
        | Instruction::FloorDivide { dst, .. }
        | Instruction::Divide { dst, .. }
        | Instruction::Modulo { dst, .. }
        | Instruction::Power { dst, .. }
        | Instruction::Negate { dst, .. }
        | Instruction::BuildSequence { dst, .. }
        | Instruction::BuildDict { dst, .. }
        | Instruction::MakeFunction { dst, .. }
        | Instruction::MakeSchema { dst, .. }
        | Instruction::GetAttribute { dst, .. }
        | Instruction::GetIndex { dst, .. }
        | Instruction::Slice { dst, .. }
        | Instruction::Not { dst, .. }
        | Instruction::Len { dst, .. }
        | Instruction::Compare { dst, .. }
        | Instruction::Contains { dst, .. } => visit(*dst)?,
        Instruction::NativeCall { continuation, .. }
        | Instruction::ExpandedNativeCall { continuation, .. }
        | Instruction::ImportModule { continuation, .. }
        | Instruction::ImportFrom { continuation, .. }
        | Instruction::Print { continuation, .. }
        | Instruction::CheckContract { continuation, .. }
        | Instruction::Call { continuation, .. }
        | Instruction::IterNext { continuation, .. } => {
            visit(continuation.on_value.destination)?;
        }
        Instruction::Unpack {
            destinations_start,
            destinations_len,
            ..
        } => {
            let end = destinations_start
                .checked_add(*destinations_len)
                .ok_or_else(|| Error::internal("liveness unpack range overflow"))?;
            for destination in code
                .native_arguments
                .get(*destinations_start as usize..end as usize)
                .ok_or_else(|| Error::internal("liveness unpack range is out of bounds"))?
            {
                visit(*destination)?;
            }
        }
        Instruction::BindException {
            binding: ExceptionBinding::Register(dst),
            ..
        } => visit(*dst)?,
        Instruction::SetIndex { .. }
        | Instruction::SetAttribute { .. }
        | Instruction::StoreCell { .. }
        | Instruction::StoreGlobal { .. }
        | Instruction::ListAppend { .. }
        | Instruction::Jump { .. }
        | Instruction::JumpIfFalse { .. }
        | Instruction::JumpIfTrue { .. }
        | Instruction::CheckProducer { .. }
        | Instruction::IterReset { .. }
        | Instruction::IterDrop { .. }
        | Instruction::Raise { .. }
        | Instruction::BindException { .. }
        | Instruction::EnterFinally { .. }
        | Instruction::FinishFinally { .. }
        | Instruction::Unwind { .. }
        | Instruction::Return { .. }
        | Instruction::Stop => {}
    }
    Ok(())
}

pub(super) fn compute_liveness(
    code: &mut CodeUnit,
    session: &mut CompileSession<'_>,
) -> Result<AllocationReceipt, Error> {
    let words = (code.register_count as usize).div_ceil(64);
    let instructions = code.instructions.len();
    let cells = instructions
        .checked_mul(words)
        .ok_or_else(|| Error::internal("liveness bitmap size overflow"))?;
    session.allocate_temporary((cells + words) as u64 * 8)?;
    let mut live = Vec::new();
    let mut next = Vec::new();
    live.try_reserve_exact(cells)
        .map_err(|_| Error::internal("liveness bitmap allocation failed"))?;
    next.try_reserve_exact(words)
        .map_err(|_| Error::internal("liveness scratch allocation failed"))?;
    for _ in 0..cells {
        session.work(1)?;
        live.push(0);
    }
    for _ in 0..words {
        session.work(1)?;
        next.push(0);
    }
    loop {
        let mut changed = false;
        for pc in (0..instructions).rev() {
            session.work(1)?;
            for word in &mut next {
                session.work(1)?;
                *word = 0;
            }
            let instruction = &code.instructions[pc];
            let mut add_successor = |target: usize| -> Result<(), Error> {
                if target < instructions {
                    let start = target * words;
                    for word in 0..words {
                        session.work(1)?;
                        next[word] |= live[start + word];
                    }
                }
                Ok(())
            };
            match instruction {
                Instruction::Jump { target }
                | Instruction::EnterFinally { target, .. }
                | Instruction::FinishFinally { next: target } => add_successor(*target as usize)?,
                Instruction::JumpIfFalse { target, .. }
                | Instruction::JumpIfTrue { target, .. } => {
                    add_successor(*target as usize)?;
                    add_successor(pc + 1)?;
                }
                Instruction::NativeCall { continuation, .. }
                | Instruction::ExpandedNativeCall { continuation, .. }
                | Instruction::ImportModule { continuation, .. }
                | Instruction::Print { continuation, .. }
                | Instruction::CheckContract { continuation, .. }
                | Instruction::Call { continuation, .. }
                | Instruction::IterNext { continuation, .. } => {
                    add_successor(continuation.on_value.next as usize)?;
                    if let VacuumAction::Branch { next } = continuation.on_vacuum {
                        add_successor(next as usize)?;
                    }
                }
                Instruction::Return { .. }
                | Instruction::Raise { .. }
                | Instruction::Unwind { .. }
                | Instruction::Stop => {}
                _ => add_successor(pc + 1)?,
            }
            for_each_definition(code, instruction, |dst| {
                let index = dst as usize / 64;
                let bit = 1_u64 << (dst % 64);
                next[index] &= !bit;
                Ok(())
            })?;
            for_each_read(code, instruction, |register| {
                session.work(1)?;
                let index = register as usize / 64;
                let bit = 1_u64 << (register % 64);
                next[index] |= bit;
                Ok(())
            })?;
            let start = pc * words;
            for word in 0..words {
                session.work(1)?;
                if live[start + word] != next[word] {
                    live[start + word] = next[word];
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let receipt = session.allocate_persistent((live.capacity() * 8) as u64)?;
    code.live_registers = live;
    code.live_words = words as u32;
    Ok(receipt)
}
