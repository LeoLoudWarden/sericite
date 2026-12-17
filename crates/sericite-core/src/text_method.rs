use crate::accounting::Meter;
use crate::error::Error;
use crate::heap::Handle;
use crate::job::Progress;
use crate::metered::{CreatedObjects, MeteredVec};
use crate::sequence::{ListAppendJob, integer_or_none};
use crate::trace::Trace;
use crate::value::{SequenceKind, Value};

fn is_whitespace(codepoint: u32) -> bool {
    matches!(
        codepoint,
        0x0009..=0x000d
            | 0x001c..=0x0020
            | 0x0085
            | 0x00a0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028
            | 0x2029
            | 0x202f
            | 0x205f
            | 0x3000
    )
}

fn is_line_break(codepoint: u32) -> bool {
    matches!(
        codepoint,
        0x000a..=0x000d | 0x001c..=0x001e | 0x0085 | 0x2028 | 0x2029
    )
}

fn track_created(
    created: &mut MeteredVec<Handle>,
    handle: Handle,
    meter: &mut Meter<'_>,
) -> Result<(), Error> {
    if let Err(error) = created.push(handle, meter) {
        meter.release(handle)?;
        return Err(error);
    }
    Ok(())
}

fn count_reached(limit: Option<Handle>, count: usize, meter: &Meter<'_>) -> Result<bool, Error> {
    let Some(handle) = limit else {
        return Ok(false);
    };
    let limit = meter.bigint(handle)?;
    if limit.bit_length() > 64 {
        return Ok(false);
    }
    let value = limit
        .limbs
        .iter()
        .rev()
        .fold(0_u64, |value, limb| (value << 32) | u64::from(*limb));
    Ok(count as u64 >= value)
}

fn optional_count(value: Option<Value>, meter: &Meter<'_>) -> Result<Option<Handle>, Error> {
    let Some(value) = value else {
        return Ok(None);
    };
    let handle = value
        .as_bigint()
        .ok_or_else(|| Error::type_error("string method count must be an integer"))?;
    if meter.bigint(handle)?.is_negative() {
        Ok(None)
    } else {
        Ok(Some(handle))
    }
}

fn allocate_integer(
    value: Option<usize>,
    created: &mut MeteredVec<Handle>,
    meter: &mut Meter<'_>,
) -> Result<Value, Error> {
    let output = meter.allocate_bigint(2)?;
    let initialized = (|| {
        let bigint = meter.bigint_mut(output)?;
        match value {
            None => {
                bigint.negative = true;
                bigint.limbs.push(1);
            }
            Some(value) => {
                let value = u64::try_from(value)
                    .map_err(|_| Error::internal("string search result exceeds u64"))?;
                if value != 0 {
                    bigint.limbs.push(value as u32);
                    if value > u64::from(u32::MAX) {
                        bigint.limbs.push((value >> 32) as u32);
                    }
                }
            }
        }
        let bits = bigint.bit_length();
        meter.check_integer_bits(bits)
    })();
    if let Err(error) = initialized {
        meter.release(output)?;
        return Err(error);
    }
    track_created(created, output, meter)?;
    Ok(Value::BigInt(output))
}

#[derive(Debug, Clone, Copy)]
struct TextCursor {
    codepoint: usize,
    byte: usize,
}

#[derive(Debug, Clone, Copy)]
struct TextRange {
    start: TextCursor,
    end: TextCursor,
}

#[derive(Debug, Clone, Copy)]
struct SearchMatch {
    start: TextCursor,
    end: TextCursor,
}

#[derive(Debug, Clone, Copy)]
enum SearchPhase {
    Seek,
    Compare,
    Done,
}

#[derive(Debug)]
struct SubstringSearchJob {
    target: Handle,
    needle: Handle,
    needle_len: usize,
    stop: usize,
    keep_last: bool,
    candidate: TextCursor,
    after_first_byte: usize,
    inner: usize,
    target_byte: usize,
    needle_byte: usize,
    last_match: Option<SearchMatch>,
    phase: SearchPhase,
}

impl SubstringSearchJob {
    fn new(
        target: Handle,
        needle: Handle,
        start: TextCursor,
        stop: usize,
        keep_last: bool,
        meter: &Meter<'_>,
    ) -> Result<Self, Error> {
        let needle_len = meter.string(needle)?.len() as usize;
        if needle_len == 0 {
            return Err(Error::internal(
                "substring search requires a non-empty needle",
            ));
        }
        Ok(Self {
            target,
            needle,
            needle_len,
            stop,
            keep_last,
            candidate: start,
            after_first_byte: start.byte,
            inner: 0,
            target_byte: start.byte,
            needle_byte: 0,
            last_match: None,
            phase: SearchPhase::Seek,
        })
    }

    fn reset_candidate(&mut self, meter: &Meter<'_>) -> Result<(), Error> {
        self.candidate.codepoint += 1;
        self.candidate.byte = self.after_first_byte;
        self.inner = 0;
        self.target_byte = self.candidate.byte;
        self.needle_byte = 0;
        self.after_first_byte = meter
            .string(self.target)?
            .next_codepoint(self.candidate.byte)
            .map_or(self.candidate.byte, |(_, width)| {
                self.candidate.byte + width
            });
        Ok(())
    }

