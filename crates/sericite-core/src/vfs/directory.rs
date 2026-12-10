use std::cmp::Ordering;

use crate::accounting::{AllocationReceipt, Meter};
use crate::error::{Error, ErrorKind, ResourceKind};
use crate::heap::Handle;
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::{SequenceKind, Value};

use super::path::{PathClassifier, PathRelation};
use super::{
    NormalizedPath, PathNormalizeJob, PreparedWorkspaceDirectoryBatch, WorkspaceDirectory,
    WorkspaceDirectoryBatch,
};

#[derive(Debug)]
pub(crate) struct MakeDirJob {
    workspace: Option<Handle>,
    normalizer: Option<PathNormalizeJob>,
    path: Option<NormalizedPath>,
    classifier: PathClassifier,
    prefix: usize,
    prepared: Option<PreparedWorkspaceDirectoryBatch>,
    pending: Option<WorkspaceDirectory>,
    copy_position: usize,
    projected_storage: u64,
    reserved_capacity: Option<usize>,
}

impl MakeDirJob {
    pub(crate) fn new(source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Ok(Self {
            workspace: None,
            normalizer: Some(PathNormalizeJob::new(source, meter)?),
            path: None,
            classifier: PathClassifier::default(),
            prefix: 0,
            prepared: None,
            pending: None,
            copy_position: 0,
            projected_storage: 0,
            reserved_capacity: None,
        })
    }

    fn prepare(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?;
        let capacity = path.components.len();
        let requested = size_of::<WorkspaceDirectoryBatch>() as u64
            + capacity as u64 * size_of::<WorkspaceDirectory>() as u64;
        let mut receipt = meter.allocate_scratch(requested)?;
        let mut directories = Vec::new();
        if directories.try_reserve_exact(capacity).is_err() {
            meter.release_scratch(receipt);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "workspace directory allocation failed",
            ));
        }
        let actual = size_of::<WorkspaceDirectoryBatch>() as u64
            + directories.capacity() as u64 * size_of::<WorkspaceDirectory>() as u64;
        if actual > requested
            && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
        {
            meter.release_scratch(receipt);
            return Err(error);
        }
        self.projected_storage = meter
            .workspace(
                self.workspace
                    .ok_or_else(|| Error::internal("workspace handle is missing"))?,
            )?
            .storage_octets;
        self.prepared = Some(PreparedWorkspaceDirectoryBatch {
            batch: WorkspaceDirectoryBatch { directories },
            receipt,
        });
        Ok(())
    }

    fn start_directory(&mut self, length: usize, meter: &mut Meter<'_>) -> Result<(), Error> {
        let receipt = &mut self
            .prepared
            .as_mut()
            .ok_or_else(|| Error::internal("prepared workspace directories are missing"))?
            .receipt;
        meter.grow_scratch(receipt, length as u64)?;
        let mut path = Vec::new();
        if path.try_reserve_exact(length).is_err() {
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "workspace directory path allocation failed",
            ));
        }
        if path.capacity() > length {
            meter.grow_scratch(receipt, (path.capacity() - length) as u64)?;
        }
        self.pending = Some(WorkspaceDirectory { path });
        self.copy_position = 0;
        Ok(())
    }

    pub(crate) fn step(
        &mut self,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        self.workspace = Some(workspace);
        if let Some(normalizer) = &mut self.normalizer
            && let Progress::Done(path) = normalizer.step(meter)?
        {
            self.normalizer = None;
            self.path = Some(path);
        }
        if self.normalizer.is_some() {
            return Ok(Progress::Continue);
        }
        if self.prepared.is_none() {
            if self
                .path
                .as_ref()
                .ok_or_else(|| Error::internal("normalized workspace path is missing"))?
                .bytes
                == b"/"
            {
                return Err(Error::new(
                    ErrorKind::FileExists,
                    "directory already exists",
                ));
            }
            self.prepare(meter)?;
            return Ok(Progress::Continue);
        }
        let prefix_count = self
            .path
            .as_ref()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?
            .components
            .len();
        if self.prefix < prefix_count {
            let prefix_len = self
                .path
                .as_ref()
                .unwrap()
                .components
                .get(self.prefix + 1)
                .copied()
                .unwrap_or(self.path.as_ref().unwrap().bytes.len());
            if let Some(pending) = &mut self.pending {
                if self.copy_position < prefix_len {
                    let byte = self.path.as_ref().unwrap().bytes[self.copy_position];
                    meter.work(1)?;
                    pending.path.push(byte);
                    self.copy_position += 1;
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                let pending = self.pending.take().unwrap();
                self.projected_storage = self
                    .projected_storage
                    .checked_add(pending.storage_octets())
                    .ok_or_else(|| Error::internal("workspace directory storage overflow"))?;
                self.prepared
                    .as_mut()
                    .unwrap()
                    .batch
                    .directories
                    .push(pending);
                self.prefix += 1;
                self.classifier = PathClassifier::default();
                return Ok(Progress::Continue);
            }
            let relation = self.classifier.step(
                &self.path.as_ref().unwrap().bytes[..prefix_len],
                workspace,
                meter,
            )?;
            let Progress::Done(relation) = relation else {
                return Ok(Progress::Continue);
            };
            match relation {
                PathRelation::File(_) if self.prefix + 1 == prefix_count => {
                    Err(Error::new(ErrorKind::FileExists, "path already exists"))
                }
                PathRelation::File(_) | PathRelation::ParentFile => Err(Error::new(
                    ErrorKind::NotDirectory,
                    "a parent path is not a directory",
                )),
                PathRelation::Directory if self.prefix + 1 == prefix_count => {
                    Err(Error::new(ErrorKind::FileExists, "path already exists"))
                }
                PathRelation::Directory => {
                    self.prefix += 1;
                    self.classifier = PathClassifier::default();
                    Ok(Progress::Continue)
                }
                PathRelation::Missing => {
                    self.start_directory(prefix_len, meter)?;
                    Ok(Progress::Continue)
                }
            }
        } else if self.reserved_capacity.is_none() {
            let current_storage = meter.workspace(workspace)?.storage_octets;
            let files = meter.workspace(workspace)?.files.len() as u64;
            meter.check_workspace_growth(
                files,
                files,
                0,
                0,
                current_storage,
                self.projected_storage,
            )?;
            let receipt = &mut self.prepared.as_mut().unwrap().receipt;
            self.reserved_capacity =
                Some(meter.reserve_workspace_directory_slot(workspace, receipt)?);
            Ok(Progress::Continue)
        } else {
            meter.work(1)?;
            meter.commit_workspace_directories(
                workspace,
                &mut self.prepared,
                self.projected_storage,
            )?;
            if let Some(path) = &mut self.path {
                path.release(meter);
            }
            self.path = None;
            Ok(Progress::Done(Value::None))
        }
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(normalizer) = self.normalizer.take() {
            normalizer.abort(meter);
        }
        if let Some(path) = &mut self.path {
            path.release(meter);
        }
        let shrunk = if let (Some(workspace), Some(capacity)) =
            (self.workspace, self.reserved_capacity.take())
        {
            meter.shrink_workspace_directory_batches(workspace, capacity)
        } else {
            Ok(())
        };
        if let Some(prepared) = self.prepared.take() {
            meter.release_scratch(prepared.receipt);
        }
        shrunk
    }
}

