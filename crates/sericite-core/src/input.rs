use std::collections::VecDeque;

use crate::accounting::{AccountRoute, AllocationReceipt, Meter};
use crate::error::{Error, ErrorKind, ResourceKind};
use crate::heap::Handle;
use crate::job::Progress;
use crate::metered::MeteredVec;
use crate::trace::Trace;
use crate::value::Value;

#[derive(Debug)]
pub(crate) struct InputLine {
    bytes: Vec<u8>,
    receipt: Option<AllocationReceipt>,
}

#[derive(Debug, Default)]
pub struct VirtualInput {
    lines: VecDeque<InputLine>,
    queue_receipts: Vec<AllocationReceipt>,
    closed: bool,
}

impl VirtualInput {
    pub fn feed(&mut self, value: &str) {
        self.lines.push_back(InputLine {
            bytes: value.as_bytes().to_vec(),
            receipt: None,
        });
    }

    pub(crate) fn feed_metered(
        &mut self,
        line: &mut InputLine,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if self.lines.len() == self.lines.capacity() {
            let old_capacity = self.lines.capacity();
            let requested = size_of::<InputLine>() as u64;
            let mut receipt = meter.allocate_scratch(requested)?;
            if self.lines.try_reserve_exact(1).is_err() {
                meter.release_scratch(receipt);
                return Err(Error::resource(
                    ResourceKind::LiveHeapBytes,
                    meter.current_account(),
                    "input queue allocation failed",
                ));
            }
            let actual = (self.lines.capacity() - old_capacity) as u64 * requested;
            if actual > requested
                && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
            {
                self.lines.shrink_to(old_capacity);
                meter.release_scratch(receipt);
                return Err(error);
            }
            self.queue_receipts.push(receipt);
        }
        self.lines.push_back(InputLine {
            bytes: std::mem::take(&mut line.bytes),
            receipt: line.receipt.take(),
        });
        Ok(())
    }

    pub(crate) fn append_metered(
        &mut self,
        lines: &mut MeteredVec<InputLine>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let additional = lines.len();
        if additional != 0 && self.lines.capacity() - self.lines.len() < additional {
            let old_capacity = self.lines.capacity();
            let requested = additional as u64 * size_of::<InputLine>() as u64;
            let mut receipt = meter.allocate_scratch(requested)?;
            if self.lines.try_reserve_exact(additional).is_err() {
                meter.release_scratch(receipt);
                return Err(Error::resource(
                    ResourceKind::LiveHeapBytes,
                    meter.current_account(),
                    "input queue allocation failed",
                ));
            }
            let actual =
                (self.lines.capacity() - old_capacity) as u64 * size_of::<InputLine>() as u64;
            if actual > requested
                && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
            {
                self.lines.shrink_to(old_capacity);
                meter.release_scratch(receipt);
                return Err(error);
            }
            self.queue_receipts.push(receipt);
        }
        let (values, receipt) = std::mem::take(lines).into_parts();
        for line in values {
            self.lines.push_back(line);
        }
        if let Some(receipt) = receipt {
            meter.release_scratch(receipt);
        }
        Ok(())
    }

    fn pop(&mut self) -> Option<InputLine> {
        let mut line = self.lines.pop_front()?;
        if line.bytes.last() == Some(&b'\n') {
            line.bytes.pop();
            if line.bytes.last() == Some(&b'\r') {
                line.bytes.pop();
            }
        }
        Some(line)
    }

    pub(crate) fn has_lines(&self) -> bool {
        !self.lines.is_empty()
    }

