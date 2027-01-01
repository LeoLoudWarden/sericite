use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::Handle;
use crate::home::HomeReference;
use crate::isa::{CallArgumentKind, CallOperand};
use crate::iteration::NextJob;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::{ReturnPayload, SequenceKind, Value};

#[derive(Debug, Clone, Copy)]
pub(crate) enum CollectedArgument {
    Positional(Value),
    ExpandedPositional(Value),
    Keyword { key: Value, value: Value },
    ExpandedKeyword { key: Value, value: Value },
}

#[derive(Debug)]
pub(crate) struct ArgumentPack {
    pub(crate) positionals: Handle,
    operands_start: u32,
    operands_len: usize,
    leading_positionals: Vec<Value>,
    argument_home: Option<HomeReference>,
    argument_index: usize,
    expansion: Option<NextJob>,
    pending_expanded: Option<Value>,
    mapping_index: usize,
    created: Vec<Handle>,
}

impl ArgumentPack {
    pub(crate) fn new(
        operands_start: u32,
        operands_len: usize,
        leading_positionals: &[Value],
        argument_home: Option<HomeReference>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let operands_len = operands_len
            .checked_add(leading_positionals.len())
            .ok_or_else(|| Error::internal("call argument count overflow"))?;
        let positionals = meter.allocate_sequence(SequenceKind::List, operands_len)?;
        let mut created = Vec::new();
        if created.try_reserve_exact(operands_len + 4).is_err() {
            meter.release(positionals)?;
            return Err(Error::internal("call ownership allocation failed"));
        }
        created.push(positionals);
        Ok(Self {
            positionals,
            operands_start,
            operands_len,
            leading_positionals: leading_positionals.to_vec(),
            argument_home,
            argument_index: 0,
            expansion: None,
            pending_expanded: None,
            mapping_index: 0,
            created,
        })
    }

    fn operand(
        &mut self,
        operands: &[CallOperand],
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<(CallArgumentKind, Value), Error> {
        let index = self.argument_index;
        if let Some(value) = self.leading_positionals.get(index).copied() {
            return Ok((CallArgumentKind::Positional, value));
        }
        let operand_index = index
            .checked_sub(self.leading_positionals.len())
            .and_then(|index| (self.operands_start as usize).checked_add(index))
            .ok_or_else(|| Error::internal("call operand index overflow"))?;
        let operand = operands
            .get(operand_index)
            .copied()
            .ok_or_else(|| Error::internal("call operand is out of bounds"))?;
        let mut value = registers
            .get(operand.register as usize)
            .copied()
            .flatten()
            .ok_or_else(|| Error::name("undefined call argument at runtime"))?;
        if let Value::Function(handle) = value
            && let Some(target_home) = &self.argument_home
        {
            let (home, granted_name) = {
                let function = meter.function(handle)?;
                (function.home_ref.handle, function.granted_name)
            };
            if home != target_home.handle {
                let cloned = meter.grant_function_for_home(handle, granted_name, target_home)?;
                meter.own_home_function(target_home, cloned)?;
                value = Value::Function(cloned);
            }
        }
        Ok((operand.kind, value))
    }

    pub(crate) fn step_with(
        &mut self,
        operands: &[CallOperand],
        registers: &[Option<Value>],
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Option<CollectedArgument>>, Error> {
        if let Some(item) = self.pending_expanded.take() {
            return Ok(Progress::Done(Some(CollectedArgument::ExpandedPositional(
                item,
            ))));
        }
        if self.argument_index == self.operands_len {
            return Ok(Progress::Done(None));
        }
        let (kind, value) = self.operand(operands, registers, meter)?;
        match kind {
            CallArgumentKind::Positional => {
                Ok(Progress::Done(Some(CollectedArgument::Positional(value))))
            }
            CallArgumentKind::Keyword { key, .. } => {
                let key = registers
                    .get(key as usize)
                    .copied()
                    .flatten()
                    .ok_or_else(|| Error::name("undefined keyword name at runtime"))?;
                Ok(Progress::Done(Some(CollectedArgument::Keyword {
                    key,
                    value,
                })))
            }
            CallArgumentKind::ExpandSequence => {
                if self.expansion.is_none() {
                    self.expansion = Some(NextJob::new(value, meter)?);
                    return Ok(Progress::Continue);
                }
                let result = self
                    .expansion
                    .as_mut()
                    .ok_or_else(|| Error::internal("argument expansion is missing"))?
                    .step(meter)?;
                match result {
                    Progress::Continue => Ok(Progress::Continue),
                    Progress::Done(ReturnPayload::Vacuum) => {
                        let job = self
                            .expansion
                            .take()
                            .ok_or_else(|| Error::internal("argument expansion is missing"))?;
                        job.abort(meter)?;
                        self.argument_index += 1;
                        Ok(Progress::Continue)
                    }
                    Progress::Done(ReturnPayload::Value(item)) => {
                        if let Some(created) = self
                            .expansion
                            .as_mut()
                            .ok_or_else(|| Error::internal("argument expansion is missing"))?
                            .take_created()
                        {
                            self.created.push(created);
                        }
                        self.pending_expanded = Some(item);
                        Ok(Progress::Continue)
                    }
                }
            }
            CallArgumentKind::ExpandMapping => {
                let source = value
                    .as_dict()
                    .ok_or_else(|| Error::type_error("** expansion requires a dict"))?;
                let entry = meter
                    .dict(source)?
                    .entries
                    .get(self.mapping_index)
                    .map(|entry| (entry.key, entry.value));
                if let Some((key, item)) = entry {
                    self.mapping_index += 1;
                    Ok(Progress::Done(Some(CollectedArgument::ExpandedKeyword {
                        key,
                        value: item,
                    })))
                } else {
                    self.argument_index += 1;
                    self.mapping_index = 0;
                    Ok(Progress::Continue)
                }
            }
        }
    }

    pub(crate) fn commit(&mut self) {
        self.argument_index += 1;
    }

    pub(crate) fn take_created(&mut self) -> Vec<Handle> {
        std::mem::take(&mut self.created)
    }

    pub(crate) fn release_next(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        if let Some(handle) = self.created.pop() {
            meter.release(handle)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn disposal_hint(&self) -> usize {
        self.created.len()
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(job) = self.expansion.take() {
            job.abort(meter)?;
        }
        for handle in self.created.drain(..) {
            meter.release(handle)?;
        }
        Ok(())
    }
}

impl Trace for ArgumentPack {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.argument_home.trace_handles(visitor);
        self.expansion.trace_handles(visitor);
        self.pending_expanded.trace_handles(visitor);
        for value in &self.leading_positionals {
            value.trace_handles(visitor);
        }
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
    }
}
