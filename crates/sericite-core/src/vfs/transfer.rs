use crate::accounting::Meter;
use crate::error::{Error, ErrorKind, ResourceKind};
use crate::heap::{Handle, StringValue};
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

use super::path::{PathClassifier, PathRelation};
use super::{
    NormalizedPath, PathNormalizeJob, PreparedWorkspaceFile, WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES,
    WorkspaceFile,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileTransferKind {
    Rename,
    Copy,
}

#[derive(Debug)]
pub(crate) struct FileTransferJob {
    kind: FileTransferKind,
    workspace: Option<Handle>,
    old_normalizer: Option<PathNormalizeJob>,
    new_normalizer: Option<PathNormalizeJob>,
    old_path: Option<NormalizedPath>,
    new_path: Option<NormalizedPath>,
    source_classifier: PathClassifier,
    destination_classifier: PathClassifier,
    source: Option<usize>,
    destination_checked: bool,
    projected_storage: u64,
    prepared: Option<PreparedWorkspaceFile>,
    reserved_capacity: Option<usize>,
    position: usize,
    file_len: usize,
    enforce_workspace_limits: bool,
}

impl FileTransferJob {
    pub(crate) fn new(
        kind: FileTransferKind,
        old_source: Handle,
        new_source: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        let old_normalizer = PathNormalizeJob::new(old_source, meter)?;
        let new_normalizer = match PathNormalizeJob::new(new_source, meter) {
            Ok(job) => job,
            Err(error) => {
                old_normalizer.abort(meter);
                return Err(error);
            }
        };
        Ok(Self {
            kind,
            workspace: None,
            old_normalizer: Some(old_normalizer),
            new_normalizer: Some(new_normalizer),
            old_path: None,
            new_path: None,
            source_classifier: PathClassifier::default(),
            destination_classifier: PathClassifier::default(),
            source: None,
            destination_checked: false,
            projected_storage: 0,
            prepared: None,
            reserved_capacity: None,
            position: 0,
            file_len: 0,
            enforce_workspace_limits: true,
        })
    }

    pub(crate) fn set_workspace_limits(&mut self, enabled: bool) {
        self.enforce_workspace_limits = enabled;
    }

    fn finish_old_path(&mut self, meter: &mut Meter<'_>) {
        if let Some(path) = &mut self.old_path {
            path.release(meter);
        }
        self.old_path = None;
    }

    fn prepare(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let workspace = meter.workspace(
            self.workspace
                .ok_or_else(|| Error::internal("workspace handle is missing"))?,
        )?;
        let source = self
            .source
            .ok_or_else(|| Error::internal("transfer source file is missing"))?;
        let text_len = workspace.files[source].text.bytes.len();
        let old_storage = workspace.files[source].storage_octets();
        let current_storage = workspace.storage_octets;
        let files = workspace.files.len() as u64;
        let path = self
            .new_path
            .as_ref()
            .ok_or_else(|| Error::internal("transfer destination path is missing"))?;
        let added_storage = WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES
            .checked_add(path.bytes.len() as u64)
            .and_then(|bytes| bytes.checked_add(text_len as u64))
            .ok_or_else(|| Error::internal("workspace file storage overflow"))?;
        match self.kind {
            FileTransferKind::Rename => {
                self.projected_storage = current_storage
                    .checked_sub(old_storage)
                    .and_then(|bytes| bytes.checked_add(added_storage))
                    .ok_or_else(|| Error::internal("workspace rename storage overflow"))?;
                if self.enforce_workspace_limits {
                    meter.check_workspace_growth(
                        files,
                        files,
                        text_len as u64,
                        text_len as u64,
                        current_storage,
                        self.projected_storage,
                    )?;
                }
                self.new_path
                    .as_mut()
                    .ok_or_else(|| Error::internal("transfer destination path is missing"))?
                    .release_components(meter)?;
                self.finish_old_path(meter);
            }
            FileTransferKind::Copy => {
                self.projected_storage = current_storage
                    .checked_add(added_storage)
                    .ok_or_else(|| Error::internal("workspace copy storage overflow"))?;
                let projected_files = files
                    .checked_add(1)
                    .ok_or_else(|| Error::internal("workspace file count overflow"))?;
                if self.enforce_workspace_limits {
                    meter.check_workspace_growth(
                        files,
                        projected_files,
                        0,
                        text_len as u64,
                        current_storage,
                        self.projected_storage,
                    )?;
                }
                let mut path = self
                    .new_path
                    .take()
                    .ok_or_else(|| Error::internal("transfer destination path is missing"))?;
                if let Err(error) = path.release_components(meter) {
                    self.new_path = Some(path);
                    return Err(error);
                }
                let receipt = path
                    .receipt
                    .take()
                    .ok_or_else(|| Error::internal("transfer path receipt is missing"))?;
                self.prepared = Some(PreparedWorkspaceFile {
                    file: WorkspaceFile {
                        path: path.bytes,
                        text: StringValue::default(),
                    },
                    receipt,
                });
                let requested = size_of::<WorkspaceFile>() as u64 + text_len as u64;
                let prepared = self
                    .prepared
                    .as_mut()
                    .ok_or_else(|| Error::internal("prepared workspace file is missing"))?;
                meter.grow_scratch(&mut prepared.receipt, requested)?;
                let reserved = prepared.file.text.bytes.try_reserve_exact(text_len);
                if reserved.is_err() {
                    return Err(Error::resource(
                        ResourceKind::LiveHeapBytes,
                        meter.current_account(),
                        "workspace copy content allocation failed",
                    ));
                }
                let actual = prepared.file.text.bytes.capacity() as u64;
                if actual > text_len as u64 {
                    meter.grow_scratch(&mut prepared.receipt, actual - text_len as u64)?;
                }
                self.file_len = text_len;
            }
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
        if self.source.is_none() {
            let old_path = self
                .old_path
                .as_ref()
                .ok_or_else(|| Error::internal("transfer source path is missing"))?;
            let new_path = self
                .new_path
                .as_ref()
                .ok_or_else(|| Error::internal("transfer destination path is missing"))?;
            if old_path.bytes == b"/" || new_path.bytes == b"/" {
                return Err(Error::new(
                    ErrorKind::IsDirectory,
                    "cannot transfer a directory as a file",
                ));
            }
            let relation = self
                .source_classifier
                .step(&old_path.bytes, workspace, meter)?;
            match relation {
                Progress::Continue => return Ok(Progress::Continue),
                Progress::Done(PathRelation::File(index)) => self.source = Some(index),
                Progress::Done(PathRelation::Directory) => {
                    return Err(Error::new(
                        ErrorKind::IsDirectory,
                        "cannot transfer a directory as a file",
                    ));
                }
                Progress::Done(PathRelation::Missing | PathRelation::ParentFile) => {
                    return Err(Error::new(ErrorKind::FileNotFound, "file does not exist"));
                }
            }
            return Ok(Progress::Continue);
        }
        if !self.destination_checked {
            let new_path = self
                .new_path
                .as_ref()
                .ok_or_else(|| Error::internal("transfer destination path is missing"))?;
            let relation = self
                .destination_classifier
                .step(&new_path.bytes, workspace, meter)?;
            match relation {
                Progress::Continue => return Ok(Progress::Continue),
                Progress::Done(PathRelation::File(_)) => {
                    return Err(Error::new(
                        ErrorKind::FileExists,
                        "destination already exists",
                    ));
                }
                Progress::Done(PathRelation::Directory) => {
                    return Err(Error::new(
                        ErrorKind::IsDirectory,
                        "destination is a directory",
                    ));
                }
                Progress::Done(PathRelation::ParentFile) => {
                    return Err(Error::new(
                        ErrorKind::NotDirectory,
                        "a parent path is not a directory",
                    ));
                }
                Progress::Done(PathRelation::Missing) => self.destination_checked = true,
            }
            return Ok(Progress::Continue);
        }
        if self.kind == FileTransferKind::Copy && self.prepared.is_none()
            || self.kind == FileTransferKind::Rename && self.old_path.is_some()
        {
            self.prepare(meter)?;
            return Ok(Progress::Continue);
        }
        let source = self
            .source
            .ok_or_else(|| Error::internal("transfer source file is missing"))?;
        match self.kind {
            FileTransferKind::Rename => {
                meter.work(1)?;
                meter.rename_workspace_file(
                    workspace,
                    source,
                    &mut self.new_path,
                    self.projected_storage,
                )?;
                Ok(Progress::Done(Value::None))
            }
            FileTransferKind::Copy => {
                if self.position < self.file_len {
                    let byte = meter.workspace(workspace)?.files[source].text.bytes[self.position];
                    meter.work(1)?;
                    let file = &mut self
                        .prepared
                        .as_mut()
                        .ok_or_else(|| Error::internal("prepared workspace file is missing"))?
                        .file;
                    if byte & 0xc0 != 0x80 {
                        file.text.codepoints += 1;
                    }
                    file.text.bytes.push(byte);
                    self.position += 1;
                    return Ok(Progress::Continue);
                }
                if self.reserved_capacity.is_none() {
                    let receipt = &mut self
                        .prepared
                        .as_mut()
                        .ok_or_else(|| Error::internal("prepared workspace file is missing"))?
                        .receipt;
                    self.reserved_capacity =
                        Some(meter.reserve_workspace_file_slot(workspace, receipt)?);
                    return Ok(Progress::Continue);
                }
                meter.work(1)?;
                meter.commit_workspace_file(
                    workspace,
                    None,
                    &mut self.prepared,
                    self.projected_storage,
                )?;
                self.finish_old_path(meter);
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
        self.finish_old_path(meter);
        if let Some(path) = &mut self.new_path {
            path.release(meter);
        }
        let shrunk = if let (Some(workspace), Some(capacity)) =
            (self.workspace, self.reserved_capacity.take())
        {
            meter.shrink_workspace_files(workspace, capacity)
        } else {
            Ok(())
        };
        if let Some(prepared) = self.prepared.take() {
            meter.release_scratch(prepared.receipt);
        }
        shrunk
    }
}

impl Trace for FileTransferJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.workspace.trace_handles(visitor);
        self.old_normalizer.trace_handles(visitor);
        self.new_normalizer.trace_handles(visitor);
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

    fn limits() -> ResourceLimits {
        ResourceLimits {
            max_work: None,
            ..ResourceLimits::default()
        }
    }

    #[test]
    fn failed_rename_preserves_source_and_releases_destination_path() {
        for budget in [0, 1, 4, 12] {
            let (mut kernel, program, mut vm) =
                session("write_file('/old', 'source')\nrename_file('/old', '/new/long/path')\n");
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            while meter
                .workspace(vm.workspace().unwrap())
                .unwrap()
                .files
                .is_empty()
            {
                vm.step(&program, &mut meter).unwrap();
            }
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
            let workspace = meter.workspace(vm.workspace().unwrap()).unwrap();
            assert_eq!(workspace.files.len(), 1);
            assert_eq!(workspace.files[0].path, b"/old");
            assert_eq!(workspace.files[0].text.bytes, b"source");
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "budget {budget}");
        }
    }

    #[test]
    fn failed_copy_preserves_source_and_never_commits_destination() {
        for budget in [0, 1, 4, 12] {
            let (mut kernel, program, mut vm) = session(
                "write_file('/source', 'source text')\ncopy_file('/source', '/new/copy')\n",
            );
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            while meter
                .workspace(vm.workspace().unwrap())
                .unwrap()
                .files
                .is_empty()
            {
                vm.step(&program, &mut meter).unwrap();
            }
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
            let workspace = meter.workspace(vm.workspace().unwrap()).unwrap();
            assert_eq!(workspace.files.len(), 1);
            assert_eq!(workspace.files[0].path, b"/source");
            assert_eq!(workspace.files[0].text.bytes, b"source text");
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "budget {budget}");
        }
    }

    #[test]
    fn transfer_jobs_are_bounded_and_survive_collection_at_every_slice() {
        let (mut kernel, program, mut vm) = session(
            "write_file('/old', 'content')\nrename_file('/old', '/new')\ncopy_file('/new', '/copy')\n",
        );
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        loop {
            let resumed = vm.has_pending();
            let before = meter.account_work(root).unwrap();
            let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
            if resumed {
                assert!(meter.account_work(root).unwrap() - before <= 1);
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
        assert_eq!(workspace.files.len(), 2);
        assert!(workspace.files.iter().any(|file| file.path == b"/new"));
        assert!(workspace.files.iter().any(|file| file.path == b"/copy"));
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn rename_releases_only_the_old_path_allocation() {
        let (mut kernel, program, mut vm) = session(
            "write_file('/a/very/long/source/path', 'content')\nrename_file('/a/very/long/source/path', '/x')\n",
        );
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        while meter
            .workspace(vm.workspace().unwrap())
            .unwrap()
            .files
            .is_empty()
        {
            vm.step(&program, &mut meter).unwrap();
        }
        let before = meter.live_heap_bytes(root).unwrap();
        let old_capacity = meter.workspace(vm.workspace().unwrap()).unwrap().files[0]
            .path
            .capacity();
        while meter.workspace(vm.workspace().unwrap()).unwrap().files[0].path != b"/x" {
            vm.step(&program, &mut meter).unwrap();
        }
        let after = meter.live_heap_bytes(root).unwrap();
        let new_capacity = meter.workspace(vm.workspace().unwrap()).unwrap().files[0]
            .path
            .capacity();
        assert_eq!(before - after, (old_capacity - new_capacity) as u64);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
