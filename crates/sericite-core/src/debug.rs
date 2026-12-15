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

#[derive(Debug, Default)]
struct DebugControl {
    positions: Vec<DebugPosition>,
    receipts: Vec<AllocationReceipt>,
}

impl DebugControl {
    fn add(&mut self, position: DebugPosition, meter: &mut Meter<'_>) -> Result<(), Error> {
        for existing in &self.positions {
            meter.work(1)?;
            if *existing == position {
                return Ok(());
            }
        }
        let receipt =
            meter.allocate_scratch(32 + position.path.as_ref().map_or(0, String::len) as u64)?;
        self.positions.push(position);
        self.receipts.push(receipt);
        Ok(())
    }

    fn remove(&mut self, position: &DebugPosition, meter: &mut Meter<'_>) -> Result<(), Error> {
        for index in 0..self.positions.len() {
            meter.work(1)?;
            if self.positions[index] == *position {
                self.positions.remove(index);
                let receipt = self.receipts.remove(index);
                meter.release_scratch(receipt);
                return Ok(());
            }
        }
        Ok(())
    }

    fn dispose(&mut self, meter: &mut Meter<'_>) {
        for receipt in self.receipts.drain(..) {
            meter.release_scratch(receipt);
        }
    }

    fn hit(
        &self,
        main: Option<ProgramId>,
        active: ProgramId,
        metadata_path: &str,
        line: u32,
    ) -> Option<DebugPosition> {
        for position in &self.positions {
            if position.line != line {
                continue;
            }
            match &position.path {
                None if main != Some(active) => continue,
                Some(path) if path != metadata_path => continue,
                _ => return Some(position.clone()),
            }
        }
        None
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

    pub fn positions(&self, target: Handle) -> Vec<DebugPosition> {
        self.entries
            .get(&target)
            .map(|control| control.positions.clone())
            .unwrap_or_default()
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