    pub(crate) fn close(&mut self) {
        self.closed = true;
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    pub(crate) fn has_storage(&self) -> bool {
        self.has_lines() || !self.queue_receipts.is_empty()
    }

    pub(crate) fn pop_storage_receipt(&mut self) -> Option<AllocationReceipt> {
        if let Some(line) = self.lines.pop_front() {
            return line.receipt;
        }
        self.queue_receipts.pop()
    }
}

#[derive(Debug)]
pub struct FeedInputJob {
    target: Handle,
    source: Handle,
    route: AccountRoute,
    source_len: usize,
    position: usize,
    line: InputLine,
}

impl FeedInputJob {
    pub fn new(target: Handle, source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        if matches!(
            meter.vm(target)?.state(),
            crate::heap::VmState::Running | crate::heap::VmState::Disposed
        ) {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM cannot accept input in its current state",
            ));
        }
        let mut route = meter.vm_operation_route(target)?;
        meter.swap_route(&mut route);
        let prepared = (|| {
            meter.work(1)?;
            let source_value = meter.string(source)?;
            meter.check_text_codepoints(source_value.len())?;
            let source_len = source_value.bytes.len();
            let requested = source_len as u64;
            let mut receipt = meter.allocate_scratch(requested)?;
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(source_len).is_err() {
                meter.release_scratch(receipt);
                return Err(Error::resource(
                    ResourceKind::LiveHeapBytes,
                    meter.current_account(),
                    "input line allocation failed",
                ));
            }
            let actual = bytes.capacity() as u64;
            if actual > requested
                && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
            {
                meter.release_scratch(receipt);
                return Err(error);
            }
            Ok((source_len, bytes, receipt))
        })();
        meter.swap_route(&mut route);
        let (source_len, bytes, receipt) = prepared?;
        Ok(Self {
            target,
            source,
            route,
            source_len,
            position: 0,
            line: InputLine {
                bytes,
                receipt: Some(receipt),
            },
        })
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        meter.swap_route(&mut self.route);
        let result = if self.position < self.source_len {
            let byte = meter.string(self.source)?.bytes[self.position];
            meter.work(1).map(|()| {
                self.line.bytes.push(byte);
                self.position += 1;
                Progress::Continue
            })
        } else {
            meter
                .feed_vm_input(self.target, &mut self.line)
                .map(|()| Progress::Done(Value::None))
        };
        meter.swap_route(&mut self.route);
        result
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(receipt) = self.line.receipt.take() {
            meter.release_scratch(receipt);
        }
        Ok(())
    }
}

impl Trace for FeedInputJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.source.trace_handles(visitor);
    }
}

#[derive(Debug)]
struct PendingInputLine {
    line: InputLine,
    position: usize,
}

#[derive(Debug)]
pub struct FeedBatchJob {
    target: Handle,
    source: Handle,
    route: AccountRoute,
    prepared: MeteredVec<InputLine>,
    current: Option<PendingInputLine>,
    index: usize,
    finished: bool,
}

impl FeedBatchJob {
    pub fn new(target: Handle, source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        if matches!(
            meter.vm(target)?.state(),
            crate::heap::VmState::Running | crate::heap::VmState::Disposed
        ) {
            return Err(Error::new(
                ErrorKind::RuntimeError,
                "VM cannot accept input in its current state",
            ));
        }
        Ok(Self {
            target,
            source,
            route: meter.vm_operation_route(target)?,
            prepared: MeteredVec::default(),
            current: None,
            index: 0,
            finished: false,
        })
    }

