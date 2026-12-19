use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::accounting::ResourceLimits;
use crate::debug::DebugPosition;
use crate::error::{Error, ErrorKind};
use crate::heap::{Handle, VmState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateReason {
    Create,
    Exec,
    Resume,
    Breakpoint,
    Input,
    OutputWriter,
    Return,
    Error,
    Terminate,
    Dispose,
    Gc,
}

impl StateReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Exec => "exec",
            Self::Resume => "resume",
            Self::Breakpoint => "breakpoint",
            Self::Input => "input",
            Self::OutputWriter => "output_writer",
            Self::Return => "return",
            Self::Error => "error",
            Self::Terminate => "terminate",
            Self::Dispose => "dispose",
            Self::Gc => "gc",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEventData {
    Created {
        filename: String,
        limits: ResourceLimits,
        addons: Vec<String>,
        state: VmState,
    },
    StateChanged {
        old_state: VmState,
        new_state: VmState,
        reason: StateReason,
        error_kind: Option<ErrorKind>,
        breakpoint: Option<DebugPosition>,
    },
    Output {
        text: String,
    },
    Disposed {
        reason: StateReason,
        state: VmState,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEvent {
    pub sequence: u64,
    pub account_id: usize,
    pub parent_id: Option<usize>,
    pub depth: u32,
    pub handle: Handle,
    pub data: HostEventData,
}

impl HostEvent {
    pub fn kind(&self) -> u8 {
        match self.data {
            HostEventData::Created { .. } => 1,
            HostEventData::StateChanged { .. } => 2,
            HostEventData::Output { .. } => 3,
            HostEventData::Disposed { .. } => 4,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct ObservationBuffer {
    events: Rc<RefCell<Vec<HostEvent>>>,
    last_sequence: Rc<Cell<u64>>,
}

impl ObservationBuffer {
    pub fn push(&self, mut event: HostEvent) -> Result<(), Error> {
        if event.sequence == 0 {
            let sequence = self
                .last_sequence
                .get()
                .checked_add(1)
                .ok_or_else(|| Error::internal("observation event sequence overflow"))?;
            event.sequence = sequence;
            self.last_sequence.set(sequence);
        }
        let mut events = self
            .events
            .try_borrow_mut()
            .map_err(|_| Error::internal("observation event buffer is already borrowed"))?;
        events
            .try_reserve(1)
            .map_err(|_| Error::internal("observation event buffer allocation failed"))?;
        events.push(event);
        Ok(())
    }

    pub fn take(&self) -> Result<Vec<HostEvent>, Error> {
        let mut events = self
            .events
            .try_borrow_mut()
            .map_err(|_| Error::internal("observation event buffer is already borrowed"))?;
        Ok(std::mem::take(&mut *events))
    }
}

fn u32_bytes(output: &mut Vec<u8>, value: u32) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn u64_bytes(output: &mut Vec<u8>, value: u64) {
    output.extend_from_slice(&value.to_le_bytes());
}

fn optional_u64(output: &mut Vec<u8>, value: Option<usize>) {
    match value {
        Some(value) => u64_bytes(output, value as u64),
        None => u64_bytes(output, u64::MAX),
    }
}

fn text(output: &mut Vec<u8>, value: &str) {
    u32_bytes(output, value.len() as u32);
    output.extend_from_slice(value.as_bytes());
}

fn optional_text(output: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(value) => {
            output.push(1);
            text(output, value);
        }
        None => output.push(0),
    }
}

fn state(output: &mut Vec<u8>, state: VmState) {
    let text = match state {
        VmState::Allocated => "allocated",
        VmState::Ready => "ready",
        VmState::Running => "running",
        VmState::WaitingInput => "waiting_input",
        VmState::Paused => "paused",
        VmState::Done => "done",
        VmState::Error => "error",
        VmState::ResourceExhausted => "resource_exhausted",
        VmState::Terminated => "terminated",
        VmState::Disposed => "disposed",
    };
    self::text(output, text);
}

fn limits(output: &mut Vec<u8>, limits: ResourceLimits) {
    for value in [
        limits.max_work,
        limits.max_allocation_bytes,
        limits.max_output_octets,
    ] {
        output.extend_from_slice(&value.map_or(-1_i64, |value| value as i64).to_le_bytes());
    }
    for value in [
        limits.max_live_heap_bytes,
        limits.max_heap_objects,
        limits.max_text_codepoints,
        limits.max_sequence_length,
        limits.max_mapping_entries,
        limits.max_live_descendants,
        limits.max_workspace_files,
        limits.max_workspace_file_octets,
        limits.max_workspace_octets,
    ] {
        u64_bytes(output, value);
    }
    for value in [
        limits.max_integer_bits,
        limits.max_nesting_depth,
        limits.max_frames,
    ] {
        u32_bytes(output, value);
    }
}

pub fn encode_event(event: &HostEvent) -> Vec<u8> {
    let mut output = b"SCE2".to_vec();
    output.push(event.kind());
    u64_bytes(&mut output, event.sequence);
    u64_bytes(&mut output, event.account_id as u64);
    optional_u64(&mut output, event.parent_id);
    u32_bytes(&mut output, event.depth);
    u64_bytes(&mut output, event.handle.index as u64);
    u32_bytes(&mut output, event.handle.generation);
    match &event.data {
        HostEventData::Created {
            filename,
            limits: resource_limits,
            addons,
            state: created_state,
        } => {
            text(&mut output, filename);
            self::limits(&mut output, *resource_limits);
            u32_bytes(&mut output, addons.len() as u32);
            for name in addons {
                text(&mut output, name);
            }
            state(&mut output, *created_state);
        }
        HostEventData::StateChanged {
            old_state,
            new_state,
            reason,
            error_kind,
            breakpoint,
        } => {
            state(&mut output, *old_state);
            state(&mut output, *new_state);
            text(&mut output, reason.as_str());
            match error_kind {
                Some(kind) => {
                    output.push(1);
                    text(&mut output, kind.as_str());
                }
                None => output.push(0),
            }
            match breakpoint {
                Some(position) => {
                    output.push(1);
                    u32_bytes(&mut output, position.line);
                    optional_text(&mut output, position.path.as_deref());
                }
                None => output.push(0),
            }
        }
        HostEventData::Output { text: value } => text(&mut output, value),
        HostEventData::Disposed {
            reason,
            state: disposed_state,
        } => {
            text(&mut output, reason.as_str());
            state(&mut output, *disposed_state);
        }
    }
    output
}
