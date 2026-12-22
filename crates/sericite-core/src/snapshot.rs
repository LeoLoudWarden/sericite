use crate::accounting::Meter;
use crate::debug::DebugPosition;
use crate::dict::DictAccessJob;
use crate::error::{Error, ErrorFrame, ErrorKind};
use crate::heap::Handle;
use crate::job::Progress;
use crate::output::{PrintJob, TextRenderSink};
use crate::sequence::append_sequence_element;
use crate::trace::Trace;
use crate::value::{SequenceKind, Value};

const MAX_DEPTH: u32 = 64;
const MAX_NODES: u64 = 1000;

#[derive(Debug, Clone, PartialEq)]
pub enum SafeValue {
    None,
    Bool(bool),
    BigInt { negative: bool, limbs: Vec<u32> },
    Float(u64),
    String(String),
    List(Vec<SafeValue>),
    Tuple(Vec<SafeValue>),
    Dict(Vec<(SafeValue, SafeValue)>),
    Record(Vec<(String, SafeValue)>),
    Display(String),
}

impl SafeValue {
    fn placeholder(text: &str) -> Self {
        Self::Display(text.to_owned())
    }

    pub fn into_value(self, meter: &mut Meter<'_>) -> Result<(Value, Vec<Handle>), Error> {
        let mut created = Vec::new();
        let result = self.into_value_with_created(meter, &mut created);
        if result.is_err() {
            for handle in created.drain(..) {
                if meter.is_live(handle) {
                    let _ = meter.release(handle);
                }
            }
        }
        result.map(|value| (value, created))
    }

    fn into_value_with_created(
        self,
        meter: &mut Meter<'_>,
        created: &mut Vec<Handle>,
    ) -> Result<Value, Error> {
        meter.work(1)?;
        match self {
            Self::None => Ok(Value::None),
            Self::Bool(value) => Ok(Value::Bool(value)),
            Self::BigInt { negative, limbs } => {
                let handle = meter.allocate_bigint(limbs.len())?;
                created.push(handle);
                {
                    let value = meter.bigint_mut(handle)?;
                    value.negative = negative;
                    value.limbs = limbs;
                }
                Ok(Value::BigInt(handle))
            }
            Self::Float(bits) => Ok(Value::Float(bits)),
            Self::String(text) | Self::Display(text) => {
                string_value(&text, meter, created).map(Value::String)
            }
            Self::List(values) => {
                sequence_value(SequenceKind::List, values, meter, created).map(Value::List)
            }
            Self::Tuple(values) => {
                sequence_value(SequenceKind::Tuple, values, meter, created).map(Value::Tuple)
            }
            Self::Dict(entries) => dict_value(entries, meter, created).map(Value::Dict),
            Self::Record(fields) => {
                let entries = fields
                    .into_iter()
                    .map(|(name, value)| (SafeValue::String(name), value))
                    .collect();
                let inner = SafeValue::Dict(entries);
                dict_value(
                    vec![(SafeValue::String("<record>".to_owned()), inner)],
                    meter,
                    created,
                )
                .map(Value::Dict)
            }
        }
    }
}

fn string_value(
    text: &str,
    meter: &mut Meter<'_>,
    created: &mut Vec<Handle>,
) -> Result<Handle, Error> {
    let handle = meter.allocate_string(text.len())?;
    created.push(handle);
    for byte in text.bytes() {
        meter.write_render_byte(handle, byte)?;
    }
    Ok(handle)
}

fn sequence_value(
    kind: SequenceKind,
    values: Vec<SafeValue>,
    meter: &mut Meter<'_>,
    created: &mut Vec<Handle>,
) -> Result<Handle, Error> {
    let handle = meter.allocate_sequence(kind, values.len())?;
    created.push(handle);
    for value in values {
        let value = value.into_value_with_created(meter, created)?;
        meter.work(1)?;
        append_sequence_element(meter, handle, value)?;
    }
    Ok(handle)
}