impl Trace for MakeDirJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.workspace.trace_handles(visitor);
        self.normalizer.trace_handles(visitor);
    }
}

#[derive(Debug, Clone, Copy)]
enum EntrySource {
    File(usize),
    Directory(usize, usize),
}

#[derive(Debug, Clone, Copy)]
struct DirectoryEntry {
    source: EntrySource,
    name_start: usize,
    name_end: usize,
}

#[derive(Debug, Default)]
struct DirectoryEntries {
    batch: usize,
    entry: usize,
    file: usize,
    position: usize,
    directories: bool,
    done: bool,
}

impl DirectoryEntries {
    fn advance_file(&mut self) {
        self.file += 1;
        self.position = 0;
    }

    fn advance_directory(&mut self, workspace: &super::VirtualFileSystem) {
        if self.entry + 1 < workspace.directory_batches[self.batch].directories.len() {
            self.entry += 1;
        } else {
            self.batch += 1;
            self.entry = 0;
        }
        self.position = 0;
    }

    fn step(
        &mut self,
        target: &[u8],
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Option<DirectoryEntry>>, Error> {
        if self.done {
            return Ok(Progress::Done(None));
        }
        let root = target == b"/";
        let required = if root { 1 } else { target.len() + 1 };
        let (path_len, source) = if self.directories {
            let Some(directory) = meter
                .workspace(workspace)?
                .directory_batches
                .get(self.batch)
                .and_then(|batch| batch.directories.get(self.entry))
            else {
                self.done = true;
                return Ok(Progress::Done(None));
            };
            (
                directory.path.len(),
                EntrySource::Directory(self.batch, self.entry),
            )
        } else {
            let Some(file) = meter.workspace(workspace)?.files.get(self.file) else {
                self.directories = true;
                self.position = 0;
                return Ok(Progress::Continue);
            };
            (file.path.len(), EntrySource::File(self.file))
        };
        if path_len <= required {
            meter.work(1)?;
            if self.directories {
                self.advance_directory(meter.workspace(workspace)?);
            } else {
                self.advance_file();
            }
            return Ok(Progress::Continue);
        }
        if self.position < required {
            let expected = if root {
                b'/'
            } else if self.position < target.len() {
                target[self.position]
            } else {
                b'/'
            };
            let actual = match source {
                EntrySource::File(index) => {
                    meter.workspace(workspace)?.files[index].path[self.position]
                }
                EntrySource::Directory(batch, entry) => {
                    meter.workspace(workspace)?.directory_batches[batch].directories[entry].path
                        [self.position]
                }
            };
            meter.work(1)?;
            if actual == expected {
                self.position += 1;
            } else if self.directories {
                self.advance_directory(meter.workspace(workspace)?);
            } else {
                self.advance_file();
            }
            return Ok(Progress::Continue);
        }
        let byte = match source {
            EntrySource::File(index) => {
                meter.workspace(workspace)?.files[index].path[self.position]
            }
            EntrySource::Directory(batch, entry) => {
                meter.workspace(workspace)?.directory_batches[batch].directories[entry].path
                    [self.position]
            }
        };
        meter.work(1)?;
        if byte == b'/' && self.directories {
            self.advance_directory(meter.workspace(workspace)?);
            return Ok(Progress::Continue);
        }
        if byte == b'/' || self.position + 1 == path_len {
            let entry = DirectoryEntry {
                source,
                name_start: required,
                name_end: if byte == b'/' {
                    self.position
                } else {
                    path_len
                },
            };
            if self.directories {
                self.advance_directory(meter.workspace(workspace)?);
            } else {
                self.advance_file();
            }
            return Ok(Progress::Done(Some(entry)));
        }
        self.position += 1;
        Ok(Progress::Continue)
    }
}

fn entry_name(workspace: &super::VirtualFileSystem, entry: DirectoryEntry) -> &[u8] {
    let path = match entry.source {
        EntrySource::File(index) => &workspace.files[index].path,
        EntrySource::Directory(batch, item) => {
            &workspace.directory_batches[batch].directories[item].path
        }
    };
    &path[entry.name_start..entry.name_end]
}

#[derive(Debug)]
pub(crate) struct ListDirJob {
    workspace: Option<Handle>,
    normalizer: Option<PathNormalizeJob>,
    path: Option<NormalizedPath>,
    classifier: PathClassifier,
    target_ready: bool,
    entries: DirectoryEntries,
    counting: bool,
    found: Vec<DirectoryEntry>,
    found_receipt: Option<AllocationReceipt>,
    pending_entry: Option<DirectoryEntry>,
    dedup_index: usize,
    dedup_position: usize,
    gather_index: usize,
    output: Option<Handle>,
    current_name: Option<Handle>,
    current_source: Option<DirectoryEntry>,
    position: usize,
    created: Vec<Handle>,
    created_receipt: Option<AllocationReceipt>,
    sort_left: usize,
    sort_right: usize,
    comparing: bool,
    left_position: usize,
    right_position: usize,
    finished: bool,
}

impl ListDirJob {
    pub(crate) fn new(source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        Ok(Self {
            workspace: None,
            normalizer: Some(PathNormalizeJob::new(source, meter)?),
            path: None,
            classifier: PathClassifier::default(),
            target_ready: false,
            entries: DirectoryEntries::default(),
            counting: true,
            found: Vec::new(),
            found_receipt: None,
            pending_entry: None,
            dedup_index: 0,
            dedup_position: 0,
            gather_index: 0,
            output: None,
            current_name: None,
            current_source: None,
            position: 0,
            created: Vec::new(),
            created_receipt: None,
            sort_left: 1,
            sort_right: 1,
            comparing: false,
            left_position: 0,
            right_position: 0,
            finished: false,
        })
    }