    fn finish(&mut self, result: Option<SearchMatch>) -> Progress<Option<SearchMatch>> {
        self.phase = SearchPhase::Done;
        Progress::Done(result)
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Option<SearchMatch>>, Error> {
        match self.phase {
            SearchPhase::Done => Err(Error::internal("substring search has already finished")),
            SearchPhase::Seek => {
                self.target_byte = self.candidate.byte;
                self.after_first_byte = meter
                    .string(self.target)?
                    .next_codepoint(self.candidate.byte)
                    .map_or(self.candidate.byte, |(_, width)| {
                        self.candidate.byte + width
                    });
                self.phase = SearchPhase::Compare;
                Ok(Progress::Continue)
            }
            SearchPhase::Compare => {
                if self.needle_len > self.stop
                    || self.candidate.codepoint > self.stop - self.needle_len
                {
                    return Ok(self.finish(self.last_match));
                }
                if self.inner == self.needle_len {
                    let found = SearchMatch {
                        start: self.candidate,
                        end: TextCursor {
                            codepoint: self.candidate.codepoint + self.inner,
                            byte: self.target_byte,
                        },
                    };
                    if !self.keep_last {
                        return Ok(self.finish(Some(found)));
                    }
                    self.last_match = Some(found);
                    self.reset_candidate(meter)?;
                    return Ok(Progress::Continue);
                }
                let (target, target_width) = meter
                    .string(self.target)?
                    .next_codepoint(self.target_byte)
                    .ok_or_else(|| Error::internal("substring target position is invalid"))?;
                let (needle, needle_width) = meter
                    .string(self.needle)?
                    .next_codepoint(self.needle_byte)
                    .ok_or_else(|| Error::internal("substring needle position is invalid"))?;
                meter.work(1)?;
                if target == needle {
                    self.inner += 1;
                    self.target_byte += target_width;
                    self.needle_byte += needle_width;
                } else {
                    self.reset_candidate(meter)?;
                }
                Ok(Progress::Continue)
            }
        }
    }
}

impl Trace for SubstringSearchJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.needle.trace_handles(visitor);
    }
}

#[derive(Debug)]
struct StringSliceJob {
    source: Handle,
    output: Handle,
    range: TextRange,
    finished: bool,
}

impl StringSliceJob {
    fn new(
        source: Handle,
        range: TextRange,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let codepoints = range
            .end
            .codepoint
            .checked_sub(range.start.codepoint)
            .ok_or_else(|| Error::internal("string slice bounds are reversed"))?;
        meter.check_text_codepoints(codepoints as u64)?;
        let capacity = range
            .end
            .byte
            .checked_sub(range.start.byte)
            .ok_or_else(|| Error::internal("string slice byte bounds are reversed"))?;
        let output = meter.allocate_string(capacity)?;
        track_created(created, output, meter)?;
        meter.string_mut(output)?.codepoints = codepoints as u64;
        Ok(Self {
            source,
            output,
            range,
            finished: false,
        })
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Handle>, Error> {
        if self.finished {
            return Err(Error::internal("string slice job has already finished"));
        }
        if self.range.start.byte == self.range.end.byte {
            self.finished = true;
            return Ok(Progress::Done(self.output));
        }
        let mut chunk = [0_u8; 4];
        let width = {
            let source = meter.string(self.source)?;
            let (_, width) = source
                .next_codepoint(self.range.start.byte)
                .ok_or_else(|| Error::internal("string slice position is invalid"))?;
            if self.range.start.byte + width > self.range.end.byte {
                return Err(Error::internal("string slice crosses a codepoint boundary"));
            }
            chunk[..width].copy_from_slice(
                &source.bytes[self.range.start.byte..self.range.start.byte + width],
            );
            width
        };
        meter.work(1)?;
        meter
            .string_mut(self.output)?
            .bytes
            .extend_from_slice(&chunk[..width]);
        self.range.start.byte += width;
        Ok(Progress::Continue)
    }
}

impl Trace for StringSliceJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.output.trace_handles(visitor);
    }
}

#[derive(Debug)]
struct CharSetJob {
    chars: Handle,
    needle: u32,
    position: usize,
}

impl CharSetJob {
    fn new(chars: Handle, needle: u32) -> Self {
        Self {
            chars,
            needle,
            position: 0,
        }
    }

    fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<bool>, Error> {
        let Some((codepoint, width)) = meter.string(self.chars)?.next_codepoint(self.position)
        else {
            return Ok(Progress::Done(false));
        };
        meter.work(1)?;
        self.position += width;
        if codepoint == self.needle {
            Ok(Progress::Done(true))
        } else {
            Ok(Progress::Continue)
        }
    }
}

impl Trace for CharSetJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.chars.trace_handles(visitor);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StripKind {
    Both,
    Left,
    Right,
}

#[derive(Debug)]
enum StripPhase {
    Scan,
    Membership { job: CharSetJob, width: usize },
    Slice(StringSliceJob),
    Done,
}

#[derive(Debug)]
struct StripJob {
    source: Handle,
    chars: Option<Handle>,
    kind: StripKind,
    length: usize,
    byte_len: usize,
    position: TextCursor,
    first_nontrimmed: Option<TextCursor>,
    last_nontrimmed: TextCursor,
    phase: StripPhase,
}

impl StripJob {
    fn new(
        source: Handle,
        chars: Option<Handle>,
        kind: StripKind,
        meter: &Meter<'_>,
    ) -> Result<Self, Error> {
        let source_value = meter.string(source)?;
        Ok(Self {
            source,
            chars,
            kind,
            length: source_value.len() as usize,
            byte_len: source_value.bytes.len(),
            position: TextCursor {
                codepoint: 0,
                byte: 0,
            },
            first_nontrimmed: None,
            last_nontrimmed: TextCursor {
                codepoint: 0,
                byte: 0,
            },
            phase: StripPhase::Scan,
        })
    }

    fn begin_slice(
        &mut self,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let end = TextCursor {
            codepoint: self.length,
            byte: self.byte_len,
        };
        let range = match self.kind {
            StripKind::Left => TextRange {
                start: self.first_nontrimmed.unwrap_or(end),
                end,
            },
            StripKind::Right => TextRange {
                start: TextCursor {
                    codepoint: 0,
                    byte: 0,
                },
                end: self.last_nontrimmed,
            },
            StripKind::Both => match self.first_nontrimmed {
                Some(start) => TextRange {
                    start,
                    end: self.last_nontrimmed,
                },
                None => TextRange {
                    start: TextCursor {
                        codepoint: 0,
                        byte: 0,
                    },
                    end: TextCursor {
                        codepoint: 0,
                        byte: 0,
                    },
                },
            },
        };
        self.phase = StripPhase::Slice(StringSliceJob::new(self.source, range, created, meter)?);
        Ok(())
    }