    fn start_line(&mut self, source: Handle, meter: &mut Meter<'_>) -> Result<(), Error> {
        let (source_len, codepoints) = {
            let source = meter.string(source)?;
            (source.bytes.len(), source.len())
        };
        meter.work(1)?;
        meter.check_text_codepoints(codepoints)?;
        let mut receipt = meter.allocate_scratch(source_len as u64)?;
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(source_len).is_err() {
            meter.release_scratch(receipt);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "input line allocation failed",
            ));
        }
        let actual = bytes.capacity() as u64;
        if actual > source_len as u64
            && let Err(error) = meter.grow_scratch(&mut receipt, actual - source_len as u64)
        {
            meter.release_scratch(receipt);
            return Err(error);
        }
        self.current = Some(PendingInputLine {
            line: InputLine {
                bytes,
                receipt: Some(receipt),
            },
            position: 0,
        });
        Ok(())
    }

    fn step_metered(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("input batch job has already finished"));
        }
        let length = meter.sequence(self.source)?.elements.len();
        if self.index < length {
            if self.current.is_none() {
                let value = meter.sequence(self.source)?.elements[self.index];
                let source = value.as_string().ok_or_else(|| {
                    Error::new(
                        ErrorKind::RuntimeError,
                        "VM.run inputs must be a list of strings",
                    )
                })?;
                self.start_line(source, meter)?;
                return Ok(Progress::Continue);
            }
            let current = self
                .current
                .as_mut()
                .ok_or_else(|| Error::internal("pending input line is missing"))?;
            let source = meter.sequence(self.source)?.elements[self.index]
                .as_string()
                .ok_or_else(|| Error::internal("input line source is not a string"))?;
            if current.position < meter.string(source)?.bytes.len() {
                let byte = meter.string(source)?.bytes[current.position];
                meter.work(1)?;
                current.line.bytes.push(byte);
                current.position += 1;
                return Ok(Progress::Continue);
            }
            let current = self
                .current
                .take()
                .ok_or_else(|| Error::internal("pending input line is missing"))?;
            self.prepared.push(current.line, meter)?;
            self.index += 1;
            return Ok(Progress::Continue);
        }
        meter.append_vm_input(self.target, &mut self.prepared)?;
        self.finished = true;
        Ok(Progress::Done(Value::None))
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        meter.swap_route(&mut self.route);
        let result = self.step_metered(meter);
        meter.swap_route(&mut self.route);
        result
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(current) = self.current.take()
            && let Some(receipt) = current.line.receipt
        {
            meter.release_scratch(receipt);
        }
        while let Some(line) = self.prepared.pop() {
            if let Some(receipt) = line.receipt {
                meter.release_scratch(receipt);
            }
        }
        if let Some(receipt) = self.prepared.take_receipt() {
            meter.release_scratch(receipt);
        }
        Ok(())
    }
}

impl Trace for FeedBatchJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.source.trace_handles(visitor);
    }
}

#[derive(Debug, Default)]
pub struct InputJob {
    line: Option<InputLine>,
    output: Option<Handle>,
    position: usize,
    created: Option<Handle>,
}

impl InputJob {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_waiting(&self) -> bool {
        self.line.is_none() && self.output.is_none() && self.created.is_none()
    }

    pub fn step(
        &mut self,
        input: &mut VirtualInput,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.output.is_none() {
            if self.line.is_none() && input.is_closed() && !input.has_lines() {
                return Err(Error::new(ErrorKind::InputError, "input source is closed"));
            }
            let Some(line) = self.line.take().or_else(|| input.pop()) else {
                return Ok(Progress::Continue);
            };
            match meter.allocate_string(line.bytes.len()) {
                Ok(output) => self.output = Some(output),
                Err(error) => {
                    self.line = Some(line);
                    return Err(error);
                }
            }
            self.line = Some(line);
        }
        let output = self
            .output
            .ok_or_else(|| Error::internal("input output string is missing"))?;
        let position = self.position;
        let byte = self
            .line
            .as_ref()
            .and_then(|line| line.bytes.get(position))
            .copied();
        if let Some(byte) = byte {
            meter.write_render_byte(output, byte)?;
            self.position += 1;
            return Ok(Progress::Continue);
        }
        if let Some(receipt) = self.line.as_mut().and_then(|line| line.receipt.take()) {
            meter.release_scratch(receipt);
        }
        self.line = None;
        self.output = None;
        self.created = Some(output);
        Ok(Progress::Done(Value::String(output)))
    }

    pub(crate) fn created_len(&self) -> usize {
        usize::from(self.created.is_some())
    }

    pub fn take_created(&mut self) -> Option<Handle> {
        self.created.take()
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(receipt) = self.line.as_mut().and_then(|line| line.receipt.take()) {
            meter.release_scratch(receipt);
        }
        if let Some(output) = self.output.take().or_else(|| self.created.take()) {
            meter.release(output)?;
        }
        Ok(())
    }
}