    fn start_output(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.output = Some(meter.allocate_sequence(SequenceKind::List, self.found.len())?);
        self.counting = false;
        Ok(())
    }

    fn push_created(&mut self, handle: Handle, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.created_receipt.is_none() {
            self.created_receipt = Some(meter.allocate_scratch(0)?);
        }
        let requested = size_of::<Handle>() as u64;
        let receipt = self.created_receipt.as_mut().unwrap();
        meter.grow_scratch(receipt, requested)?;
        let old_capacity = self.created.capacity();
        if self.created.try_reserve_exact(1).is_err() {
            meter.release_scratch_bytes(receipt, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "directory result ownership allocation failed",
            ));
        }
        let actual = (self.created.capacity() - old_capacity) as u64 * requested;
        if actual > requested {
            meter.grow_scratch(receipt, actual - requested)?;
        }
        self.created.push(handle);
        Ok(())
    }

    fn reserve_found(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.found_receipt.is_none() {
            self.found_receipt = Some(meter.allocate_scratch(0)?);
        }
        let requested = size_of::<DirectoryEntry>() as u64;
        let receipt = self.found_receipt.as_mut().unwrap();
        meter.grow_scratch(receipt, requested)?;
        let old_capacity = self.found.capacity();
        if self.found.try_reserve_exact(1).is_err() {
            meter.release_scratch_bytes(receipt, requested);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "directory entry allocation failed",
            ));
        }
        let actual = (self.found.capacity() - old_capacity) as u64 * requested;
        if actual > requested {
            meter.grow_scratch(receipt, actual - requested)?;
        }
        Ok(())
    }

    fn step_dedup(&mut self, workspace: Handle, meter: &mut Meter<'_>) -> Result<(), Error> {
        let pending = self
            .pending_entry
            .ok_or_else(|| Error::internal("directory deduplication entry is missing"))?;
        if self.dedup_index == self.found.len() {
            meter.work(1)?;
            self.reserve_found(meter)?;
            self.found.push(pending);
            self.pending_entry = None;
            return Ok(());
        }
        let (left_len, right_len, comparison) = {
            let workspace = meter.workspace(workspace)?;
            let left = entry_name(workspace, pending);
            let right = entry_name(workspace, self.found[self.dedup_index]);
            let length = left.len().min(right.len());
            let comparison = (self.dedup_position < length)
                .then(|| (left[self.dedup_position], right[self.dedup_position]));
            (left.len(), right.len(), comparison)
        };
        if let Some((left, right)) = comparison {
            meter.work(1)?;
            if left == right {
                self.dedup_position += 1;
            } else {
                self.dedup_index += 1;
                self.dedup_position = 0;
            }
            return Ok(());
        }
        meter.work(1)?;
        if left_len == right_len {
            self.pending_entry = None;
        } else {
            self.dedup_index += 1;
            self.dedup_position = 0;
        }
        Ok(())
    }

    fn release_found(&mut self, meter: &mut Meter<'_>) {
        if let Some(receipt) = self.found_receipt.take() {
            meter.release_scratch(receipt);
        }
    }

    fn step_sort(&mut self, meter: &mut Meter<'_>) -> Result<Progress<Value>, Error> {
        let output = self
            .output
            .ok_or_else(|| Error::internal("directory output list is missing"))?;
        let length = meter.sequence(output)?.elements.len();
        if self.sort_left >= length {
            self.push_created(output, meter)?;
            self.output = None;
            if let Some(path) = &mut self.path {
                path.release(meter);
            }
            self.path = None;
            self.release_found(meter);
            self.finished = true;
            return Ok(Progress::Done(Value::List(output)));
        }
        if !self.comparing {
            meter.work(1)?;
            self.comparing = true;
            self.left_position = 0;
            self.right_position = 0;
            return Ok(Progress::Continue);
        }
        let (left, right) = {
            let sequence = meter.sequence(output)?;
            (
                sequence.elements[self.sort_right - 1],
                sequence.elements[self.sort_right],
            )
        };
        let (left, right) = match (left, right) {
            (Value::String(left), Value::String(right)) => (left, right),
            _ => return Err(Error::internal("directory output contains a non-string")),
        };
        let (left_byte, right_byte, left_len, right_len) = {
            let left = meter.string(left)?;
            let right = meter.string(right)?;
            (
                left.bytes.get(self.left_position).copied(),
                right.bytes.get(self.right_position).copied(),
                left.bytes.len(),
                right.bytes.len(),
            )
        };
        let ordering = match (left_byte, right_byte) {
            (Some(left), Some(right)) => {
                meter.work(1)?;
                if left == right {
                    self.left_position += 1;
                    self.right_position += 1;
                    return Ok(Progress::Continue);
                }
                left.cmp(&right)
            }
            _ => left_len.cmp(&right_len),
        };
        self.comparing = false;
        if ordering == Ordering::Greater {
            meter
                .sequence_mut(output)?
                .elements
                .swap(self.sort_right - 1, self.sort_right);
            if self.sort_right > 1 {
                self.sort_right -= 1;
            } else {
                self.sort_left += 1;
                self.sort_right = self.sort_left;
            }
        } else {
            self.sort_left += 1;
            self.sort_right = self.sort_left;
        }
        Ok(Progress::Continue)
    }

    pub(crate) fn step(
        &mut self,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.finished {
            return Err(Error::internal("directory list job has already finished"));
        }
        self.workspace = Some(workspace);
        if let Some(normalizer) = &mut self.normalizer
            && let Progress::Done(path) = normalizer.step(meter)?
        {
            self.normalizer = None;
            self.path = Some(path);
        }
        if self.normalizer.is_some() {
            return Ok(Progress::Continue);
        }
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?
            .as_bytes();
        if path != b"/" && !self.target_ready {
            let relation = self.classifier.step(path, workspace, meter)?;
            match relation {
                Progress::Continue => return Ok(Progress::Continue),
                Progress::Done(PathRelation::Directory) => {
                    self.target_ready = true;
                    return Ok(Progress::Continue);
                }
                Progress::Done(PathRelation::File(_)) => {
                    return Err(Error::new(
                        ErrorKind::NotDirectory,
                        "cannot list a file as a directory",
                    ));
                }
                Progress::Done(PathRelation::Missing | PathRelation::ParentFile) => {
                    return Err(Error::new(
                        ErrorKind::FileNotFound,
                        "directory does not exist",
                    ));
                }
            }
        }
        if self.output.is_none() && !self.counting {
            return self.step_sort(meter);
        }
        if self.counting {
            if self.pending_entry.is_some() {
                self.step_dedup(workspace, meter)?;
                return Ok(Progress::Continue);
            }
            return match self.entries.step(path, workspace, meter)? {
                Progress::Continue => Ok(Progress::Continue),
                Progress::Done(Some(entry)) => {
                    self.pending_entry = Some(entry);
                    self.dedup_index = 0;
                    self.dedup_position = 0;
                    Ok(Progress::Continue)
                }
                Progress::Done(None) => {
                    self.start_output(meter)?;
                    Ok(Progress::Continue)
                }
            };
        }
        if self.current_name.is_none() {
            if self.gather_index == self.found.len() {
                return self.step_sort(meter);
            }
            let entry = self.found[self.gather_index];
            let length = entry_name(meter.workspace(workspace)?, entry).len();
            self.current_name = Some(meter.allocate_string(length)?);
            self.current_source = Some(entry);
            self.position = 0;
            return Ok(Progress::Continue);
        }
        let output = self
            .output
            .ok_or_else(|| Error::internal("directory output list is missing"))?;
        let source = self
            .current_source
            .ok_or_else(|| Error::internal("directory entry source is missing"))?;
        let name = self
            .current_name
            .ok_or_else(|| Error::internal("directory entry name is missing"))?;
        let name_len = entry_name(meter.workspace(workspace)?, source).len();
        if self.position < name_len {
            let byte = entry_name(meter.workspace(workspace)?, source)[self.position];
            meter.write_render_byte(name, byte)?;
            self.position += 1;
            return Ok(Progress::Continue);
        }
        meter.work(1)?;
        meter
            .sequence_mut(output)?
            .elements
            .push(Value::String(name));
        self.push_created(name, meter)?;
        self.current_name = None;
        self.current_source = None;
        self.gather_index += 1;
        Ok(Progress::Continue)
    }

    pub(crate) fn created_len(&self) -> usize {
        self.created.len()
            + usize::from(self.output.is_some())
            + usize::from(self.current_name.is_some())
    }

    pub(crate) fn take_created(&mut self) -> Option<(Vec<Handle>, Option<AllocationReceipt>)> {
        (!self.created.is_empty()).then(|| {
            (
                std::mem::take(&mut self.created),
                self.created_receipt.take(),
            )
        })
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(normalizer) = self.normalizer.take() {
            normalizer.abort(meter);
        }
        if let Some(path) = &mut self.path {
            path.release(meter);
        }
        self.release_found(meter);
        if let Some(output) = self.output.take() {
            meter.release(output)?;
        }
        if let Some(name) = self.current_name.take() {
            meter.release(name)?;
        }
        for handle in self.created.drain(..) {
            if meter.is_live(handle) {
                meter.release(handle)?;
            }
        }
        if let Some(receipt) = self.created_receipt.take() {
            meter.release_scratch(receipt);
        }
        Ok(())
    }
}

