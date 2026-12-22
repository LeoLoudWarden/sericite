use crate::accounting::{AllocationReceipt, Meter};
use crate::error::{Error, ErrorKind, ResourceKind, with_cleanup};
use crate::heap::{Handle, StringValue};
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

use super::path::{PathClassifier, PathRelation};
use super::{
    NormalizedPath, PathNormalizeJob, PreparedWorkspaceTree,
    WORKSPACE_DIRECTORY_STORAGE_OVERHEAD_BYTES, WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES,
    WorkspaceDirectory, WorkspaceDirectoryBatch, WorkspaceFile,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeOperationKind {
    Delete,
    Rename,
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Source,
    Inside,
    Destination,
    PlanSetup,
    Plan,
    Build,
    Commit,
}

#[derive(Debug, Clone, Copy)]
enum WorkspaceEntry {
    File(usize),
    Directory(usize, usize),
}

fn entry_path(workspace: &super::VirtualFileSystem, entry: WorkspaceEntry) -> &[u8] {
    match entry {
        WorkspaceEntry::File(index) => &workspace.files[index].path,
        WorkspaceEntry::Directory(batch, index) => {
            &workspace.directory_batches[batch].directories[index].path
        }
    }
}

#[derive(Debug)]
struct TreePlan {
    source_files: usize,
    source_directories: Vec<usize>,
    final_files: usize,
    final_storage: u64,
    max_file_octets: u64,
}

#[derive(Debug)]
pub(crate) struct TreeOperationJob {
    kind: TreeOperationKind,
    workspace: Option<Handle>,
    old_normalizer: Option<PathNormalizeJob>,
    new_normalizer: Option<PathNormalizeJob>,
    old_path: Option<NormalizedPath>,
    new_path: Option<NormalizedPath>,
    source_classifier: PathClassifier,
    destination_classifier: PathClassifier,
    phase: Phase,
    comparison: usize,
    plan: Option<TreePlan>,
    plan_receipt: Option<AllocationReceipt>,
    file: usize,
    batch: usize,
    entry: usize,
    output: usize,
    outputs: usize,
    within: bool,
    prepared: Option<PreparedWorkspaceTree>,
    pending_file: Option<WorkspaceFile>,
    pending_directory: Option<WorkspaceDirectory>,
    pending_batch: Option<WorkspaceDirectoryBatch>,
    path_position: usize,
    text_position: usize,
    enforce_workspace_limits: bool,
}

impl TreeOperationJob {
    pub(crate) fn new(
        kind: TreeOperationKind,
        old_source: Handle,
        new_source: Option<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let old_normalizer = PathNormalizeJob::new(old_source, meter)?;
        let new_normalizer = match new_source {
            Some(source) => match PathNormalizeJob::new(source, meter) {
                Ok(job) => Some(job),
                Err(error) => {
                    old_normalizer.abort(meter);
                    return Err(error);
                }
            },
            None => None,
        };
        Ok(Self {
            kind,
            workspace: None,
            old_normalizer: Some(old_normalizer),
            new_normalizer,
            old_path: None,
            new_path: None,
            source_classifier: PathClassifier::default(),
            destination_classifier: PathClassifier::default(),
            phase: Phase::Source,
            comparison: 0,
            plan: None,
            plan_receipt: None,
            file: 0,
            batch: 0,
            entry: 0,
            output: 0,
            outputs: 0,
            within: false,
            prepared: None,
            pending_file: None,
            pending_directory: None,
            pending_batch: None,
            path_position: 0,
            text_position: 0,
            enforce_workspace_limits: true,
        })
    }

    pub(crate) fn set_workspace_limits(&mut self, enabled: bool) {
        self.enforce_workspace_limits = enabled;
    }

    fn finish_path(path: &mut Option<NormalizedPath>, meter: &mut Meter<'_>) {
        if let Some(path) = path {
            path.release(meter);
        }
        *path = None;
    }

    fn step_within(
        comparison: &mut usize,
        candidate: &[u8],
        source: &[u8],
        allow_equal: bool,
        meter: &mut Meter<'_>,
    ) -> Result<Option<bool>, Error> {
        let length = candidate.len().min(source.len());
        if *comparison < length {
            let equal = candidate[*comparison] == source[*comparison];
            meter.work(1)?;
            if equal {
                *comparison += 1;
            }
            return Ok((!equal).then_some(false));
        }
        meter.work(1)?;
        let within = (allow_equal && candidate.len() == source.len())
            || (candidate.len() > source.len() && candidate[source.len()] == b'/');
        Ok(Some(within))
    }

    fn step_workspace_within(
        &mut self,
        entry: WorkspaceEntry,
        meter: &mut Meter<'_>,
    ) -> Result<Option<bool>, Error> {
        let (pair, within) = {
            let workspace = meter.workspace(
                self.workspace
                    .ok_or_else(|| Error::internal("workspace handle is missing"))?,
            )?;
            let candidate = entry_path(workspace, entry);
            let source = self
                .old_path
                .as_ref()
                .ok_or_else(|| Error::internal("tree source path is missing"))?
                .bytes
                .as_slice();
            let length = candidate.len().min(source.len());
            let pair = (self.comparison < length)
                .then(|| (candidate[self.comparison], source[self.comparison]));
            let within = candidate.len() == source.len()
                || (candidate.len() > source.len() && candidate[source.len()] == b'/');
            (pair, within)
        };
        if let Some((candidate, source)) = pair {
            meter.work(1)?;
            if candidate == source {
                self.comparison += 1;
            }
            return Ok((candidate != source).then_some(false));
        }
        meter.work(1)?;
        Ok(Some(within))
    }

    fn prepare_plan(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        self.plan_receipt = Some(meter.allocate_scratch(0)?);
        self.plan = Some(TreePlan {
            source_files: 0,
            source_directories: Vec::new(),
            final_files: 0,
            final_storage: meter
                .workspace(
                    self.workspace
                        .ok_or_else(|| Error::internal("workspace handle is missing"))?,
                )?
                .storage_octets,
            max_file_octets: 0,
        });
        self.phase = Phase::Plan;
        Ok(())
    }

    fn update_plan_storage(&mut self, old: u64, new: u64) -> Result<(), Error> {
        let plan = self
            .plan
            .as_mut()
            .ok_or_else(|| Error::internal("workspace tree plan is missing"))?;
        plan.final_storage = match self.kind {
            TreeOperationKind::Delete => plan.final_storage.checked_sub(old),
            TreeOperationKind::Rename => plan
                .final_storage
                .checked_add(new)
                .and_then(|storage| storage.checked_sub(old)),
            TreeOperationKind::Copy => plan.final_storage.checked_add(new),
        }
        .ok_or_else(|| Error::internal("workspace tree storage projection overflow"))?;
        Ok(())
    }

    fn finish_plan(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let workspace = meter.workspace(
            self.workspace
                .ok_or_else(|| Error::internal("workspace handle is missing"))?,
        )?;
        let current_files = workspace.files.len();
        let current_storage = workspace.storage_octets;
        let plan = self
            .plan
            .as_mut()
            .ok_or_else(|| Error::internal("workspace tree plan is missing"))?;
        plan.final_files = match self.kind {
            TreeOperationKind::Delete => current_files - plan.source_files,
            TreeOperationKind::Rename => current_files,
            TreeOperationKind::Copy => current_files + plan.source_files,
        };
        let (previous_file_octets, file_octets) = match self.kind {
            TreeOperationKind::Delete => (0, 0),
            TreeOperationKind::Rename => (plan.max_file_octets, plan.max_file_octets),
            TreeOperationKind::Copy => (0, plan.max_file_octets),
        };
        if self.enforce_workspace_limits {
            meter.check_workspace_growth(
                current_files as u64,
                plan.final_files as u64,
                previous_file_octets,
                file_octets,
                current_storage,
                plan.final_storage,
            )?;
        }
        self.file = 0;
        self.batch = 0;
        self.entry = 0;
        self.comparison = 0;
        self.phase = Phase::Build;
        self.prepare_build(meter)?;
        Ok(())
    }

    fn prepare_build(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let plan = self
            .plan
            .as_ref()
            .ok_or_else(|| Error::internal("workspace tree plan is missing"))?;
        let batch_count = meter
            .workspace(
                self.workspace
                    .ok_or_else(|| Error::internal("workspace handle is missing"))?,
            )?
            .directory_batches
            .len();
        let mut receipt = meter.allocate_scratch(0)?;
        let mut files = Vec::new();
        let mut directory_batches = Vec::new();
        if let Err(error) = reserve_capacity(
            &mut files,
            plan.final_files,
            &mut receipt,
            meter,
            "workspace result file table allocation failed",
        )
        .and_then(|()| {
            reserve_capacity(
                &mut directory_batches,
                batch_count,
                &mut receipt,
                meter,
                "workspace result directory table allocation failed",
            )
        }) {
            meter.release_scratch(receipt);
            return Err(error);
        }
        self.prepared = Some(PreparedWorkspaceTree {
            files,
            directory_batches,
            storage_octets: 0,
            receipt,
        });
        Ok(())
    }

    fn mapped_path_length(&self, old: &[u8]) -> Result<usize, Error> {
        let source = self
            .old_path
            .as_ref()
            .ok_or_else(|| Error::internal("tree source path is missing"))?
            .bytes
            .as_slice();
        let destination = self
            .new_path
            .as_ref()
            .ok_or_else(|| Error::internal("tree destination path is missing"))?
            .bytes
            .as_slice();
        Ok(destination.len() + old.len() - source.len())
    }

    fn output_path(&self, old: &[u8], mapped: bool, index: usize) -> Result<u8, Error> {
        if !mapped {
            return Ok(old[index]);
        }
        let source = self
            .old_path
            .as_ref()
            .ok_or_else(|| Error::internal("tree source path is missing"))?
            .bytes
            .as_slice();
        let destination = self
            .new_path
            .as_ref()
            .ok_or_else(|| Error::internal("tree destination path is missing"))?
            .bytes
            .as_slice();
        Ok(if index < destination.len() {
            destination[index]
        } else {
            old[source.len() + index - destination.len()]
        })
    }

    fn output_length(&self, old: &[u8], mapped: bool) -> Result<usize, Error> {
        if mapped {
            self.mapped_path_length(old)
        } else {
            Ok(old.len())
        }
    }

    fn allocate_file(
        &mut self,
        path_len: usize,
        text_len: usize,
        meter: &mut Meter<'_>,
    ) -> Result<(), Error> {
        let receipt = &mut self
            .prepared
            .as_mut()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
            .receipt;
        let mut file = WorkspaceFile {
            path: Vec::new(),
            text: StringValue::default(),
        };
        reserve_bytes(
            &mut file.path,
            path_len,
            receipt,
            meter,
            "workspace result path allocation failed",
        )?;
        reserve_bytes(
            &mut file.text.bytes,
            text_len,
            receipt,
            meter,
            "workspace result text allocation failed",
        )?;
        self.pending_file = Some(file);
        self.path_position = 0;
        self.text_position = 0;
        Ok(())
    }

    fn allocate_directory(&mut self, path_len: usize, meter: &mut Meter<'_>) -> Result<(), Error> {
        let receipt = &mut self
            .prepared
            .as_mut()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
            .receipt;
        let mut directory = WorkspaceDirectory { path: Vec::new() };
        reserve_bytes(
            &mut directory.path,
            path_len,
            receipt,
            meter,
            "workspace result directory allocation failed",
        )?;
        self.pending_directory = Some(directory);
        self.path_position = 0;
        Ok(())
    }

    fn step_file(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.pending_file.is_none() {
            if self.output == 0 {
                let Some(within) =
                    self.step_workspace_within(WorkspaceEntry::File(self.file), meter)?
                else {
                    return Ok(());
                };
                self.within = within;
                if self.kind == TreeOperationKind::Delete && within {
                    self.file += 1;
                    self.comparison = 0;
                    return Ok(());
                }
                self.outputs = usize::from(self.kind == TreeOperationKind::Copy && within) + 1;
            }
            let mapped = self.within
                && (self.kind == TreeOperationKind::Rename
                    || self.kind == TreeOperationKind::Copy && self.output == 1);
            let (path_len, text_len) = {
                let workspace = meter.workspace(
                    self.workspace
                        .ok_or_else(|| Error::internal("workspace handle is missing"))?,
                )?;
                let source = &workspace.files[self.file];
                (
                    self.output_length(&source.path, mapped)?,
                    source.text.bytes.len(),
                )
            };
            self.allocate_file(path_len, text_len, meter)?;
            return Ok(());
        }
        let mapped = self.within
            && (self.kind == TreeOperationKind::Rename
                || self.kind == TreeOperationKind::Copy && self.output == 1);
        let (path_len, text_len) = {
            let workspace = meter.workspace(
                self.workspace
                    .ok_or_else(|| Error::internal("workspace handle is missing"))?,
            )?;
            let source = &workspace.files[self.file];
            (
                self.output_length(&source.path, mapped)?,
                source.text.bytes.len(),
            )
        };
        if self.path_position < path_len {
            let byte = {
                let workspace = meter.workspace(
                    self.workspace
                        .ok_or_else(|| Error::internal("workspace handle is missing"))?,
                )?;
                self.output_path(&workspace.files[self.file].path, mapped, self.path_position)?
            };
            meter.work(1)?;
            self.pending_file
                .as_mut()
                .ok_or_else(|| Error::internal("pending workspace file is missing"))?
                .path
                .push(byte);
            self.path_position += 1;
            return Ok(());
        }
        if self.text_position < text_len {
            let byte = meter
                .workspace(
                    self.workspace
                        .ok_or_else(|| Error::internal("workspace handle is missing"))?,
                )?
                .files[self.file]
                .text
                .bytes[self.text_position];
            meter.work(1)?;
            let file = self
                .pending_file
                .as_mut()
                .ok_or_else(|| Error::internal("pending workspace file is missing"))?;
            if byte & 0xc0 != 0x80 {
                file.text.codepoints += 1;
            }
            file.text.bytes.push(byte);
            self.text_position += 1;
            return Ok(());
        }
        meter.work(1)?;
        let file = self
            .pending_file
            .take()
            .ok_or_else(|| Error::internal("pending workspace file is missing"))?;
        self.prepared
            .as_mut()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
            .storage_octets += file.storage_octets();
        self.prepared
            .as_mut()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
            .files
            .push(file);
        self.output += 1;
        if self.output == self.outputs {
            self.output = 0;
            self.file += 1;
            self.comparison = 0;
        }
        Ok(())
    }

    fn prepare_batch(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let workspace = meter.workspace(
            self.workspace
                .ok_or_else(|| Error::internal("workspace handle is missing"))?,
        )?;
        let current = workspace.directory_batches[self.batch].directories.len();
        let source = self
            .plan
            .as_ref()
            .ok_or_else(|| Error::internal("workspace tree plan is missing"))?
            .source_directories[self.batch];
        let final_len = match self.kind {
            TreeOperationKind::Delete => current - source,
            TreeOperationKind::Rename => current,
            TreeOperationKind::Copy => current + source,
        };
        let receipt = &mut self
            .prepared
            .as_mut()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
            .receipt;
        let mut directories = Vec::new();
        reserve_capacity(
            &mut directories,
            final_len,
            receipt,
            meter,
            "workspace result batch allocation failed",
        )?;
        self.pending_batch = Some(WorkspaceDirectoryBatch { directories });
        Ok(())
    }

    fn step_directory(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.pending_batch.is_none() {
            self.prepare_batch(meter)?;
            return Ok(());
        }
        let entry_count = meter
            .workspace(
                self.workspace
                    .ok_or_else(|| Error::internal("workspace handle is missing"))?,
            )?
            .directory_batches[self.batch]
            .directories
            .len();
        if self.entry == entry_count {
            meter.work(1)?;
            let batch = self
                .pending_batch
                .take()
                .ok_or_else(|| Error::internal("pending workspace directory batch is missing"))?;
            if !batch.directories.is_empty() {
                self.prepared
                    .as_mut()
                    .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
                    .directory_batches
                    .push(batch);
            }
            self.batch += 1;
            self.entry = 0;
            self.comparison = 0;
            return Ok(());
        }
        if self.pending_directory.is_none() {
            if self.output == 0 {
                let Some(within) = self.step_workspace_within(
                    WorkspaceEntry::Directory(self.batch, self.entry),
                    meter,
                )?
                else {
                    return Ok(());
                };
                self.within = within;
                if self.kind == TreeOperationKind::Delete && within {
                    self.entry += 1;
                    self.comparison = 0;
                    return Ok(());
                }
                self.outputs = usize::from(self.kind == TreeOperationKind::Copy && within) + 1;
            }
            let mapped = self.within
                && (self.kind == TreeOperationKind::Rename
                    || self.kind == TreeOperationKind::Copy && self.output == 1);
            let path_len = {
                let workspace = meter.workspace(
                    self.workspace
                        .ok_or_else(|| Error::internal("workspace handle is missing"))?,
                )?;
                self.output_length(
                    &workspace.directory_batches[self.batch].directories[self.entry].path,
                    mapped,
                )?
            };
            self.allocate_directory(path_len, meter)?;
            return Ok(());
        }
        let mapped = self.within
            && (self.kind == TreeOperationKind::Rename
                || self.kind == TreeOperationKind::Copy && self.output == 1);
        let path_len = {
            let workspace = meter.workspace(
                self.workspace
                    .ok_or_else(|| Error::internal("workspace handle is missing"))?,
            )?;
            self.output_length(
                &workspace.directory_batches[self.batch].directories[self.entry].path,
                mapped,
            )?
        };
        if self.path_position < path_len {
            let byte = {
                let workspace = meter.workspace(
                    self.workspace
                        .ok_or_else(|| Error::internal("workspace handle is missing"))?,
                )?;
                self.output_path(
                    &workspace.directory_batches[self.batch].directories[self.entry].path,
                    mapped,
                    self.path_position,
                )?
            };
            meter.work(1)?;
            self.pending_directory
                .as_mut()
                .ok_or_else(|| Error::internal("pending workspace directory is missing"))?
                .path
                .push(byte);
            self.path_position += 1;
            return Ok(());
        }
        meter.work(1)?;
        let directory = self
            .pending_directory
            .take()
            .ok_or_else(|| Error::internal("pending workspace directory is missing"))?;
        self.prepared
            .as_mut()
            .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
            .storage_octets += directory.storage_octets();
        self.pending_batch
            .as_mut()
            .ok_or_else(|| Error::internal("pending workspace directory batch is missing"))?
            .directories
            .push(directory);
        self.output += 1;
        if self.output == self.outputs {
            self.output = 0;
            self.entry += 1;
            self.comparison = 0;
        }
        Ok(())
    }

    pub(crate) fn step(
        &mut self,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        self.workspace = Some(workspace);
        if let Some(normalizer) = &mut self.old_normalizer
            && let Progress::Done(path) = normalizer.step(meter)?
        {
            self.old_normalizer = None;
            self.old_path = Some(path);
        }
        if self.old_normalizer.is_some() {
            return Ok(Progress::Continue);
        }
        if let Some(normalizer) = &mut self.new_normalizer
            && let Progress::Done(path) = normalizer.step(meter)?
        {
            self.new_normalizer = None;
            self.new_path = Some(path);
        }
        if self.new_normalizer.is_some() {
            return Ok(Progress::Continue);
        }
        match self.phase {
            Phase::Source => {
                if self
                    .old_path
                    .as_ref()
                    .ok_or_else(|| Error::internal("tree source path is missing"))?
                    .bytes
                    == b"/"
                    || self
                        .new_path
                        .as_ref()
                        .is_some_and(|path| path.bytes == b"/")
                {
                    return Err(Error::new(
                        ErrorKind::RuntimeError,
                        "root directory cannot be modified",
                    ));
                }
                let relation = self.source_classifier.step(
                    &self
                        .old_path
                        .as_ref()
                        .ok_or_else(|| Error::internal("tree source path is missing"))?
                        .bytes,
                    workspace,
                    meter,
                )?;
                match relation {
                    Progress::Continue => Ok(Progress::Continue),
                    Progress::Done(PathRelation::Directory) => {
                        self.phase = if self.kind == TreeOperationKind::Delete {
                            Phase::PlanSetup
                        } else {
                            Phase::Inside
                        };
                        Ok(Progress::Continue)
                    }
                    Progress::Done(PathRelation::File(_)) => Err(Error::new(
                        ErrorKind::NotDirectory,
                        "source path is not a directory",
                    )),
                    Progress::Done(PathRelation::Missing | PathRelation::ParentFile) => Err(
                        Error::new(ErrorKind::FileNotFound, "directory does not exist"),
                    ),
                }
            }
            Phase::Inside => {
                let Some(inside) = Self::step_within(
                    &mut self.comparison,
                    &self
                        .new_path
                        .as_ref()
                        .ok_or_else(|| Error::internal("tree destination path is missing"))?
                        .bytes,
                    &self
                        .old_path
                        .as_ref()
                        .ok_or_else(|| Error::internal("tree source path is missing"))?
                        .bytes,
                    false,
                    meter,
                )?
                else {
                    return Ok(Progress::Continue);
                };
                if inside {
                    return Err(Error::new(
                        ErrorKind::RuntimeError,
                        "cannot move or copy a directory into itself",
                    ));
                }
                self.comparison = 0;
                self.phase = Phase::Destination;
                Ok(Progress::Continue)
            }
            Phase::Destination => {
                let relation = self.destination_classifier.step(
                    &self
                        .new_path
                        .as_ref()
                        .ok_or_else(|| Error::internal("tree destination path is missing"))?
                        .bytes,
                    workspace,
                    meter,
                )?;
                match relation {
                    Progress::Continue => Ok(Progress::Continue),
                    Progress::Done(PathRelation::Missing) => {
                        self.phase = Phase::PlanSetup;
                        Ok(Progress::Continue)
                    }
                    Progress::Done(PathRelation::ParentFile) => Err(Error::new(
                        ErrorKind::NotDirectory,
                        "a parent path is not a directory",
                    )),
                    Progress::Done(PathRelation::File(_) | PathRelation::Directory) => Err(
                        Error::new(ErrorKind::FileExists, "destination already exists"),
                    ),
                }
            }
            Phase::PlanSetup => {
                self.prepare_plan(meter)?;
                Ok(Progress::Continue)
            }
            Phase::Plan => {
                let batch_count = meter.workspace(workspace)?.directory_batches.len();
                let plan = self
                    .plan
                    .as_mut()
                    .ok_or_else(|| Error::internal("workspace tree plan is missing"))?;
                if plan.source_directories.len() < batch_count {
                    meter.work(1)?;
                    reserve_capacity(
                        &mut plan.source_directories,
                        batch_count,
                        self.plan_receipt
                            .as_mut()
                            .ok_or_else(|| Error::internal("workspace plan receipt is missing"))?,
                        meter,
                        "workspace plan allocation failed",
                    )?;
                    plan.source_directories.push(0);
                    return Ok(Progress::Continue);
                }
                let file_count = meter.workspace(workspace)?.files.len();
                if self.file < file_count {
                    let Some(within) =
                        self.step_workspace_within(WorkspaceEntry::File(self.file), meter)?
                    else {
                        return Ok(Progress::Continue);
                    };
                    if within {
                        let (path_len, text_len) = {
                            let workspace = meter.workspace(workspace)?;
                            let file = &workspace.files[self.file];
                            (file.path.len(), file.text.bytes.len())
                        };
                        let plan = self
                            .plan
                            .as_mut()
                            .ok_or_else(|| Error::internal("workspace tree plan is missing"))?;
                        plan.source_files += 1;
                        plan.max_file_octets = plan.max_file_octets.max(text_len as u64);
                        let old = WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES
                            + path_len as u64
                            + text_len as u64;
                        let suffix = path_len
                            - self
                                .old_path
                                .as_ref()
                                .ok_or_else(|| Error::internal("tree source path is missing"))?
                                .bytes
                                .len();
                        let new = if self.kind == TreeOperationKind::Delete {
                            old
                        } else {
                            WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES
                                + (self
                                    .new_path
                                    .as_ref()
                                    .ok_or_else(|| {
                                        Error::internal("tree destination path is missing")
                                    })?
                                    .bytes
                                    .len()
                                    + suffix) as u64
                                + text_len as u64
                        };
                        self.update_plan_storage(old, new)?;
                    }
                    self.file += 1;
                    self.comparison = 0;
                    return Ok(Progress::Continue);
                }
                if self.batch < batch_count {
                    let entry_count = meter.workspace(workspace)?.directory_batches[self.batch]
                        .directories
                        .len();
                    if self.entry < entry_count {
                        let Some(within) = self.step_workspace_within(
                            WorkspaceEntry::Directory(self.batch, self.entry),
                            meter,
                        )?
                        else {
                            return Ok(Progress::Continue);
                        };
                        if within {
                            let path_len = meter.workspace(workspace)?.directory_batches
                                [self.batch]
                                .directories[self.entry]
                                .path
                                .len();
                            let old = WORKSPACE_DIRECTORY_STORAGE_OVERHEAD_BYTES + path_len as u64;
                            let suffix = path_len
                                - self
                                    .old_path
                                    .as_ref()
                                    .ok_or_else(|| Error::internal("tree source path is missing"))?
                                    .bytes
                                    .len();
                            let new = if self.kind == TreeOperationKind::Delete {
                                old
                            } else {
                                WORKSPACE_DIRECTORY_STORAGE_OVERHEAD_BYTES
                                    + (self
                                        .new_path
                                        .as_ref()
                                        .ok_or_else(|| {
                                            Error::internal("tree destination path is missing")
                                        })?
                                        .bytes
                                        .len()
                                        + suffix) as u64
                            };
                            self.plan
                                .as_mut()
                                .ok_or_else(|| Error::internal("workspace tree plan is missing"))?
                                .source_directories[self.batch] += 1;
                            self.update_plan_storage(old, new)?;
                        }
                        self.entry += 1;
                        self.comparison = 0;
                        return Ok(Progress::Continue);
                    }
                    self.batch += 1;
                    self.entry = 0;
                    self.comparison = 0;
                    return Ok(Progress::Continue);
                }
                self.finish_plan(meter)?;
                Ok(Progress::Continue)
            }
            Phase::Build => {
                if self.file < meter.workspace(workspace)?.files.len() {
                    self.step_file(meter)?;
                    return Ok(Progress::Continue);
                }
                if self.batch < meter.workspace(workspace)?.directory_batches.len() {
                    self.step_directory(meter)?;
                    return Ok(Progress::Continue);
                }
                self.phase = Phase::Commit;
                Ok(Progress::Continue)
            }
            Phase::Commit => {
                let prepared_storage = self
                    .prepared
                    .as_ref()
                    .ok_or_else(|| Error::internal("prepared workspace tree is missing"))?
                    .storage_octets;
                let final_storage = self
                    .plan
                    .as_ref()
                    .ok_or_else(|| Error::internal("workspace tree plan is missing"))?
                    .final_storage;
                if prepared_storage != final_storage {
                    return Err(Error::internal("workspace tree storage is inconsistent"));
                }
                meter.work(1)?;
                meter.commit_workspace_tree(workspace, &mut self.prepared)?;
                Self::finish_path(&mut self.old_path, meter);
                Self::finish_path(&mut self.new_path, meter);
                if let Some(receipt) = self.plan_receipt.take() {
                    meter.release_scratch(receipt);
                }
                Ok(Progress::Done(Value::None))
            }
        }
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(normalizer) = self.old_normalizer.take() {
            normalizer.abort(meter);
        }
        if let Some(normalizer) = self.new_normalizer.take() {
            normalizer.abort(meter);
        }
        Self::finish_path(&mut self.old_path, meter);
        Self::finish_path(&mut self.new_path, meter);
        if let Some(receipt) = self.plan_receipt.take() {
            meter.release_scratch(receipt);
        }
        if let Some(prepared) = self.prepared.take() {
            meter.release_scratch(prepared.receipt);
        }
        Ok(())
    }
}

impl Trace for TreeOperationJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.workspace.trace_handles(visitor);
        self.old_normalizer.trace_handles(visitor);
        self.new_normalizer.trace_handles(visitor);
    }
}

