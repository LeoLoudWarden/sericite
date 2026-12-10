use crate::accounting::Meter;
use crate::error::{Error, ErrorKind, ResourceKind};
use crate::heap::{Handle, StringValue};
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

use super::{
    NormalizedPath, PathNormalizeJob, PreparedWorkspaceFile, WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES,
    WorkspaceFile,
};

type Candidate = (usize, usize, Option<(u8, u8)>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceMutationKind {
    WriteFile,
    DeleteFile,
}

#[derive(Debug)]
pub(crate) struct WorkspaceMutationJob {
    kind: WorkspaceMutationKind,
    workspace: Option<Handle>,
    text: Option<Handle>,
    normalizer: Option<PathNormalizeJob>,
    path: Option<NormalizedPath>,
    candidate: usize,
    comparison: usize,
    target: Option<usize>,
    projected_storage: u64,
    prepared: Option<PreparedWorkspaceFile>,
    reserved_capacity: Option<usize>,
    position: usize,
    file_len: usize,
}

impl WorkspaceMutationJob {
    pub(crate) fn new(
        kind: WorkspaceMutationKind,
        path: Handle,
        text: Option<Handle>,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Ok(Self {
            kind,
            workspace: None,
            text,
            normalizer: Some(PathNormalizeJob::new(path, meter)?),
            path: None,
            candidate: 0,
            comparison: 0,
            target: None,
            projected_storage: 0,
            prepared: None,
            reserved_capacity: None,
            position: 0,
            file_len: 0,
        })
    }

    fn finish_path(&mut self, meter: &mut Meter<'_>) {
        if let Some(path) = &mut self.path {
            path.release(meter);
        }
        self.path = None;
    }

    fn prepare_write(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        let text = self
            .text
            .ok_or_else(|| Error::internal("workspace write text is missing"))?;
        let text_len = meter.string(text)?.bytes.len();
        let (current_files, current_storage, previous_file_octets, previous_storage) = {
            let workspace = meter.workspace(
                self.workspace
                    .ok_or_else(|| Error::internal("workspace handle is missing"))?,
            )?;
            let previous = self.target.map(|index| &workspace.files[index]);
            (
                workspace.files.len() as u64,
                workspace.storage_octets,
                previous.map_or(0, |file| file.text.bytes.len() as u64),
                previous.map_or(0, WorkspaceFile::storage_octets),
            )
        };
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?;
        let added_storage = WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES
            .checked_add(path.bytes.len() as u64)
            .and_then(|bytes| bytes.checked_add(text_len as u64))
            .ok_or_else(|| Error::internal("workspace file storage overflow"))?;
        self.projected_storage = current_storage
            .checked_sub(previous_storage)
            .and_then(|bytes| bytes.checked_add(added_storage))
            .ok_or_else(|| Error::internal("workspace storage projection overflow"))?;
        let projected_files = if self.target.is_some() {
            current_files
        } else {
            current_files
                .checked_add(1)
                .ok_or_else(|| Error::internal("workspace file count overflow"))?
        };
        meter.check_workspace_growth(
            current_files,
            projected_files,
            previous_file_octets,
            text_len as u64,
            current_storage,
            self.projected_storage,
        )?;

        let mut path = self
            .path
            .take()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?;
        let receipt = path
            .receipt
            .take()
            .ok_or_else(|| Error::internal("workspace path receipt is missing"))?;
        let requested = size_of::<WorkspaceFile>() as u64 + text_len as u64;
        self.prepared = Some(PreparedWorkspaceFile {
            file: WorkspaceFile {
                path: path.bytes,
                text: StringValue::default(),
            },
            receipt,
        });
        let receipt = &mut self
            .prepared
            .as_mut()
            .expect("prepared workspace file was just installed")
            .receipt;
        meter.grow_scratch(receipt, requested)?;
        let reserved = self
            .prepared
            .as_mut()
            .expect("prepared workspace file was just installed")
            .file
            .text
            .bytes
            .try_reserve_exact(text_len);
        if reserved.is_err() {
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "workspace file content allocation failed",
            ));
        }
        let actual = self
            .prepared
            .as_ref()
            .expect("prepared workspace file was just installed")
            .file
            .text
            .bytes
            .capacity() as u64;
        if actual > text_len as u64 {
            let receipt = &mut self
                .prepared
                .as_mut()
                .expect("prepared workspace file was just installed")
                .receipt;
            meter.grow_scratch(receipt, actual - text_len as u64)?;
        }
        self.file_len = text_len;
        Ok(())
    }

    fn step_write(
        &mut self,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        if self.prepared.is_none() {
            self.prepare_write(meter)?;
            return Ok(Progress::Continue);
        }
        if self.position < self.file_len {
            let byte = meter
                .string(
                    self.text
                        .ok_or_else(|| Error::internal("workspace write text is missing"))?,
                )?
                .bytes[self.position];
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
        if self.target.is_none() && self.reserved_capacity.is_none() {
            let receipt = &mut self
                .prepared
                .as_mut()
                .ok_or_else(|| Error::internal("prepared workspace file is missing"))?
                .receipt;
            self.reserved_capacity = Some(meter.reserve_workspace_file_slot(workspace, receipt)?);
            return Ok(Progress::Continue);
        }
        meter.work(1)?;
        meter.commit_workspace_file(
            workspace,
            self.target,
            &mut self.prepared,
            self.projected_storage,
        )?;
        Ok(Progress::Done(Value::None))
    }

    fn candidate(&self, meter: &Meter<'_>, workspace: Handle) -> Result<Option<Candidate>, Error> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?
            .as_bytes();
        Ok(meter
            .workspace(workspace)?
            .files
            .get(self.candidate)
            .map(|file| {
                let length = path.len().min(file.path.len());
                let byte = (self.comparison < length)
                    .then(|| (file.path[self.comparison], path[self.comparison]));
                (file.path.len(), path.len(), byte)
            }))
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
        if self.prepared.is_some() {
            return self.step_write(workspace, meter);
        }
        if self.kind == WorkspaceMutationKind::DeleteFile
            && let Some(target) = self.target
        {
            meter.work(1)?;
            meter.delete_workspace_file(workspace, target)?;
            return Ok(Progress::Done(Value::None));
        }
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?
            .as_bytes();
        if path == b"/" {
            return Err(Error::new(
                ErrorKind::IsDirectory,
                "cannot modify a directory as a file",
            ));
        }
        let Some((file_path_len, path_len, byte)) = self.candidate(meter, workspace)? else {
            return match self.kind {
                WorkspaceMutationKind::WriteFile => {
                    self.step_write(workspace, meter)?;
                    Ok(Progress::Continue)
                }
                WorkspaceMutationKind::DeleteFile => {
                    Err(Error::new(ErrorKind::FileNotFound, "file does not exist"))
                }
            };
        };
        if let Some((file_byte, path_byte)) = byte {
            meter.work(1)?;
            if file_byte == path_byte {
                self.comparison += 1;
            } else {
                self.candidate += 1;
                self.comparison = 0;
            }
            return Ok(Progress::Continue);
        }
        meter.work(1)?;
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| Error::internal("normalized workspace path is missing"))?
            .as_bytes();
        let exact = path_len == file_path_len;
        let target_directory = path_len < file_path_len && {
            let workspace = meter.workspace(workspace)?;
            workspace.files[self.candidate].path[path_len] == b'/'
        };
        let parent_file = file_path_len < path_len && path[file_path_len] == b'/';
        match self.kind {
            WorkspaceMutationKind::WriteFile if exact => {
                self.target = Some(self.candidate);
                self.step_write(workspace, meter)?;
                Ok(Progress::Continue)
            }
            WorkspaceMutationKind::WriteFile if target_directory => Err(Error::new(
                ErrorKind::IsDirectory,
                "cannot write a directory as a file",
            )),
            WorkspaceMutationKind::WriteFile if parent_file => Err(Error::new(
                ErrorKind::NotDirectory,
                "a parent path is not a directory",
            )),
            WorkspaceMutationKind::WriteFile => {
                self.candidate += 1;
                self.comparison = 0;
                Ok(Progress::Continue)
            }
            WorkspaceMutationKind::DeleteFile if exact => {
                self.target = Some(self.candidate);
                self.finish_path(meter);
                Ok(Progress::Continue)
            }
            WorkspaceMutationKind::DeleteFile if target_directory => Err(Error::new(
                ErrorKind::IsDirectory,
                "cannot delete a directory as a file",
            )),
            WorkspaceMutationKind::DeleteFile => {
                self.candidate += 1;
                self.comparison = 0;
                Ok(Progress::Continue)
            }
        }
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(normalizer) = self.normalizer.take() {
            normalizer.abort(meter);
        }
        self.finish_path(meter);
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

impl Trace for WorkspaceMutationJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.workspace.trace_handles(visitor);
        self.text.trace_handles(visitor);
        self.normalizer.trace_handles(visitor);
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

    #[test]
    fn collection_between_every_mutation_slice_preserves_files_and_jobs() {
        let (mut kernel, program, mut vm) = session(
            "write_file('/a/b.txt', 'first')\nwrite_file('/a/c.txt', 'second')\nwrite_file('/a/b.txt', '绢🙂')\ndelete_file('/a/c.txt')\n",
        );
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        loop {
            let resumed = vm.has_pending();
            let before = meter.account_work(root).unwrap();
            let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
            if resumed {
                let charged = meter.account_work(root).unwrap() - before;
                assert!(charged <= 1, "resumed mutation slice charged {charged}");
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
        let workspace = meter.workspace(vm.workspace()).unwrap();
        assert_eq!(workspace.files.len(), 1);
        assert_eq!(workspace.files[0].path, b"/a/b.txt");
        assert_eq!(workspace.files[0].text.bytes, "绢🙂".as_bytes());
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn delete_releases_file_payload_and_retains_only_table_capacity() {
        let (mut kernel, program, mut vm) =
            session("write_file('/a/b', 'contents')\ndelete_file('/a/b')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        while meter.workspace(vm.workspace()).unwrap().files.is_empty() {
            vm.step(&program, &mut meter).unwrap();
        }
        let before = meter.live_heap_bytes(root).unwrap();
        let file_bytes = meter.workspace(vm.workspace()).unwrap().files[0].heap_bytes();
        while !meter.workspace(vm.workspace()).unwrap().files.is_empty() {
            vm.step(&program, &mut meter).unwrap();
        }
        let after = meter.live_heap_bytes(root).unwrap();
        assert_eq!(before - after, file_bytes);
        let workspace = meter.workspace(vm.workspace()).unwrap();
        assert_eq!(workspace.storage_octets, 0);
        assert!(workspace.files.capacity() > 0);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn failed_overwrite_preserves_old_content_and_releases_prepared_storage() {
        let source = "write_file('/a', 'old')\nwrite_file('/a', 'replacement text')\n";
        for budget in [0, 1, 4, 12] {
            let (mut kernel, program, mut vm) = session(source);
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            while meter.workspace(vm.workspace()).unwrap().files.is_empty() {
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
            let workspace = meter.workspace(vm.workspace()).unwrap();
            assert_eq!(workspace.files.len(), 1);
            assert_eq!(workspace.files[0].text.bytes, b"old");
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "budget {budget}");
        }
    }

    #[test]
    fn heap_rejection_during_overwrite_does_not_replace_the_old_file() {
        let (mut kernel, program, mut vm) =
            session("write_file('/a', 'old')\nwrite_file('/a', 'a much longer replacement')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        while meter.workspace(vm.workspace()).unwrap().files.is_empty() {
            vm.step(&program, &mut meter).unwrap();
        }
        let live = meter.live_heap_bytes(root).unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_live_heap_bytes: live + 16,
                ..limits()
            },
        );
        let error = vm.run(&program, &mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        let workspace = meter.workspace(vm.workspace()).unwrap();
        assert_eq!(workspace.files.len(), 1);
        assert_eq!(workspace.files[0].text.bytes, b"old");
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn failure_after_file_slot_reservation_shrinks_and_leaves_no_file() {
        let (mut kernel, program, mut vm) = session("write_file('/new', 'contents')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        loop {
            vm.step(&program, &mut meter).unwrap();
            let workspace = meter.workspace(vm.workspace()).unwrap();
            if workspace.files.is_empty() && workspace.files.capacity() != 0 {
                break;
            }
        }
        let before = meter.account_work(root).unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_work: Some(before),
                ..limits()
            },
        );
        let error = vm.run(&program, &mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        let workspace = meter.workspace(vm.workspace()).unwrap();
        assert!(workspace.files.is_empty());
        assert!(workspace.files.capacity() > 0);
        assert_eq!(workspace.storage_octets, 0);
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn disposing_a_running_child_aborts_nested_writes_at_every_slice() {
        let source = "vm = VM(\"write_file('/nested/file.txt', 'child contents')\")\nvm.run()\n";
        let total = {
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
        };
        for cutoff in 0..total {
            let (mut kernel, program, mut vm) = session(source);
            let root = kernel.root();
            let mut meter = root_meter(&mut kernel);
            for _ in 0..cutoff {
                vm.step(&program, &mut meter).unwrap();
            }
            vm.dispose(&mut meter)
                .unwrap_or_else(|error| panic!("dispose failed at cutoff {cutoff}: {error:?}"));
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "cutoff {cutoff}");
        }
    }

    #[test]
    fn shrinking_and_deleting_remain_allowed_above_current_file_limits() {
        let (mut kernel, program, mut vm) =
            session("write_file('/a', '')\nwrite_file('/a', 'rejected')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        meter
            .seed_workspace_file(vm.workspace(), "/a", "old")
            .unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_workspace_file_octets: 0,
                max_workspace_octets: 0,
                ..limits()
            },
        );
        let error = vm.run(&program, &mut meter).unwrap_err();
        assert_eq!(error.kind, ErrorKind::FileLimitError);
        let workspace = meter.workspace(vm.workspace()).unwrap();
        assert!(workspace.files[0].text.bytes.is_empty());
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);

        let (mut kernel, program, mut vm) = session("delete_file('/a')\n");
        let root = kernel.root();
        let mut meter = root_meter(&mut kernel);
        meter
            .seed_workspace_file(vm.workspace(), "/a", "old")
            .unwrap();
        meter.ledger.set_limits_for_test(
            root,
            ResourceLimits {
                max_workspace_files: 0,
                max_workspace_octets: 0,
                ..limits()
            },
        );
        vm.run(&program, &mut meter).unwrap();
        assert!(meter.workspace(vm.workspace()).unwrap().files.is_empty());
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }
}