fn dict_value(
    entries: Vec<(SafeValue, SafeValue)>,
    meter: &mut Meter<'_>,
    created: &mut Vec<Handle>,
) -> Result<Handle, Error> {
    let pairs = entries.len();
    let table_capacity = pairs
        .saturating_mul(2)
        .max(4)
        .checked_next_power_of_two()
        .ok_or_else(|| Error::internal("snapshot dict capacity overflow"))?;
    let handle = meter.allocate_dict(pairs, table_capacity)?;
    created.push(handle);
    for _ in 0..table_capacity {
        meter.work(1)?;
        meter.dict_mut(handle)?.table.push(None);
    }
    for (key, value) in entries {
        let key = key.into_value_with_created(meter, created)?;
        let value = value.into_value_with_created(meter, created)?;
        let mut job = DictAccessJob::set(handle, key, value, meter)?;
        loop {
            if let Progress::Done(_) = job.step(meter)? {
                break;
            }
        }
    }
    Ok(handle)
}

#[derive(Debug)]
enum DisplayTask {
    Running { job: PrintJob, sink: TextRenderSink },
}

#[derive(Debug)]
enum Task {
    Visit(Value, u32),
    BigInt {
        handle: Handle,
        negative: bool,
        index: usize,
        limbs: Vec<u32>,
    },
    String {
        handle: Handle,
        position: usize,
        output: Vec<u8>,
    },
    Element {
        kind: ContainerKind,
        handle: Handle,
        index: usize,
        depth: u32,
    },
    Finish {
        kind: ContainerKind,
        handle: Handle,
        start: usize,
    },
    Display(DisplayTask),
}

#[derive(Debug, Clone, Copy)]
enum ContainerKind {
    List,
    Tuple,
    Dict,
    Record,
}

impl ContainerKind {
    fn len(self, meter: &Meter<'_>, handle: Handle) -> Result<usize, Error> {
        match self {
            Self::List | Self::Tuple => Ok(meter.sequence(handle)?.elements.len()),
            Self::Dict => Ok(meter.dict(handle)?.entries.len() * 2),
            Self::Record => Ok(meter.record(handle)?.fields.len()),
        }
    }

    fn element(self, meter: &Meter<'_>, handle: Handle, index: usize) -> Result<Value, Error> {
        match self {
            Self::List | Self::Tuple => Ok(meter.sequence(handle)?.elements[index]),
            Self::Dict => {
                let entry = &meter.dict(handle)?.entries[index / 2];
                Ok(if index.is_multiple_of(2) {
                    entry.key
                } else {
                    entry.value
                })
            }
            Self::Record => Ok(meter.record(handle)?.fields[index]),
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::List => "[...]",
            Self::Tuple => "(...)",
            Self::Dict => "{...}",
            Self::Record => "record(...)",
        }
    }

    fn finish(
        self,
        handle: Handle,
        values: Vec<SafeValue>,
        meter: &Meter<'_>,
    ) -> Result<SafeValue, Error> {
        match self {
            Self::List => Ok(SafeValue::List(values)),
            Self::Tuple => Ok(SafeValue::Tuple(values)),
            Self::Dict => {
                let mut entries = Vec::new();
                let mut iter = values.into_iter();
                while let (Some(key), Some(value)) = (iter.next(), iter.next()) {
                    entries.push((key, value));
                }
                Ok(SafeValue::Dict(entries))
            }
            Self::Record => {
                let mut fields = Vec::new();
                let record = meter.record(handle)?;
                let schema = meter.schema(record.schema)?;
                for (index, value) in values.into_iter().enumerate() {
                    let name =
                        String::from_utf8_lossy(&meter.string(schema.fields[index].name)?.bytes)
                            .into_owned();
                    fields.push((name, value));
                }
                Ok(SafeValue::Record(fields))
            }
        }
    }
}

#[derive(Debug)]
pub struct SafeValueJob {
    tasks: Vec<Task>,
    values: Vec<SafeValue>,
    seen: Vec<Handle>,
    nodes: u64,
}

impl SafeValueJob {
    pub fn new(value: Value) -> Self {
        Self {
            tasks: vec![Task::Visit(value, 0)],
            values: Vec::new(),
            seen: Vec::new(),
            nodes: 0,
        }
    }

    fn consume_node(&mut self, meter: &mut Meter<'_>) -> Result<bool, Error> {
        meter.work(1)?;
        self.nodes += 1;
        Ok(self.nodes <= MAX_NODES)
    }

