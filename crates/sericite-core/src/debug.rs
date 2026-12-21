use std::collections::HashMap;

use crate::accounting::{AllocationReceipt, Meter};
use crate::error::Error;
use crate::heap::Handle;
use crate::program::ProgramId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugPosition {
    pub line: u32,
    pub path: Option<String>,
}

impl DebugPosition {
    pub fn new(line: u32, path: Option<String>) -> Self {
        Self { line, path }
    }
}

#[derive(Debug)]
struct DebugEntry {
    order: u64,
    receipt: AllocationReceipt,
}

#[derive(Debug, Default)]
struct DebugLine {
    main: Option<DebugEntry>,
    paths: HashMap<String, DebugEntry>,
}

impl DebugLine {
    fn contains(&self, path: Option<&str>) -> bool {
        match path {
            None => self.main.is_some(),
            Some(path) => self.paths.contains_key(path),
        }
    }

    fn is_empty(&self) -> bool {
        self.main.is_none() && self.paths.is_empty()
    }

    fn dispose(&mut self, meter: &mut Meter<'_>) {
        if let Some(entry) = self.main.take() {
            meter.release_scratch(entry.receipt);
        }
        for (_, entry) in self.paths.drain() {
            meter.release_scratch(entry.receipt);
        }
    }
}

#[derive(Debug, Default)]
struct DebugControl {
    lines: HashMap<u32, DebugLine>,
    next_order: u64,
}

impl DebugControl {
    fn add(&mut self, position: DebugPosition, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self
            .lines
            .get(&position.line)
            .is_some_and(|line| line.contains(position.path.as_deref()))
        {
            return Ok(());
        }
        let next_order = self
            .next_order
            .checked_add(1)
            .ok_or_else(|| Error::internal("breakpoint order overflow"))?;
        let receipt =
            meter.allocate_scratch(32 + position.path.as_ref().map_or(0, String::len) as u64)?;
        let order = self.next_order;
        let DebugPosition { line, path } = position;
        let control = self.lines.entry(line).or_default();
        let entry = DebugEntry { order, receipt };
        match path {
            None => control.main = Some(entry),
            Some(path) => {
                control.paths.insert(path, entry);
            }
        }
        self.next_order = next_order;
        Ok(())
    }

    fn remove(&mut self, position: &DebugPosition, meter: &mut Meter<'_>) -> Result<(), Error> {
        let Some(control) = self.lines.get_mut(&position.line) else {
            return Ok(());
        };
        let entry = match position.path.as_deref() {
            None => control.main.take(),
            Some(path) => control.paths.remove(path),
        };
        let empty = control.is_empty();
        if let Some(entry) = entry {
            meter.release_scratch(entry.receipt);
        }
        if empty {
            self.lines.remove(&position.line);
        }
        Ok(())
    }

    fn dispose(&mut self, meter: &mut Meter<'_>) {
        for (_, mut line) in self.lines.drain() {
            line.dispose(meter);
        }
    }

    fn positions(&self, meter: &mut Meter<'_>) -> Result<Vec<DebugPosition>, Error> {
        let mut positions = Vec::new();
        for (&line, control) in &self.lines {
            if let Some(entry) = &control.main {
                positions.push((entry.order, DebugPosition::new(line, None)));
            }
            for (path, entry) in &control.paths {
                positions.push((entry.order, DebugPosition::new(line, Some(path.clone()))));
            }
        }
        let sort_rounds = if positions.len() <= 1 {
            0
        } else {
            usize::BITS - (positions.len() - 1).leading_zeros()
        };
        let sort_work = (positions.len() as u64)
            .checked_mul(u64::from(sort_rounds))
            .ok_or_else(|| Error::internal("breakpoint sort work overflow"))?;
        meter.work(sort_work)?;
        positions.sort_unstable_by_key(|(order, _)| *order);
        for _ in &positions {
            meter.work(1)?;
        }
        Ok(positions
            .into_iter()
            .map(|(_, position)| position)
            .collect())
    }

    fn hit(
        &self,
        main: Option<ProgramId>,
        active: ProgramId,
        metadata_path: &str,
        line: u32,
    ) -> Option<DebugPosition> {
        let control = self.lines.get(&line)?;
        let main_entry = if main == Some(active) {
            control.main.as_ref()
        } else {
            None
        };
        let path_entry = control.paths.get(metadata_path);
        match (main_entry, path_entry) {
            (Some(main), Some(path)) if path.order < main.order => {
                Some(DebugPosition::new(line, Some(metadata_path.to_owned())))
            }
            (Some(_), Some(_)) | (Some(_), None) => Some(DebugPosition::new(line, None)),
            (None, Some(_)) => Some(DebugPosition::new(line, Some(metadata_path.to_owned()))),
            (None, None) => None,
        }
    }
}

#[derive(Debug, Default)]
pub struct DebugRegistry {
    entries: HashMap<Handle, DebugControl>,
}

impl DebugRegistry {
    pub fn add(
        &mut self,
        target: Handle,
        position: DebugPosition,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        self.entries.entry(target).or_default().add(position, meter)
    }

    pub fn remove(
        &mut self,
        target: Handle,
        position: &DebugPosition,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        if let Some(control) = self.entries.get_mut(&target) {
            control.remove(position, meter)?;
        }
        Ok(())
    }

    pub fn dispose_target(&mut self, target: Handle, meter: &mut Meter<'_>) {
        if let Some(mut control) = self.entries.remove(&target) {
            control.dispose(meter);
        }
    }

    pub fn positions(
        &self,
        target: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Vec<DebugPosition>, Error> {
        match self.entries.get(&target) {
            Some(control) => control.positions(meter),
            None => Ok(Vec::new()),
        }
    }

    pub fn hit(
        &self,
        target: Handle,
        main: Option<ProgramId>,
        active: ProgramId,
        metadata_path: &str,
        line: u32,
    ) -> Option<DebugPosition> {
        self.entries
            .get(&target)
            .and_then(|control| control.hit(main, active, metadata_path, line))
    }
}