fn reserve_capacity<T>(
    values: &mut Vec<T>,
    capacity: usize,
    receipt: &mut AllocationReceipt,
    meter: &mut Meter<'_>,
    message: &'static str,
) -> Result<(), Error> {
    let additional = capacity.saturating_sub(values.capacity());
    if additional == 0 {
        return Ok(());
    }
    let requested = additional as u64 * size_of::<T>() as u64;
    meter.grow_scratch(receipt, requested)?;
    let old_capacity = values.capacity();
    if values.try_reserve_exact(additional).is_err() {
        let error = Error::resource(
            ResourceKind::LiveHeapBytes,
            meter.current_account(),
            message,
        );
        return with_cleanup(Err(error), meter.release_scratch_bytes(receipt, requested));
    }
    let actual = (values.capacity() - old_capacity) as u64 * size_of::<T>() as u64;
    if actual > requested {
        meter.grow_scratch(receipt, actual - requested)?;
    }
    Ok(())
}

fn reserve_bytes(
    bytes: &mut Vec<u8>,
    capacity: usize,
    receipt: &mut AllocationReceipt,
    meter: &mut Meter<'_>,
    message: &'static str,
) -> Result<(), Error> {
    reserve_capacity(bytes, capacity, receipt, meter, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kernel;
    use crate::accounting::ResourceLimits;
    use crate::compiler::{CompileLimits, CompiledProgram};
    use crate::engine::EngineRoots;
    use crate::vm::RegisterVm;

    const SETUP: &str = "make_dir('/tree/empty/nested')\nwrite_file('/tree/a.txt', 'aaaa')\nwrite_file('/tree/nested/b.txt', 'bbbb')\nwrite_file('/other/keep.txt', 'keep')\n";

    fn limits() -> ResourceLimits {
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        }
    }

    fn session(source: &str) -> (Kernel, CompiledProgram, RegisterVm) {
        let mut kernel = Kernel::new(limits());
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

    fn finish_setup(vm: &mut RegisterVm, program: &CompiledProgram, meter: &mut Meter<'_>) {
        while meter
            .workspace(vm.workspace().unwrap())
            .unwrap()
            .files
            .len()
            < 3
        {
            vm.step(program, meter).unwrap();
        }
    }

    fn original_workspace(vm: &RegisterVm, meter: &Meter<'_>) -> (usize, usize, u64) {
        let workspace = meter.workspace(vm.workspace().unwrap()).unwrap();
        let tree_files = workspace
            .files
            .iter()
            .filter(|file| file.path.starts_with(b"/tree/"))
            .count();
        (
            tree_files,
            workspace.directory_count(),
            workspace.storage_octets,
        )
    }

    #[test]
    fn inconsistent_commit_preserves_source_tree_and_releases_receipts_on_abort() {
        let (mut kernel, program, mut vm) = session("write_file('/tree/a.txt', 'old')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        vm.run(&program, &mut meter).unwrap();
        let original = original_workspace(&vm, &meter);
        let source = meter.allocate_string(5).unwrap();
        meter
            .string_mut(source)
            .unwrap()
            .bytes
            .extend_from_slice(b"/tree");
        meter.string_mut(source).unwrap().codepoints = 1;
        let mut job =
            TreeOperationJob::new(TreeOperationKind::Delete, source, None, &mut meter).unwrap();
        job.old_normalizer.take().unwrap().abort(&mut meter);
        job.phase = Phase::Commit;
        let final_storage = meter
            .workspace(vm.workspace().unwrap())
            .unwrap()
            .storage_octets;
        job.plan = Some(TreePlan {
            source_files: 0,
            source_directories: Vec::new(),
            final_files: 1,
            final_storage,
            max_file_octets: 0,
        });
        job.plan_receipt = Some(meter.allocate_scratch(8).unwrap());
        job.prepared = Some(PreparedWorkspaceTree {
            files: Vec::new(),
            directory_batches: Vec::new(),
            storage_octets: final_storage + 1,
            receipt: meter.allocate_scratch(8).unwrap(),
        });

        let error = job.step(vm.workspace().unwrap(), &mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InternalError);
        assert_eq!(error.message, "workspace tree storage is inconsistent");
        assert_eq!(original_workspace(&vm, &meter), original);
        assert!(job.prepared.is_some());
        assert!(job.plan_receipt.is_some());

        job.abort(&mut meter).unwrap();
        meter.release(source).unwrap();
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn recursive_jobs_are_bounded_and_survive_collection_at_every_slice() {
        let source = format!(
            "{SETUP}copy_dir('/tree', '/copy')\nrename_dir('/copy', '/moved')\ndelete_dir('/moved')\ndelete_dir('/tree')\n"
        );
        let (mut kernel, program, mut vm) = session(&source);
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        loop {
            let resumed = vm.has_pending();
            let before = meter.account_work(root).unwrap();
            let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
            if resumed {
                let charged = meter.account_work(root).unwrap() - before;
                assert!(charged <= 1, "recursive slice charged {charged}");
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
        let workspace = meter.workspace(vm.workspace().unwrap()).unwrap();
        assert_eq!(workspace.files.len(), 1);
        assert_eq!(workspace.files[0].path, b"/other/keep.txt");
        assert!(workspace.directory_batches.is_empty());
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn failed_recursive_operations_preserve_the_original_tree() {
        for operation in [
            "delete_dir('/tree')\n",
            "rename_dir('/tree', '/moved')\n",
            "copy_dir('/tree', '/copy')\n",
        ] {
            for budget in [0, 5, 20, 80] {
                let source = format!("{SETUP}{operation}");
                let (mut kernel, program, mut vm) = session(&source);
                let root = kernel.root();
                let mut meter = root_meter(&mut kernel);
                finish_setup(&mut vm, &program, &mut meter);
                let original = original_workspace(&vm, &meter);
                let before = meter.account_work(root).unwrap();
                meter.ledger.set_limits_for_test(
                    root,
                    ResourceLimits {
                        max_work: Some(before + budget),
                        ..limits()
                    },
                );
                let error = vm.run(&program, &mut meter).unwrap_err();
                assert_eq!(error.kind, ErrorKind::ResourceExhausted);
                assert_eq!(original_workspace(&vm, &meter), original);
                vm.dispose(&mut meter).unwrap();
                program.dispose(&mut meter).unwrap();
                assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
            }
        }
    }

    #[test]
    fn recursive_changes_are_invisible_until_commit() {
        for operation in [
            "delete_dir('/tree')\n",
            "rename_dir('/tree', '/moved')\n",
            "copy_dir('/tree', '/copy')\n",
        ] {
            let source = format!("{SETUP}{operation}");
            let committed = {
                let (mut kernel, program, mut vm) = session(&source);
                let root = kernel.root();
                let mut meter = root_meter(&mut kernel);
                finish_setup(&mut vm, &program, &mut meter);
                let original = original_workspace(&vm, &meter);
                let mut steps = 0;
                while original_workspace(&vm, &meter) == original {
                    vm.step(&program, &mut meter).unwrap();
                    steps += 1;
                }
                vm.dispose(&mut meter).unwrap();
                program.dispose(&mut meter).unwrap();
                assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
                steps
            };
            for cutoff in 0..committed {
                let (mut kernel, program, mut vm) = session(&source);
                let root = kernel.root();
                let mut meter = root_meter(&mut kernel);
                finish_setup(&mut vm, &program, &mut meter);
                let original = original_workspace(&vm, &meter);
                for _ in 0..cutoff {
                    vm.step(&program, &mut meter).unwrap();
                }
                assert_eq!(original_workspace(&vm, &meter), original);
                vm.dispose(&mut meter).unwrap();
                program.dispose(&mut meter).unwrap();
                assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
            }
        }
    }

    #[test]
    fn copy_rejects_oversized_existing_files_and_delete_allows_shrinkage() {
        let (mut kernel, program, mut vm) = session("copy_dir('/tree', '/copy')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        meter
            .seed_workspace_file(vm.workspace().unwrap(), "/tree/a", "aa")
            .unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_workspace_file_octets: 1,
                ..limits()
            },
        );
        let error = vm.run(&program, &mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::FileLimitError);
        assert_eq!(
            meter
                .workspace(vm.workspace().unwrap())
                .unwrap()
                .files
                .len(),
            1
        );
        assert_eq!(
            meter.workspace(vm.workspace().unwrap()).unwrap().files[0].path,
            b"/tree/a"
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

        let (mut kernel, program, mut vm) = session("delete_dir('/tree')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        meter
            .seed_workspace_file(vm.workspace().unwrap(), "/tree/a", "aa")
            .unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_workspace_files: 0,
                max_workspace_file_octets: 0,
                max_workspace_octets: 0,
                ..limits()
            },
        );
        vm.run(&program, &mut meter).unwrap();
        assert!(
            meter
                .workspace(vm.workspace().unwrap())
                .unwrap()
                .files
                .is_empty()
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