    fn display(value: Value, meter: &mut Meter<'_>) -> Result<Task, Error> {
        let sink = TextRenderSink::new(meter)?;
        let job = PrintJob::render(value, meter, false)?;
        Ok(Task::Display(DisplayTask::Running { job, sink }))
    }

    fn visit(&mut self, value: Value, depth: u32, meter: &mut Meter<'_>) -> Result<(), Error> {
        if !self.consume_node(meter)? {
            self.values.push(SafeValue::placeholder("<max nodes>"));
            return Ok(());
        }
        match value {
            Value::None => self.values.push(SafeValue::None),
            Value::Bool(value) => self.values.push(SafeValue::Bool(value)),
            Value::Float(bits) => self.values.push(SafeValue::Float(bits)),
            Value::BigInt(handle) => {
                let value = meter.bigint(handle)?;
                self.tasks.push(Task::BigInt {
                    handle,
                    negative: value.negative,
                    index: 0,
                    limbs: Vec::new(),
                });
            }
            Value::String(handle) => self.tasks.push(Task::String {
                handle,
                position: 0,
                output: Vec::new(),
            }),
            Value::List(handle)
            | Value::Tuple(handle)
            | Value::Dict(handle)
            | Value::Record(handle) => {
                let kind = match value {
                    Value::List(_) => ContainerKind::List,
                    Value::Tuple(_) => ContainerKind::Tuple,
                    Value::Dict(_) => ContainerKind::Dict,
                    _ => ContainerKind::Record,
                };
                if depth >= MAX_DEPTH {
                    self.values.push(SafeValue::placeholder("<max depth>"));
                } else if self.seen.contains(&handle) {
                    self.values.push(SafeValue::placeholder(kind.placeholder()));
                } else {
                    self.seen.push(handle);
                    self.tasks.push(Task::Finish {
                        kind,
                        handle,
                        start: self.values.len(),
                    });
                    self.tasks.push(Task::Element {
                        kind,
                        handle,
                        index: 0,
                        depth,
                    });
                }
            }
            Value::Function(_)
            | Value::Schema(_)
            | Value::Module(_)
            | Value::Vm(_)
            | Value::Vfs(_) => {
                self.tasks.push(Self::display(value, meter)?);
            }
        }
        Ok(())
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<SafeValue>, Error> {
        let Some(task) = self.tasks.pop() else {
            return Ok(Progress::Done(
                self.values
                    .pop()
                    .unwrap_or_else(|| SafeValue::placeholder("<invalid snapshot>")),
            ));
        };
        match task {
            Task::Visit(value, depth) => self.visit(value, depth, meter)?,
            Task::BigInt {
                handle,
                negative,
                index,
                mut limbs,
            } => {
                let source = meter.bigint(handle)?;
                if let Some(&limb) = source.limbs.get(index) {
                    meter.work(1)?;
                    limbs.push(limb);
                    self.tasks.push(Task::BigInt {
                        handle,
                        negative,
                        index: index + 1,
                        limbs,
                    });
                } else {
                    self.values.push(SafeValue::BigInt { negative, limbs });
                }
            }
            Task::String {
                handle,
                position,
                mut output,
            } => {
                let source = meter.string(handle)?;
                if let Some(&byte) = source.bytes.get(position) {
                    meter.work(1)?;
                    output.push(byte);
                    self.tasks.push(Task::String {
                        handle,
                        position: position + 1,
                        output,
                    });
                } else {
                    self.values
                        .push(SafeValue::String(String::from_utf8(output).map_err(
                            |_| Error::internal("snapshot string is not valid UTF-8"),
                        )?));
                }
            }
            Task::Element {
                kind,
                handle,
                index,
                depth,
            } => {
                if index < kind.len(meter, handle)? {
                    let value = kind.element(meter, handle, index)?;
                    self.tasks.push(Task::Element {
                        kind,
                        handle,
                        index: index + 1,
                        depth,
                    });
                    self.tasks.push(Task::Visit(value, depth + 1));
                }
            }
            Task::Finish {
                kind,
                handle,
                start,
            } => {
                let values = self.values.split_off(start);
                let value = kind.finish(handle, values, meter)?;
                let exited = self.seen.pop();
                if exited != Some(handle) {
                    return Err(Error::internal("snapshot ancestor stack is inconsistent"));
                }
                self.values.push(value);
            }
            Task::Display(DisplayTask::Running { mut job, mut sink }) => {
                let result = (|| {
                    if job.step(&mut sink, meter)? == Progress::Done(()) {
                        let output = sink.take_output()?;
                        let text = String::from_utf8(meter.string(output)?.bytes.clone())
                            .map_err(|_| Error::internal("snapshot display is not valid UTF-8"))?;
                        meter.release(output)?;
                        self.values.push(SafeValue::Display(text));
                        return Ok(true);
                    }
                    Ok(false)
                })();
                match result {
                    Ok(true) => {}
                    Ok(false) => self
                        .tasks
                        .push(Task::Display(DisplayTask::Running { job, sink })),
                    Err(error) => {
                        let job_result = job.abort(meter);
                        let sink_result = sink.abort(meter);
                        job_result.and(sink_result)?;
                        return Err(error);
                    }
                }
            }
        }
        Ok(Progress::Continue)
    }
}

impl Trace for SafeValueJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for task in &self.tasks {
            match task {
                Task::Visit(value, _) => value.trace_handles(visitor),
                Task::BigInt { handle, .. }
                | Task::String { handle, .. }
                | Task::Element { handle, .. }
                | Task::Finish { handle, .. } => handle.trace_handles(visitor),
                Task::Display(DisplayTask::Running { job, .. }) => job.trace_handles(visitor),
            }
        }
        for handle in &self.seen {
            handle.trace_handles(visitor);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotState {
    Ready,
    WaitingInput,
    WaitingHostCall,
    Paused,
    Done,
    Error,
    ResourceExhausted,
    Terminated,
}

impl SnapshotState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::WaitingInput => "waiting_input",
            Self::WaitingHostCall => "waiting_host_call",
            Self::Paused => "paused",
            Self::Done => "done",
            Self::Error => "error",
            Self::ResourceExhausted => "resource_exhausted",
            Self::Terminated => "terminated",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ErrorSnapshot {
    pub kind: ErrorKind,
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub frames: Vec<ErrorFrame>,
}

#[derive(Debug)]
pub struct SnapshotInput {
    pub state: SnapshotState,
    pub last_line: Option<u32>,
    pub next_line: Option<u32>,
    pub locals: Vec<(String, Value)>,
    pub stdout: String,
    pub error: Option<ErrorSnapshot>,
    pub breakpoint: Option<DebugPosition>,
    pub work: u64,
}

#[derive(Debug)]
pub struct Snapshot {
    pub state: SnapshotState,
    pub last_line: Option<u32>,
    pub next_line: Option<u32>,
    pub locals: Vec<(String, SafeValue)>,
    pub stdout: String,
    pub error: Option<ErrorSnapshot>,
    pub breakpoint: Option<DebugPosition>,
    pub work: u64,
}

pub fn debug_position_value(
    position: DebugPosition,
    meter: &mut Meter<'_>,
) -> Result<(Value, Vec<Handle>), Error> {
    SafeValue::Dict(vec![
        (
            SafeValue::String("line".to_owned()),
            SafeValue::BigInt {
                negative: false,
                limbs: vec![position.line],
            },
        ),
        (
            SafeValue::String("path".to_owned()),
            match position.path {
                Some(path) => SafeValue::String(path),
                None => SafeValue::None,
            },
        ),
    ])
    .into_value(meter)
}

impl Snapshot {
    pub fn into_value(self, meter: &mut Meter<'_>) -> Result<(Value, Vec<Handle>), Error> {
        let fields = vec![
            (
                SafeValue::String("state".to_owned()),
                SafeValue::String(self.state.as_str().to_owned()),
            ),
            (
                SafeValue::String("last_line".to_owned()),
                optional_line(self.last_line),
            ),
            (
                SafeValue::String("next_line".to_owned()),
                optional_line(self.next_line),
            ),
            (
                SafeValue::String("locals".to_owned()),
                SafeValue::Dict(
                    self.locals
                        .into_iter()
                        .map(|(name, value)| (SafeValue::String(name), value))
                        .collect(),
                ),
            ),
            (
                SafeValue::String("stdout".to_owned()),
                SafeValue::String(self.stdout),
            ),
            (
                SafeValue::String("error".to_owned()),
                match self.error {
                    Some(error) => error_snapshot_value(error),
                    None => SafeValue::None,
                },
            ),
            (
                SafeValue::String("breakpoint".to_owned()),
                match self.breakpoint {
                    Some(position) => SafeValue::Dict(vec![
                        (
                            SafeValue::String("line".to_owned()),
                            SafeValue::BigInt {
                                negative: false,
                                limbs: vec![position.line],
                            },
                        ),
                        (
                            SafeValue::String("path".to_owned()),
                            match position.path {
                                Some(path) => SafeValue::String(path),
                                None => SafeValue::None,
                            },
                        ),
                    ]),
                    None => SafeValue::None,
                },
            ),
            (SafeValue::String("work".to_owned()), safe_u64(self.work)),
        ];
        SafeValue::Dict(fields).into_value(meter)
    }
}

fn safe_u64(value: u64) -> SafeValue {
    let mut limbs = Vec::new();
    let low = value as u32;
    let high = (value >> 32) as u32;
    if low != 0 || high != 0 {
        limbs.push(low);
    }
    if high != 0 {
        limbs.push(high);
    }
    SafeValue::BigInt {
        negative: false,
        limbs,
    }
}

fn optional_line(line: Option<u32>) -> SafeValue {
    match line {
        Some(line) => SafeValue::BigInt {
            negative: false,
            limbs: vec![line],
        },
        None => SafeValue::None,
    }
}

fn error_snapshot_value(error: ErrorSnapshot) -> SafeValue {
    SafeValue::Dict(vec![
        (
            SafeValue::String("kind".to_owned()),
            SafeValue::String(error.kind.as_str().to_owned()),
        ),
        (
            SafeValue::String("message".to_owned()),
            SafeValue::String(error.message),
        ),
        (
            SafeValue::String("line".to_owned()),
            optional_line(error.line),
        ),
        (
            SafeValue::String("column".to_owned()),
            optional_line(error.column),
        ),
        (
            SafeValue::String("frames".to_owned()),
            SafeValue::List(
                error
                    .frames
                    .into_iter()
                    .map(|frame| {
                        SafeValue::Dict(vec![
                            (
                                SafeValue::String("function".to_owned()),
                                SafeValue::String(frame.function),
                            ),
                            (
                                SafeValue::String("line".to_owned()),
                                optional_line(frame.line),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

#[derive(Debug)]
pub struct SnapshotJob {
    snapshot: Option<Snapshot>,
    locals: Vec<(String, Value)>,
    index: usize,
    values: Vec<SafeValue>,
    current: Option<SafeValueJob>,
}

impl SnapshotJob {
    pub fn new(input: SnapshotInput) -> Self {
        Self {
            snapshot: Some(Snapshot {
                state: input.state,
                last_line: input.last_line,
                next_line: input.next_line,
                locals: Vec::new(),
                stdout: input.stdout,
                error: input.error,
                breakpoint: input.breakpoint,
                work: input.work,
            }),
            locals: input.locals,
            index: 0,
            values: Vec::new(),
            current: None,
        }
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Snapshot>, Error> {
        if self.index == self.locals.len() && self.current.is_none() {
            let mut snapshot = self
                .snapshot
                .take()
                .ok_or_else(|| Error::internal("snapshot job has already finished"))?;
            snapshot.locals = self
                .locals
                .iter()
                .map(|(name, _)| name.clone())
                .zip(self.values.drain(..))
                .collect();
            return Ok(Progress::Done(snapshot));
        }
        if self.current.is_none() {
            self.current = Some(SafeValueJob::new(self.locals[self.index].1));
        }
        let current = self
            .current
            .as_mut()
            .ok_or_else(|| Error::internal("snapshot value job is missing"))?;
        if let Progress::Done(value) = current.step(meter)? {
            self.values.push(value);
            self.index += 1;
            self.current = None;
        }
        Ok(Progress::Continue)
    }
}

impl Trace for SnapshotJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for (_, value) in &self.locals {
            value.trace_handles(visitor);
        }
        self.current.trace_handles(visitor);
    }
}