    fn observe(
        &mut self,
        trimmed: bool,
        width: usize,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if !trimmed {
            self.first_nontrimmed.get_or_insert(self.position);
            self.last_nontrimmed = TextCursor {
                codepoint: self.position.codepoint + 1,
                byte: self.position.byte + width,
            };
        }
        self.position.codepoint += 1;
        self.position.byte += width;
        self.phase = StripPhase::Scan;
        if self.kind == StripKind::Left && !trimmed {
            self.begin_slice(created, meter)?;
        }
        Ok(Progress::Continue)
    }

    fn step(
        &mut self,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match &mut self.phase {
            StripPhase::Slice(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(output) => {
                    self.phase = StripPhase::Done;
                    Ok(Progress::Done(Value::String(output)))
                }
            },
            StripPhase::Membership { job, width } => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(trimmed) => {
                    let width = *width;
                    self.observe(trimmed, width, created, meter)
                }
            },
            StripPhase::Done => Err(Error::internal("strip job has already finished")),
            StripPhase::Scan => {
                if self.position.codepoint == self.length {
                    self.begin_slice(created, meter)?;
                    return Ok(Progress::Continue);
                }
                let (codepoint, width) = meter
                    .string(self.source)?
                    .next_codepoint(self.position.byte)
                    .ok_or_else(|| Error::internal("strip position is invalid"))?;
                meter.work(1)?;
                if let Some(chars) = self.chars {
                    self.phase = StripPhase::Membership {
                        job: CharSetJob::new(chars, codepoint),
                        width,
                    };
                    return Ok(Progress::Continue);
                }
                self.observe(is_whitespace(codepoint), width, created, meter)
            }
        }
    }
}