impl Trace for ListDirJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.workspace.trace_handles(visitor);
        self.normalizer.trace_handles(visitor);
        self.output.trace_handles(visitor);
        self.current_name.trace_handles(visitor);
        for handle in &self.created {
            handle.trace_handles(visitor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::{CompileLimits, CompiledProgram};
    use crate::engine::EngineRoots;
    use crate::vm::RegisterVm;

    fn session(source: &str) -> (Kernel, CompiledProgram, RegisterVm) {
        let mut kernel = Kernel::new(ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        });
        let root = kernel.root();
        let program = kernel
            .compile_root(root, source, CompileLimits::default())
            .unwrap();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let vm = RegisterVm::new(&program, &mut meter).unwrap();
        drop(meter);
        (kernel, program, vm)
    }

    fn root_meter(kernel: &mut Kernel) -> Meter<'_> {
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        kernel.meter(route)
    }

    fn step_count(source: &str) -> usize {
        let (mut kernel, program, mut vm) = session(source);
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        let mut steps = 0;
        loop {
            steps += 1;
            if vm.step(&program, &mut meter).unwrap() == Progress::Done(()) {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
        steps
    }

    #[test]
    fn make_dir_is_invisible_until_the_batch_commit() {
        let source = "make_dir('/a/b/c')\n";
        let committed = {
            let (mut kernel, program, mut vm) = session(source);
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            let mut steps = 0;
            while meter
                .workspace(vm.workspace())
                .unwrap()
                .directory_batches
                .is_empty()
            {
                vm.step(&program, &mut meter).unwrap();
                steps += 1;
            }
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
            steps
        };
        for cutoff in 0..committed {
            let (mut kernel, program, mut vm) = session(source);
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            for _ in 0..cutoff {
                vm.step(&program, &mut meter).unwrap();
            }
            assert!(
                meter
                    .workspace(vm.workspace())
                    .unwrap()
                    .directory_batches
                    .is_empty()
            );
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "cutoff {cutoff}");
        }
    }

    #[test]
    fn list_dir_abort_releases_found_entries_names_and_output() {
        let source = "write_file('/root/z', 'z')\nwrite_file('/root/a', 'a')\nwrite_file('/root/nested/one', '1')\nwrite_file('/root/nested/two', '2')\nmake_dir('/root/empty')\nvalues = list_dir('/root')\n";
        let total = step_count(source);
        for cutoff in 0..total {
            let (mut kernel, program, mut vm) = session(source);
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            for _ in 0..cutoff {
                vm.step(&program, &mut meter).unwrap();
            }
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "cutoff {cutoff}");
        }
    }

    #[test]
    fn directory_jobs_are_bounded_and_survive_collection_at_every_slice() {
        let source = "write_file('/root/z', 'z')\nwrite_file('/root/a', 'a')\nwrite_file('/root/nested/one', '1')\nwrite_file('/root/nested/two', '2')\nmake_dir('/root/empty')\nmake_dir('/explicit/empty/nested')\nvalues = list_dir('/root')\nmore = list_dir('/explicit/empty')\n";
        let (mut kernel, program, mut vm) = session(source);
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        loop {
            let resumed = vm.has_pending();
            let before = meter.account_work(root).unwrap();
            let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
            if resumed {
                let charged = meter.account_work(root).unwrap() - before;
                assert!(
                    charged <= 1,
                    "directory slice charged {charged} at instruction {}",
                    vm.instructions_retired()
                );
            }
            drop(meter);
            let mut roots = EngineRoots::default();
            roots.add_session(&program, &vm);
            kernel.run_collection(&roots).unwrap();
            meter = root_meter(&mut kernel);
            if done {
                break;
            }
        }
        let values = vm
            .register(&program, "values")
            .unwrap()
            .as_sequence()
            .unwrap()
            .0;
        let names = meter
            .sequence(values)
            .unwrap()
            .elements
            .iter()
            .map(|value| {
                let Value::String(handle) = value else {
                    panic!("non-string directory entry")
                };
                meter.string(*handle).unwrap().bytes.clone()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                b"a".to_vec(),
                b"empty".to_vec(),
                b"nested".to_vec(),
                b"z".to_vec()
            ]
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