impl Trace for InputJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.output.trace_handles(visitor);
        self.created.trace_handles(visitor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::CompileLimits;
    use crate::isa::NativeMethod;
    use crate::native::NativeCallJob;
    use crate::vm::RegisterVm;

    #[test]
    fn feed_text_limit_identifies_the_restrictive_caller_or_target() {
        for caller_is_restrictive in [true, false] {
            let mut kernel = Kernel::new(ResourceLimits {
                max_work: None,
                ..ResourceLimits::default()
            });
            let root = kernel.root();
            let program = kernel
                .compile_root(
                    root,
                    "vm = VM('input()')\nvalue = 'abc'\n",
                    CompileLimits::default(),
                )
                .unwrap();
            let route = kernel.route(&[root]).unwrap();
            let mut meter = kernel.meter(route);
            let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
            vm.run(&program, &mut meter).unwrap();
            let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
            let source = vm
                .register(&program, "value")
                .and_then(Value::as_string)
                .unwrap();
            let child = meter.vm(target).unwrap().child_account().unwrap();
            assert_eq!(
                meter.vm(target).unwrap().state(),
                crate::heap::VmState::Ready
            );
            let mut limits = ResourceLimits {
                max_work: None,
                ..ResourceLimits::default()
            };
            limits.max_text_codepoints = if caller_is_restrictive { 2 } else { 8 };
            meter.ledger.set_limits_for_test(root, limits);
            limits.max_text_codepoints = if caller_is_restrictive { 8 } else { 2 };
            meter.ledger.set_limits_for_test(child, limits);
            let registers = [Some(Value::String(source))];
            let error = NativeCallJob::method(
                NativeMethod::VmFeedInput,
                Value::Vm(target),
                &[0],
                &registers,
                true,
                &mut meter,
            )
            .unwrap_err();
            assert_eq!(error.resource, Some(ResourceKind::TextCodepoints));
            assert_eq!(
                error.account,
                Some(if caller_is_restrictive { root } else { child })
            );
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
        }
    }
}

#[cfg(test)]
mod allocation_tests {
    use super::*;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::{CompileLimits, CompiledProgram};
    use crate::isa::NativeMethod;
    use crate::native::NativeCallJob;
    use crate::vm::RegisterVm;

    fn step(
        job: &mut NativeCallJob,
        program: &CompiledProgram,
        workspace: crate::heap::Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<crate::value::ReturnPayload>, Error> {
        job.step_with(program, &mut VirtualInput::default(), workspace, meter)
    }

    #[test]
    fn queue_rejection_releases_the_copied_line_and_each_slice_is_bounded() {
        let mut kernel = Kernel::new(ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        });
        let root = kernel.root();
        let program = kernel
            .compile_root(
                root,
                "vm = VM('input()')\nvalue = 'abc'\n",
                CompileLimits::default(),
            )
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
        vm.run(&program, &mut meter).unwrap();
        let target = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
        let source = vm
            .register(&program, "value")
            .and_then(Value::as_string)
            .unwrap();
        let child = meter.vm(target).unwrap().child_account().unwrap();
        let baseline = meter.live_heap_bytes(child).unwrap();
        let mut target_limits = ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        };
        target_limits.max_live_heap_bytes = baseline + 3;
        meter.ledger.set_limits_for_test(child, target_limits);
        let registers = [Some(Value::String(source))];
        let mut job = NativeCallJob::method(
            NativeMethod::VmFeedInput,
            Value::Vm(target),
            &[0],
            &registers,
            true,
            &mut meter,
        )
        .unwrap();
        let error = loop {
            let root_before = meter.account_work(root).unwrap();
            let child_before = meter.account_work(child).unwrap();
            match step(&mut job, &program, vm.workspace().unwrap(), &mut meter) {
                Ok(Progress::Continue) => {
                    assert!(meter.account_work(root).unwrap() - root_before <= 1);
                    assert!(meter.account_work(child).unwrap() - child_before <= 1);
                }
                Ok(Progress::Done(_)) => panic!("queue allocation unexpectedly succeeded"),
                Err(error) => break error,
            }
        };
        assert_eq!(error.resource, Some(ResourceKind::LiveHeapBytes));
        assert_eq!(error.account, Some(child));
        job.abort(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(child).unwrap(), baseline);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