impl Trace for StripJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.chars.trace_handles(visitor);
        match &self.phase {
            StripPhase::Membership { job, .. } => job.trace_handles(visitor),
            StripPhase::Slice(job) => job.trace_handles(visitor),
            StripPhase::Scan | StripPhase::Done => {}
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum SplitMode {
    Whitespace {
        maxsplit: Option<Handle>,
    },
    Separator {
        separator: Handle,
        maxsplit: Option<Handle>,
    },
    Lines {
        keepends: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WhitespacePhase {
    Skip,
    Field,
}

#[derive(Debug)]
enum SplitPhase {
    Scan,
    Search(SubstringSearchJob),
    Slice(StringSliceJob),
    Append(ListAppendJob),
    Done,
}

#[derive(Debug)]
struct SplitJob {
    source: Handle,
    output: Handle,
    mode: SplitMode,
    length: usize,
    byte_len: usize,
    position: TextCursor,
    piece_start: TextCursor,
    field_start: TextCursor,
    whitespace_phase: WhitespacePhase,
    splits: usize,
    terminal_after_append: bool,
    phase: SplitPhase,
}

impl SplitJob {
    fn new(
        source: Handle,
        mode: SplitMode,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let output = meter.allocate_sequence(SequenceKind::List, 0)?;
        track_created(created, output, meter)?;
        let source_value = meter.string(source)?;
        Ok(Self {
            source,
            output,
            mode,
            length: source_value.len() as usize,
            byte_len: source_value.bytes.len(),
            position: TextCursor {
                codepoint: 0,
                byte: 0,
            },
            piece_start: TextCursor {
                codepoint: 0,
                byte: 0,
            },
            field_start: TextCursor {
                codepoint: 0,
                byte: 0,
            },
            whitespace_phase: WhitespacePhase::Skip,
            splits: 0,
            terminal_after_append: false,
            phase: SplitPhase::Scan,
        })
    }

    fn advance_to(&mut self, position: TextCursor) {
        self.position = position;
    }

    fn begin_slice(
        &mut self,
        end: TextCursor,
        terminal: bool,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let start = match self.mode {
            SplitMode::Whitespace { .. } => self.field_start,
            SplitMode::Separator { .. } | SplitMode::Lines { .. } => self.piece_start,
        };
        self.piece_start = self.position;
        self.terminal_after_append = terminal;
        self.phase = SplitPhase::Slice(StringSliceJob::new(
            self.source,
            TextRange { start, end },
            created,
            meter,
        )?);
        Ok(())
    }

    fn end_cursor(&self) -> TextCursor {
        TextCursor {
            codepoint: self.length,
            byte: self.byte_len,
        }
    }

    fn scan_separator(
        &mut self,
        separator: Handle,
        maxsplit: Option<Handle>,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if count_reached(maxsplit, self.splits, meter)? {
            let end = self.end_cursor();
            self.advance_to(end);
            self.begin_slice(end, true, created, meter)?;
        } else {
            self.phase = SplitPhase::Search(SubstringSearchJob::new(
                self.source,
                separator,
                self.position,
                self.length,
                false,
                meter,
            )?);
        }
        Ok(Progress::Continue)
    }

    fn scan_whitespace(
        &mut self,
        maxsplit: Option<Handle>,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.position.codepoint == self.length {
            if self.whitespace_phase == WhitespacePhase::Field {
                let end = self.end_cursor();
                self.begin_slice(end, true, created, meter)?;
            } else {
                self.phase = SplitPhase::Done;
                return Ok(Progress::Done(Value::List(self.output)));
            }
            return Ok(Progress::Continue);
        }
        let (codepoint, width) = meter
            .string(self.source)?
            .next_codepoint(self.position.byte)
            .ok_or_else(|| Error::internal("whitespace split position is invalid"))?;
        match self.whitespace_phase {
            WhitespacePhase::Skip => {
                if !is_whitespace(codepoint) && count_reached(maxsplit, self.splits, meter)? {
                    self.field_start = self.position;
                    let end = self.end_cursor();
                    self.advance_to(end);
                    self.begin_slice(end, true, created, meter)?;
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                if is_whitespace(codepoint) {
                    self.position.codepoint += 1;
                    self.position.byte += width;
                } else {
                    self.field_start = self.position;
                    self.whitespace_phase = WhitespacePhase::Field;
                }
            }
            WhitespacePhase::Field => {
                meter.work(1)?;
                if is_whitespace(codepoint) {
                    self.whitespace_phase = WhitespacePhase::Skip;
                    self.begin_slice(self.position, false, created, meter)?;
                } else {
                    self.position.codepoint += 1;
                    self.position.byte += width;
                }
            }
        }
        Ok(Progress::Continue)
    }

    fn scan_lines(
        &mut self,
        keepends: bool,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.position.codepoint == self.length {
            if self.piece_start.codepoint < self.length {
                let end = self.end_cursor();
                self.advance_to(end);
                self.begin_slice(end, true, created, meter)?;
            } else {
                self.phase = SplitPhase::Done;
                return Ok(Progress::Done(Value::List(self.output)));
            }
            return Ok(Progress::Continue);
        }
        let (codepoint, width) = meter
            .string(self.source)?
            .next_codepoint(self.position.byte)
            .ok_or_else(|| Error::internal("line split position is invalid"))?;
        meter.work(1)?;
        if !is_line_break(codepoint) {
            self.position.codepoint += 1;
            self.position.byte += width;
            return Ok(Progress::Continue);
        }
        let content_end = self.position;
        let mut after = TextCursor {
            codepoint: self.position.codepoint + 1,
            byte: self.position.byte + width,
        };
        if codepoint == 0x0d
            && let Some((next, next_width)) = meter.string(self.source)?.next_codepoint(after.byte)
        {
            meter.work(1)?;
            if next == 0x0a {
                after.codepoint += 1;
                after.byte += next_width;
            }
        }
        let end = if keepends { after } else { content_end };
        self.advance_to(after);
        self.begin_slice(end, false, created, meter)?;
        Ok(Progress::Continue)
    }

    fn step(
        &mut self,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match &mut self.phase {
            SplitPhase::Search(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(found) => {
                    if let Some(found) = found {
                        self.advance_to(found.end);
                        self.begin_slice(found.start, false, created, meter)?;
                    } else {
                        let end = self.end_cursor();
                        self.advance_to(end);
                        self.begin_slice(end, true, created, meter)?;
                    }
                    Ok(Progress::Continue)
                }
            },
            SplitPhase::Slice(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    self.phase = SplitPhase::Append(ListAppendJob::new(
                        self.output,
                        Value::String(value),
                        meter,
                    )?);
                    Ok(Progress::Continue)
                }
            },
            SplitPhase::Append(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(()) => {
                    self.splits += 1;
                    if self.terminal_after_append {
                        self.phase = SplitPhase::Done;
                        Ok(Progress::Done(Value::List(self.output)))
                    } else {
                        self.phase = SplitPhase::Scan;
                        Ok(Progress::Continue)
                    }
                }
            },
            SplitPhase::Done => Err(Error::internal("split job has already finished")),
            SplitPhase::Scan => match self.mode {
                SplitMode::Whitespace { maxsplit } => {
                    self.scan_whitespace(maxsplit, created, meter)
                }
                SplitMode::Separator {
                    separator,
                    maxsplit,
                } => self.scan_separator(separator, maxsplit, created, meter),
                SplitMode::Lines { keepends } => self.scan_lines(keepends, created, meter),
            },
        }
    }

    fn abort(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let SplitPhase::Append(job) = std::mem::replace(&mut self.phase, SplitPhase::Done) {
            job.abort(meter)?;
        }
        Ok(())
    }
}

impl Trace for SplitJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.output.trace_handles(visitor);
        if let SplitMode::Separator { separator, .. } = self.mode {
            separator.trace_handles(visitor);
        }
        match &self.phase {
            SplitPhase::Search(job) => job.trace_handles(visitor),
            SplitPhase::Slice(job) => job.trace_handles(visitor),
            SplitPhase::Append(job) => job.trace_handles(visitor),
            SplitPhase::Scan | SplitPhase::Done => {}
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CopyPart {
    source: Handle,
    position: usize,
    end: usize,
}

impl CopyPart {
    fn step(&mut self, output: Handle, meter: &mut Meter<'_>) -> Result<bool, Error> {
        if self.position == self.end {
            return Ok(true);
        }
        let mut chunk = [0_u8; 4];
        let width = {
            let source = meter.string(self.source)?;
            let (_, width) = source
                .next_codepoint(self.position)
                .ok_or_else(|| Error::internal("text copy position is invalid"))?;
            if self.position + width > self.end {
                return Err(Error::internal("text copy crosses a codepoint boundary"));
            }
            chunk[..width].copy_from_slice(&source.bytes[self.position..self.position + width]);
            width
        };
        meter.work(1)?;
        meter
            .string_mut(output)?
            .bytes
            .extend_from_slice(&chunk[..width]);
        self.position += width;
        Ok(self.position == self.end)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JoinPhase {
    Measure,
    Write,
    Done,
}

#[derive(Debug)]
struct JoinJob {
    separator: Handle,
    source: Value,
    output: Option<Handle>,
    length: usize,
    measured: usize,
    source_byte: usize,
    total_codepoints: u64,
    total_bytes: usize,
    written: usize,
    write_source_byte: usize,
    separator_pending: bool,
    part: Option<CopyPart>,
    phase: JoinPhase,
}

impl JoinJob {
    fn new(separator: Handle, source: Value, meter: &Meter<'_>) -> Result<Self, Error> {
        let length = match source {
            Value::String(handle) => meter.string(handle)?.len() as usize,
            Value::List(handle) | Value::Tuple(handle) => meter.sequence(handle)?.elements.len(),
            Value::Dict(handle) => meter.dict(handle)?.entries.len(),
            _ => {
                return Err(Error::type_error(
                    "str.join expects a string, list, tuple, or dict",
                ));
            }
        };
        Ok(Self {
            separator,
            source,
            output: None,
            length,
            measured: 0,
            source_byte: 0,
            total_codepoints: 0,
            total_bytes: 0,
            written: 0,
            write_source_byte: 0,
            separator_pending: false,
            part: None,
            phase: JoinPhase::Measure,
        })
    }

    fn item(
        &self,
        index: usize,
        byte_position: usize,
        meter: &Meter<'_>,
    ) -> Result<CopyPart, Error> {
        let part = match self.source {
            Value::String(source) => {
                let (_, width) = meter
                    .string(source)?
                    .next_codepoint(byte_position)
                    .ok_or_else(|| Error::internal("join string position is invalid"))?;
                CopyPart {
                    source,
                    position: byte_position,
                    end: byte_position + width,
                }
            }
            Value::List(source) | Value::Tuple(source) => {
                let value = meter.sequence(source)?.elements[index];
                let handle = value
                    .as_string()
                    .ok_or_else(|| Error::type_error("str.join items must be strings"))?;
                CopyPart {
                    source: handle,
                    position: 0,
                    end: meter.string(handle)?.bytes.len(),
                }
            }
            Value::Dict(source) => {
                let value = meter.dict(source)?.entries[index].key;
                let handle = value
                    .as_string()
                    .ok_or_else(|| Error::type_error("str.join items must be strings"))?;
                CopyPart {
                    source: handle,
                    position: 0,
                    end: meter.string(handle)?.bytes.len(),
                }
            }
            _ => return Err(Error::internal("join source is invalid")),
        };
        Ok(part)
    }

    fn add_size(&mut self, codepoints: u64, bytes: usize, meter: &Meter<'_>) -> Result<(), Error> {
        self.total_codepoints = self
            .total_codepoints
            .checked_add(codepoints)
            .ok_or_else(|| Error::internal("join text length overflow"))?;
        self.total_bytes = self
            .total_bytes
            .checked_add(bytes)
            .ok_or_else(|| Error::internal("join byte length overflow"))?;
        meter.check_text_codepoints(self.total_codepoints)
    }

    fn measure(
        &mut self,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if self.measured == self.length {
            let output = meter.allocate_string(self.total_bytes)?;
            track_created(created, output, meter)?;
            meter.string_mut(output)?.codepoints = self.total_codepoints;
            self.output = Some(output);
            self.phase = JoinPhase::Write;
            return Ok(());
        }
        let part = self.item(self.measured, self.source_byte, meter)?;
        meter.work(1)?;
        if self.measured != 0 {
            let separator = meter.string(self.separator)?;
            self.add_size(separator.len(), separator.bytes.len(), meter)?;
        }
        let item = meter.string(part.source)?;
        let codepoints = if matches!(self.source, Value::String(_)) {
            1
        } else {
            item.len()
        };
        self.add_size(codepoints, part.end - part.position, meter)?;
        self.source_byte = part.end;
        self.measured += 1;
        Ok(())
    }

    fn write(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let output = self
            .output
            .ok_or_else(|| Error::internal("join output is missing"))?;
        if self.written == self.length && self.part.is_none() {
            self.phase = JoinPhase::Done;
            return Ok(Progress::Done(Value::String(output)));
        }
        if self.part.is_none() {
            if self.separator_pending {
                self.part = Some(CopyPart {
                    source: self.separator,
                    position: 0,
                    end: meter.string(self.separator)?.bytes.len(),
                });
                self.separator_pending = false;
            } else {
                let part = self.item(self.written, self.write_source_byte, meter)?;
                self.write_source_byte = part.end;
                self.written += 1;
                self.separator_pending = self.written < self.length;
                self.part = Some(part);
            }
        }
        let part = self.part.as_mut().unwrap();
        if part.step(output, meter)? {
            self.part = None;
        }
        Ok(Progress::Continue)
    }

    fn step(
        &mut self,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match self.phase {
            JoinPhase::Measure => {
                self.measure(created, meter)?;
                Ok(Progress::Continue)
            }
            JoinPhase::Write => self.write(meter),
            JoinPhase::Done => Err(Error::internal("join job has already finished")),
        }
    }
}

impl Trace for JoinJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.separator.trace_handles(visitor);
        self.source.trace_handles(visitor);
        self.output.trace_handles(visitor);
        if let Some(part) = self.part {
            part.source.trace_handles(visitor);
        }
    }
}

#[derive(Debug)]
enum FindPhase {
    Prepare,
    Seek { byte: usize, remaining: usize },
    Search(SubstringSearchJob),
    Done,
}

#[derive(Debug)]
struct FindJob {
    target: Handle,
    needle: Handle,
    start: usize,
    stop: usize,
    empty_out_of_range: bool,
    phase: FindPhase,
}

impl FindJob {
    fn new(
        target: Handle,
        needle: Handle,
        start: Option<Value>,
        stop: Option<Value>,
        meter: &Meter<'_>,
    ) -> Result<Self, Error> {
        let length = meter.string(target)?.len() as usize;
        let start = start
            .map(|value| integer_or_none(value, meter))
            .transpose()?
            .flatten();
        let stop = stop
            .map(|value| integer_or_none(value, meter))
            .transpose()?
            .flatten();
        let empty_out_of_range = start.is_some_and(|value| value > length as i128);
        let normalize = |value: Option<i128>, default: i128| {
            let mut value = value.unwrap_or(default);
            if value < 0 {
                value += length as i128;
            }
            value.clamp(0, length as i128) as usize
        };
        let start = normalize(start, 0);
        let stop = normalize(stop, length as i128);
        Ok(Self {
            target,
            needle,
            start,
            stop,
            empty_out_of_range,
            phase: FindPhase::Prepare,
        })
    }

    fn step(
        &mut self,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match &mut self.phase {
            FindPhase::Prepare => {
                let needle_len = meter.string(self.needle)?.len() as usize;
                if needle_len == 0 {
                    let found =
                        (!self.empty_out_of_range && self.start <= self.stop).then_some(self.start);
                    self.phase = FindPhase::Done;
                    return Ok(Progress::Done(allocate_integer(found, created, meter)?));
                }
                self.phase = FindPhase::Seek {
                    byte: 0,
                    remaining: self.start,
                };
                Ok(Progress::Continue)
            }
            FindPhase::Seek { byte, remaining } => {
                if *remaining == 0 {
                    self.phase = FindPhase::Search(SubstringSearchJob::new(
                        self.target,
                        self.needle,
                        TextCursor {
                            codepoint: self.start,
                            byte: *byte,
                        },
                        self.stop,
                        false,
                        meter,
                    )?);
                    return Ok(Progress::Continue);
                }
                let width = meter
                    .string(self.target)?
                    .next_codepoint(*byte)
                    .map(|(_, width)| width)
                    .ok_or_else(|| Error::internal("find seek position is invalid"))?;
                meter.work(1)?;
                *byte += width;
                *remaining -= 1;
                Ok(Progress::Continue)
            }
            FindPhase::Search(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(found) => {
                    let found = found.map(|found| found.start.codepoint);
                    self.phase = FindPhase::Done;
                    Ok(Progress::Done(allocate_integer(found, created, meter)?))
                }
            },
            FindPhase::Done => Err(Error::internal("find job has already finished")),
        }
    }
}

impl Trace for FindJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.target.trace_handles(visitor);
        self.needle.trace_handles(visitor);
        if let FindPhase::Search(job) = &self.phase {
            job.trace_handles(visitor);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum CopyAfter {
    Finish,
    Replace { next: SearchMatch },
    EmptyBoundary,
}

#[derive(Debug, Clone, Copy)]
enum WriteAfter {
    Search { next: SearchMatch },
    Empty,
}

#[derive(Debug)]
enum ReplacePhase {
    Scan,
    Search(SubstringSearchJob),
    CopySource { end_byte: usize, after: CopyAfter },
    WriteNew { position: usize, after: WriteAfter },
    Done,
}

#[derive(Debug)]
struct ReplaceJob {
    source: Handle,
    old: Handle,
    new: Handle,
    output: Handle,
    count: Option<Handle>,
    length: usize,
    byte_len: usize,
    position: TextCursor,
    replacements: usize,
    empty_insert_pending: bool,
    phase: ReplacePhase,
}

impl ReplaceJob {
    fn new(
        source: Handle,
        old: Handle,
        new: Handle,
        count: Option<Handle>,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let output = meter.allocate_string(0)?;
        track_created(created, output, meter)?;
        let source_value = meter.string(source)?;
        let empty_insert_pending = meter.string(old)?.is_empty();
        Ok(Self {
            source,
            old,
            new,
            output,
            count,
            length: source_value.len() as usize,
            byte_len: source_value.bytes.len(),
            position: TextCursor {
                codepoint: 0,
                byte: 0,
            },
            replacements: 0,
            empty_insert_pending,
            phase: ReplacePhase::Scan,
        })
    }

    fn finish_write(&mut self, after: WriteAfter) {
        match after {
            WriteAfter::Search { next } => {
                self.position = next.end;
                self.replacements += 1;
                self.phase = ReplacePhase::Scan;
            }
            WriteAfter::Empty => {
                self.replacements += 1;
                self.empty_insert_pending = false;
                self.phase = ReplacePhase::Scan;
            }
        }
    }

    fn step(
        &mut self,
        _created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match &mut self.phase {
            ReplacePhase::Search(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(found) => {
                    let (end_byte, after) = match found {
                        Some(found) => (found.start.byte, CopyAfter::Replace { next: found }),
                        None => (self.byte_len, CopyAfter::Finish),
                    };
                    self.phase = ReplacePhase::CopySource { end_byte, after };
                    Ok(Progress::Continue)
                }
            },
            ReplacePhase::CopySource { end_byte, after } => {
                if self.position.byte == *end_byte {
                    let after = *after;
                    match after {
                        CopyAfter::Finish => {
                            self.phase = ReplacePhase::Done;
                            return Ok(Progress::Done(Value::String(self.output)));
                        }
                        CopyAfter::Replace { next } => {
                            self.phase = ReplacePhase::WriteNew {
                                position: 0,
                                after: WriteAfter::Search { next },
                            };
                        }
                        CopyAfter::EmptyBoundary => {
                            self.empty_insert_pending = true;
                            self.phase = ReplacePhase::Scan;
                        }
                    }
                    return Ok(Progress::Continue);
                }
                let byte = meter.string(self.source)?.bytes[self.position.byte];
                meter.write_render_byte(self.output, byte)?;
                if byte & 0xc0 != 0x80 {
                    self.position.codepoint += 1;
                }
                self.position.byte += 1;
                Ok(Progress::Continue)
            }
            ReplacePhase::WriteNew { position, after } => {
                if *position == meter.string(self.new)?.bytes.len() {
                    let after = *after;
                    self.finish_write(after);
                    return Ok(Progress::Continue);
                }
                let byte = meter.string(self.new)?.bytes[*position];
                meter.write_render_byte(self.output, byte)?;
                *position += 1;
                Ok(Progress::Continue)
            }
            ReplacePhase::Done => Err(Error::internal("replace job has already finished")),
            ReplacePhase::Scan => {
                if meter.string(self.old)?.is_empty() {
                    if self.empty_insert_pending
                        && !count_reached(self.count, self.replacements, meter)?
                    {
                        self.phase = ReplacePhase::WriteNew {
                            position: 0,
                            after: WriteAfter::Empty,
                        };
                    } else if self.position.codepoint < self.length {
                        let end_byte = self.position.byte
                            + meter
                                .string(self.source)?
                                .next_codepoint(self.position.byte)
                                .map(|(_, width)| width)
                                .ok_or_else(|| {
                                    Error::internal("empty replacement position is invalid")
                                })?;
                        self.phase = ReplacePhase::CopySource {
                            end_byte,
                            after: CopyAfter::EmptyBoundary,
                        };
                    } else {
                        self.phase = ReplacePhase::Done;
                        return Ok(Progress::Done(Value::String(self.output)));
                    }
                    return Ok(Progress::Continue);
                }
                if count_reached(self.count, self.replacements, meter)? {
                    self.phase = ReplacePhase::CopySource {
                        end_byte: self.byte_len,
                        after: CopyAfter::Finish,
                    };
                } else {
                    self.phase = ReplacePhase::Search(SubstringSearchJob::new(
                        self.source,
                        self.old,
                        self.position,
                        self.length,
                        false,
                        meter,
                    )?);
                }
                Ok(Progress::Continue)
            }
        }
    }
}

impl Trace for ReplaceJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.old.trace_handles(visitor);
        self.new.trace_handles(visitor);
        self.output.trace_handles(visitor);
        if let ReplacePhase::Search(job) = &self.phase {
            job.trace_handles(visitor);
        }
    }
}

#[derive(Debug)]
enum PartitionPhase {
    Search(SubstringSearchJob),
    Slice(StringSliceJob),
    Write,
    Done,
}

#[derive(Debug)]
struct PartitionJob {
    source: Handle,
    separator: Handle,
    output: Handle,
    keep_last: bool,
    ranges: [TextRange; 3],
    written: usize,
    phase: PartitionPhase,
}

impl PartitionJob {
    fn new(
        source: Handle,
        separator: Handle,
        keep_last: bool,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        if meter.string(separator)?.is_empty() {
            return Err(Error::type_error("partition separator cannot be empty"));
        }
        let output = meter.allocate_sequence(SequenceKind::Tuple, 3)?;
        track_created(created, output, meter)?;
        let origin = TextCursor {
            codepoint: 0,
            byte: 0,
        };
        let empty = TextRange {
            start: origin,
            end: origin,
        };
        let length = meter.string(source)?.len() as usize;
        Ok(Self {
            source,
            separator,
            output,
            keep_last,
            ranges: [empty; 3],
            written: 0,
            phase: PartitionPhase::Search(SubstringSearchJob::new(
                source, separator, origin, length, keep_last, meter,
            )?),
        })
    }

    fn prepare_ranges(
        &mut self,
        found: Option<SearchMatch>,
        meter: &Meter<'_>,
    ) -> Result<(), Error> {
        let source = meter.string(self.source)?;
        let end = TextCursor {
            codepoint: source.len() as usize,
            byte: source.bytes.len(),
        };
        let origin = TextCursor {
            codepoint: 0,
            byte: 0,
        };
        let empty = TextRange {
            start: origin,
            end: origin,
        };
        self.ranges = match found {
            Some(found) => [
                TextRange {
                    start: origin,
                    end: found.start,
                },
                TextRange {
                    start: found.start,
                    end: found.end,
                },
                TextRange {
                    start: found.end,
                    end,
                },
            ],
            None if self.keep_last => [empty, empty, TextRange { start: origin, end }],
            None => [TextRange { start: origin, end }, empty, empty],
        };
        Ok(())
    }

    fn step(
        &mut self,
        created: &mut MeteredVec<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        match &mut self.phase {
            PartitionPhase::Search(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(found) => {
                    self.prepare_ranges(found, meter)?;
                    self.phase = PartitionPhase::Write;
                    Ok(Progress::Continue)
                }
            },
            PartitionPhase::Slice(job) => match job.step(meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(value) => {
                    meter.work(1)?;
                    meter
                        .sequence_mut(self.output)?
                        .elements
                        .push(Value::String(value));
                    self.written += 1;
                    self.phase = PartitionPhase::Write;
                    Ok(Progress::Continue)
                }
            },
            PartitionPhase::Write => {
                if self.written == 3 {
                    self.phase = PartitionPhase::Done;
                    return Ok(Progress::Done(Value::Tuple(self.output)));
                }
                self.phase = PartitionPhase::Slice(StringSliceJob::new(
                    self.source,
                    self.ranges[self.written],
                    created,
                    meter,
                )?);
                Ok(Progress::Continue)
            }
            PartitionPhase::Done => Err(Error::internal("partition job has already finished")),
        }
    }
}

impl Trace for PartitionJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
        self.separator.trace_handles(visitor);
        self.output.trace_handles(visitor);
        match &self.phase {
            PartitionPhase::Search(job) => job.trace_handles(visitor),
            PartitionPhase::Slice(job) => job.trace_handles(visitor),
            PartitionPhase::Write | PartitionPhase::Done => {}
        }
    }
}

#[derive(Debug)]
enum StringOperation {
    Strip(StripJob),
    Split(SplitJob),
    Join(JoinJob),
    Find(FindJob),
    Replace(ReplaceJob),
    Partition(PartitionJob),
}

#[derive(Debug)]
pub struct StringMethodJob {
    operation: StringOperation,
    created: MeteredVec<Handle>,
    finished: bool,
}

impl StringMethodJob {
    pub fn strip(
        source: Handle,
        chars: Option<Value>,
        kind: crate::isa::NativeMethod,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let chars = match chars {
            None | Some(Value::None) => None,
            Some(Value::String(handle)) => Some(handle),
            Some(_) => return Err(Error::type_error("strip chars must be a string or None")),
        };
        let kind = match kind {
            crate::isa::NativeMethod::StringStrip => StripKind::Both,
            crate::isa::NativeMethod::StringLstrip => StripKind::Left,
            crate::isa::NativeMethod::StringRstrip => StripKind::Right,
            _ => return Err(Error::internal("invalid strip method")),
        };
        Ok(Self {
            operation: StringOperation::Strip(StripJob::new(source, chars, kind, meter)?),
            created: MeteredVec::default(),
            finished: false,
        })
    }

    pub fn split(
        source: Handle,
        separator: Option<Value>,
        maxsplit: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let maxsplit = optional_count(maxsplit, meter)?;
        let mode = match separator {
            None | Some(Value::None) => SplitMode::Whitespace { maxsplit },
            Some(Value::String(separator)) => {
                if meter.string(separator)?.is_empty() {
                    return Err(Error::type_error("split separator cannot be empty"));
                }
                SplitMode::Separator {
                    separator,
                    maxsplit,
                }
            }
            Some(_) => {
                return Err(Error::type_error(
                    "split separator must be a string or None",
                ));
            }
        };
        let mut created = MeteredVec::default();
        let operation = SplitJob::new(source, mode, &mut created, meter)?;
        Ok(Self {
            operation: StringOperation::Split(operation),
            created,
            finished: false,
        })
    }

    pub fn splitlines(
        source: Handle,
        keepends: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let keepends = match keepends {
            None | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) => true,
            Some(_) => return Err(Error::type_error("splitlines keepends must be a bool")),
        };
        let mut created = MeteredVec::default();
        let operation = SplitJob::new(source, SplitMode::Lines { keepends }, &mut created, meter)?;
        Ok(Self {
            operation: StringOperation::Split(operation),
            created,
            finished: false,
        })
    }

    pub fn join(source: Handle, values: Value, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        Ok(Self {
            operation: StringOperation::Join(JoinJob::new(source, values, meter)?),
            created: MeteredVec::default(),
            finished: false,
        })
    }

    pub fn find(
        source: Handle,
        needle: Value,
        start: Option<Value>,
        stop: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let needle = needle
            .as_string()
            .ok_or_else(|| Error::type_error("find substring must be a string"))?;
        Ok(Self {
            operation: StringOperation::Find(FindJob::new(source, needle, start, stop, meter)?),
            created: MeteredVec::default(),
            finished: false,
        })
    }

    pub fn replace(
        source: Handle,
        old: Value,
        new: Value,
        count: Option<Value>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let old = old
            .as_string()
            .ok_or_else(|| Error::type_error("replace old must be a string"))?;
        let new = new
            .as_string()
            .ok_or_else(|| Error::type_error("replace new must be a string"))?;
        let count = optional_count(count, meter)?;
        let mut created = MeteredVec::default();
        let operation = ReplaceJob::new(source, old, new, count, &mut created, meter)?;
        Ok(Self {
            operation: StringOperation::Replace(operation),
            created,
            finished: false,
        })
    }

    pub fn partition(
        source: Handle,
        separator: Value,
        keep_last: bool,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        meter.work(1)?;
        let separator = separator
            .as_string()
            .ok_or_else(|| Error::type_error("partition separator must be a string"))?;
        let mut created = MeteredVec::default();
        let operation = PartitionJob::new(source, separator, keep_last, &mut created, meter)?;
        Ok(Self {
            operation: StringOperation::Partition(operation),
            created,
            finished: false,
        })
    }

    pub(crate) fn created_len(&self) -> usize {
        self.created.len()
    }

    pub fn take_created(&mut self) -> Option<CreatedObjects> {
        if self.created.is_empty() && !self.created.has_receipt() {
            return None;
        }
        let (handles, receipt) = std::mem::take(&mut self.created).into_parts();
        Some(CreatedObjects { handles, receipt })
    }

    pub fn step(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("string method job has already finished"));
        }
        let progress = match &mut self.operation {
            StringOperation::Strip(job) => job.step(&mut self.created, meter),
            StringOperation::Split(job) => job.step(&mut self.created, meter),
            StringOperation::Join(job) => job.step(&mut self.created, meter),
            StringOperation::Find(job) => job.step(&mut self.created, meter),
            StringOperation::Replace(job) => job.step(&mut self.created, meter),
            StringOperation::Partition(job) => job.step(&mut self.created, meter),
        }?;
        if matches!(progress, Progress::Done(_)) {
            self.finished = true;
        }
        Ok(progress)
    }

    pub fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let StringOperation::Split(job) = &mut self.operation {
            job.abort(meter)?;
        }
        let (handles, receipt) = self.created.into_parts();
        let mut result = Ok(());
        for handle in handles {
            if let Err(error) = meter.release(handle) {
                result = Err(error);
            }
        }
        if let Some(receipt) = receipt {
            meter.release_scratch(receipt);
        }
        result
    }
}

impl Trace for StringMethodJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        for handle in self.created.iter() {
            handle.trace_handles(visitor);
        }
        match &self.operation {
            StringOperation::Strip(job) => job.trace_handles(visitor),
            StringOperation::Split(job) => job.trace_handles(visitor),
            StringOperation::Join(job) => job.trace_handles(visitor),
            StringOperation::Find(job) => job.trace_handles(visitor),
            StringOperation::Replace(job) => job.trace_handles(visitor),
            StringOperation::Partition(job) => job.trace_handles(visitor),
        }
    }
}
