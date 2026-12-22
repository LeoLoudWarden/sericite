use crate::accounting::{AccountId, AllocationReceipt, Meter};
use crate::error::{Error, ErrorKind, ResourceKind};
use crate::heap::{Handle, StringValue};
use crate::job::Progress;
use crate::trace::Trace;
use crate::value::Value;

pub(crate) mod directory;
pub(crate) mod mutation;
pub(crate) mod path;
pub(crate) mod transfer;
pub(crate) mod tree;

pub const WORKSPACE_OVERHEAD_BYTES: u64 = 64;
pub const WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES: u64 = 64;
pub const WORKSPACE_DIRECTORY_STORAGE_OVERHEAD_BYTES: u64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceOwner(pub(crate) AccountId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceAttachment {
    Attached(WorkspaceOwner),
    #[default]
    Detached,
    Consumed,
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceFile {
    pub(crate) path: Vec<u8>,
    pub(crate) text: StringValue,
}

impl WorkspaceFile {
    pub(crate) fn heap_bytes(&self) -> u64 {
        size_of::<Self>() as u64 + self.path.capacity() as u64 + self.text.bytes.capacity() as u64
    }

    pub(crate) fn storage_octets(&self) -> u64 {
        WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES
            + self.path.len() as u64
            + self.text.bytes.len() as u64
    }
}

#[derive(Debug)]
pub(crate) struct PreparedWorkspaceFile {
    pub(crate) file: WorkspaceFile,
    pub(crate) receipt: AllocationReceipt,
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceDirectory {
    pub(crate) path: Vec<u8>,
}

impl WorkspaceDirectory {
    pub(crate) fn storage_octets(&self) -> u64 {
        WORKSPACE_DIRECTORY_STORAGE_OVERHEAD_BYTES + self.path.len() as u64
    }
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceDirectoryBatch {
    pub(crate) directories: Vec<WorkspaceDirectory>,
}

#[derive(Debug)]
pub(crate) struct PreparedWorkspaceDirectoryBatch {
    pub(crate) batch: WorkspaceDirectoryBatch,
    pub(crate) receipt: AllocationReceipt,
}

#[derive(Debug)]
pub(crate) struct PreparedWorkspaceTree {
    pub(crate) files: Vec<WorkspaceFile>,
    pub(crate) directory_batches: Vec<WorkspaceDirectoryBatch>,
    pub(crate) storage_octets: u64,
    pub(crate) receipt: AllocationReceipt,
}

#[derive(Debug, Default, Clone)]
pub struct VirtualFileSystem {
    pub(crate) files: Vec<WorkspaceFile>,
    pub(crate) directory_batches: Vec<WorkspaceDirectoryBatch>,
    pub(crate) storage_octets: u64,
    pub(crate) attachment: WorkspaceAttachment,
}

impl VirtualFileSystem {
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn directory_count(&self) -> usize {
        self.directory_batches
            .iter()
            .map(|batch| batch.directories.len())
            .sum()
    }

    pub fn storage_octets(&self) -> u64 {
        self.storage_octets
    }

    pub(crate) fn staged_heap_bytes(&self) -> Result<u64, Error> {
        fn add(total: &mut u64, amount: u64) -> Result<(), Error> {
            *total = total
                .checked_add(amount)
                .ok_or_else(|| Error::internal("staged workspace size overflow"))?;
            Ok(())
        }

        let mut bytes = WORKSPACE_OVERHEAD_BYTES;
        add(
            &mut bytes,
            (self.files.capacity() as u64)
                .checked_mul(size_of::<WorkspaceFile>() as u64)
                .ok_or_else(|| Error::internal("staged workspace size overflow"))?,
        )?;
        add(
            &mut bytes,
            (self.directory_batches.capacity() as u64)
                .checked_mul(size_of::<WorkspaceDirectoryBatch>() as u64)
                .ok_or_else(|| Error::internal("staged workspace size overflow"))?,
        )?;
        for file in &self.files {
            add(&mut bytes, file.path.capacity() as u64)?;
            add(&mut bytes, file.text.bytes.capacity() as u64)?;
        }
        for batch in &self.directory_batches {
            add(
                &mut bytes,
                (batch.directories.capacity() as u64)
                    .checked_mul(size_of::<WorkspaceDirectory>() as u64)
                    .ok_or_else(|| Error::internal("staged workspace size overflow"))?,
            )?;
            for directory in &batch.directories {
                add(&mut bytes, directory.path.capacity() as u64)?;
            }
        }
        Ok(bytes)
    }

    pub fn attachment(&self) -> WorkspaceAttachment {
        self.attachment
    }

    pub fn detach(&mut self) {
        self.attachment = WorkspaceAttachment::Detached;
    }

    pub(crate) fn consume(&mut self) -> Self {
        self.attachment = WorkspaceAttachment::Consumed;
        Self {
            files: std::mem::take(&mut self.files),
            directory_batches: std::mem::take(&mut self.directory_batches),
            storage_octets: std::mem::take(&mut self.storage_octets),
            attachment: WorkspaceAttachment::Detached,
        }
    }
}

#[derive(Debug)]
pub(crate) struct NormalizedPath {
    pub(crate) bytes: Vec<u8>,
    components: Vec<usize>,
    pub(crate) receipt: Option<AllocationReceipt>,
}

impl NormalizedPath {
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn release_components(&mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if self.components.capacity() == 0 {
            return Ok(());
        }
        let bytes = self.components.capacity() as u64 * size_of::<usize>() as u64;
        let receipt = self
            .receipt
            .as_mut()
            .ok_or_else(|| Error::internal("normalized path components require a receipt"))?;
        meter.release_scratch_bytes(receipt, bytes)?;
        self.components = Vec::new();
        Ok(())
    }

    fn release(&mut self, meter: &mut Meter<'_>) {
        if let Some(receipt) = self.receipt.take() {
            meter.release_scratch(receipt);
        }
    }

    pub(crate) fn into_string(mut self, meter: &mut Meter<'_>) -> Result<String, Error> {
        if let Err(error) = self.release_components(meter) {
            self.release(meter);
            return Err(error);
        }
        self.release(meter);
        String::from_utf8(self.bytes)
            .map_err(|_| Error::internal("normalized workspace path is not valid UTF-8"))
    }
}

#[derive(Debug)]
pub(crate) struct PathNormalizeJob {
    source: Handle,
    position: usize,
    segment_start: Option<usize>,
    bytes: Vec<u8>,
    components: Vec<usize>,
    receipt: Option<AllocationReceipt>,
}

impl PathNormalizeJob {
    pub(crate) fn new(source: Handle, meter: &mut Meter<'_>) -> Result<Self, Error> {
        meter.work(1)?;
        let source_len = meter.string(source)?.bytes.len();
        let byte_capacity = source_len
            .checked_add(1)
            .ok_or_else(|| Error::internal("workspace path capacity overflow"))?;
        let component_capacity = source_len / 2 + 1;
        let component_bytes = (component_capacity as u64)
            .checked_mul(size_of::<usize>() as u64)
            .ok_or_else(|| Error::internal("workspace path capacity overflow"))?;
        let requested = (byte_capacity as u64)
            .checked_add(component_bytes)
            .ok_or_else(|| Error::internal("workspace path capacity overflow"))?;
        let mut receipt = meter.allocate_scratch(requested)?;
        let mut bytes = Vec::new();
        let mut components = Vec::new();
        if bytes.try_reserve_exact(byte_capacity).is_err()
            || components.try_reserve_exact(component_capacity).is_err()
        {
            meter.release_scratch(receipt);
            return Err(Error::resource(
                ResourceKind::LiveHeapBytes,
                meter.current_account(),
                "workspace path allocation failed",
            ));
        }
        let actual =
            bytes.capacity() as u64 + components.capacity() as u64 * size_of::<usize>() as u64;
        if actual > requested
            && let Err(error) = meter.grow_scratch(&mut receipt, actual - requested)
        {
            meter.release_scratch(receipt);
            return Err(error);
        }
        Ok(Self {
            source,
            position: 0,
            segment_start: None,
            bytes,
            components,
            receipt: Some(receipt),
        })
    }

    fn finish_segment(&mut self) {
        let Some(start) = self.segment_start.take() else {
            return;
        };
        match &self.bytes[start + 1..] {
            b"." => {
                self.bytes.truncate(start);
                self.components.pop();
            }
            b".." => {
                self.bytes.truncate(start);
                self.components.pop();
                if let Some(previous) = self.components.pop() {
                    self.bytes.truncate(previous);
                }
            }
            _ => {}
        }
    }

    fn consume(&mut self, byte: u8) {
        if byte == b'/' {
            self.finish_segment();
            return;
        }
        if self.segment_start.is_none() {
            let start = self.bytes.len();
            self.bytes.push(b'/');
            self.components.push(start);
            self.segment_start = Some(start);
        }
        self.bytes.push(byte);
    }

    pub(crate) fn step(
        &mut self,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<NormalizedPath>, Error> {
        if let Some(&byte) = meter.string(self.source)?.bytes.get(self.position) {
            meter.work(1)?;
            self.consume(byte);
            self.position += 1;
            return Ok(Progress::Continue);
        }
        self.finish_segment();
        if self.bytes.is_empty() {
            self.bytes.push(b'/');
        }
        let receipt = self
            .receipt
            .take()
            .ok_or_else(|| Error::internal("workspace path receipt is missing"))?;
        Ok(Progress::Done(NormalizedPath {
            bytes: std::mem::take(&mut self.bytes),
            components: std::mem::take(&mut self.components),
            receipt: Some(receipt),
        }))
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) {
        if let Some(receipt) = self.receipt.take() {
            meter.release_scratch(receipt);
        }
    }
}

impl Trace for PathNormalizeJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.source.trace_handles(visitor);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceQueryKind {
    ReadFile,
    PathExists,
}

#[derive(Debug)]
pub(crate) struct WorkspaceQueryJob {
    kind: WorkspaceQueryKind,
    owner: Option<AccountId>,
    workspace: Option<Handle>,
    normalizer: Option<PathNormalizeJob>,
    path: Option<NormalizedPath>,
    classifier: path::PathClassifier,
    candidate: usize,
    output: Option<Handle>,
    created: Option<Handle>,
    position: usize,
    file_len: usize,
}

impl WorkspaceQueryJob {
    pub(crate) fn new(
        kind: WorkspaceQueryKind,
        source: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Self, Error> {
        Ok(Self {
            kind,
            owner: None,
            workspace: None,
            normalizer: Some(PathNormalizeJob::new(source, meter)?),
            path: None,
            classifier: path::PathClassifier::default(),
            candidate: 0,
            output: None,
            created: None,
            position: 0,
            file_len: 0,
        })
    }

    pub(crate) fn with_owner(mut self, owner: AccountId) -> Self {
        self.owner = Some(owner);
        self
    }

    fn finish_path(&mut self, meter: &mut Meter<'_>) {
        if let Some(path) = &mut self.path {
            path.release(meter);
        }
        self.path = None;
    }

    fn finish_immediate(&mut self, value: Value, meter: &mut Meter<'_>) -> Progress<Value> {
        self.finish_path(meter);
        Progress::Done(value)
    }

    pub(crate) fn step(
        &mut self,
        workspace: Handle,
        meter: &mut Meter<'_>,
    ) -> Result<Progress<Value>, Error> {
        let previous = meter.workspace_owner;
        if self.owner.is_some() {
            meter.workspace_owner = self.owner;
        }
        let result = self.step_inner(workspace, meter);
        meter.workspace_owner = previous;
        result
    }

    fn step_inner(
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
        if self.output.is_none() && self.created.is_none() {
            let path = self
                .path
                .as_ref()
                .ok_or_else(|| Error::internal("normalized workspace path is missing"))?
                .as_bytes();
            if path == b"/" {
                return match self.kind {
                    WorkspaceQueryKind::PathExists => {
                        Ok(self.finish_immediate(Value::Bool(true), meter))
                    }
                    WorkspaceQueryKind::ReadFile => Err(Error::new(
                        ErrorKind::IsDirectory,
                        "cannot read a directory as a file",
                    )),
                };
            }
            let relation = self.classifier.step(path, workspace, meter)?;
            let Progress::Done(relation) = relation else {
                return Ok(Progress::Continue);
            };
            return match relation {
                path::PathRelation::File(index) => match self.kind {
                    WorkspaceQueryKind::PathExists => {
                        Ok(self.finish_immediate(Value::Bool(true), meter))
                    }
                    WorkspaceQueryKind::ReadFile => {
                        self.candidate = index;
                        self.file_len = meter.workspace(workspace)?.files[index].text.bytes.len();
                        let output = meter.allocate_string(self.file_len)?;
                        self.finish_path(meter);
                        self.output = Some(output);
                        Ok(Progress::Continue)
                    }
                },
                path::PathRelation::Directory => match self.kind {
                    WorkspaceQueryKind::PathExists => {
                        Ok(self.finish_immediate(Value::Bool(true), meter))
                    }
                    WorkspaceQueryKind::ReadFile => Err(Error::new(
                        ErrorKind::IsDirectory,
                        "cannot read a directory as a file",
                    )),
                },
                path::PathRelation::Missing | path::PathRelation::ParentFile => {
                    self.finish_path(meter);
                    match self.kind {
                        WorkspaceQueryKind::PathExists => Ok(Progress::Done(Value::Bool(false))),
                        WorkspaceQueryKind::ReadFile => {
                            Err(Error::new(ErrorKind::FileNotFound, "file does not exist"))
                        }
                    }
                }
            };
        }
        if let Some(output) = self.output {
            if self.position < self.file_len {
                let byte =
                    meter.workspace(workspace)?.files[self.candidate].text.bytes[self.position];
                meter.write_render_byte(output, byte)?;
                self.position += 1;
                return Ok(Progress::Continue);
            }
            self.output = None;
            self.created = Some(output);
            return Ok(Progress::Done(Value::String(output)));
        }
        Err(Error::internal("workspace query has already finished"))
    }

    pub(crate) fn created_len(&self) -> usize {
        usize::from(self.output.is_some() || self.created.is_some())
    }

    pub(crate) fn take_created(&mut self) -> Option<Handle> {
        self.created.take()
    }

    pub(crate) fn abort(mut self, meter: &mut Meter<'_>) -> Result<(), Error> {
        if let Some(normalizer) = self.normalizer.take() {
            normalizer.abort(meter);
        }
        self.finish_path(meter);
        if let Some(output) = self.output.take().or_else(|| self.created.take()) {
            meter.release(output)?;
        }
        Ok(())
    }
}

impl Trace for WorkspaceQueryJob {
    fn trace_handles(&self, visitor: &mut dyn FnMut(Handle)) {
        self.workspace.trace_handles(visitor);
        self.normalizer.trace_handles(visitor);
        self.output.trace_handles(visitor);
        self.created.trace_handles(visitor);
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

    #[test]
    fn normalization_clamps_parents_and_preserves_unicode() {
        let (mut kernel, program, vm) = session("path = ''\n");
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        for (input, expected) in [
            ("", "/"),
            ("/", "/"),
            ("notes/./draft.txt", "/notes/draft.txt"),
            ("/notes//../today.txt", "/today.txt"),
            ("../../outside.txt", "/outside.txt"),
            ("a/../../b", "/b"),
            ("a/.../b", "/a/.../b"),
            ("绢/🙂/..", "/绢"),
        ] {
            let source = meter.allocate_string(input.len()).unwrap();
            meter.string_mut(source).unwrap().bytes = input.as_bytes().to_vec();
            meter.string_mut(source).unwrap().codepoints = input.chars().count() as u64;
            let mut job = PathNormalizeJob::new(source, &mut meter).unwrap();
            let mut path = loop {
                match job.step(&mut meter).unwrap() {
                    Progress::Continue => {}
                    Progress::Done(path) => break path,
                }
            };
            assert_eq!(path.as_bytes(), expected.as_bytes(), "input {input:?}");
            path.release(&mut meter);
            meter.release(source).unwrap();
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn seeded_file_supports_read_existence_and_catchable_errors() {
        let source = "print(read_file('../../notes//./draft.txt'))\nfor path in ['/', '/notes', '/notes/draft.txt', '/notes/draft.txt/more', '/none']:\n    print(path_exists(path))\ntry:\n    read_file('/notes')\nexcept is_directory:\n    print('directory')\ntry:\n    read_file('/none')\nexcept file_not_found:\n    print('missing')\n";
        let (mut kernel, program, mut vm) = session(source);
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        meter
            .seed_workspace_file(vm.workspace().unwrap(), "/notes/draft.txt", "绢🙂\n")
            .unwrap();
        vm.run(&program, &mut meter).unwrap();
        assert_eq!(
            String::from_utf8(vm.stdout().bytes()).unwrap(),
            "绢🙂\n\nTrue\nTrue\nTrue\nFalse\nFalse\ndirectory\nmissing\n"
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn parent_and_child_read_only_their_own_files() {
        let (mut kernel, program, mut vm) = session(
            "vm = VM(\"try:\\n    read_file('/missing')\\nexcept file_not_found:\\n    print('caught')\\nprint(read_file('/config.txt'))\\nprint(path_exists('/parent.txt'))\")\nprint(vm.run(), end='')\nprint(vm.run(), end='')\nprint(read_file('/config.txt'))\n",
        );
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        meter
            .seed_workspace_file(vm.workspace().unwrap(), "/config.txt", "parent")
            .unwrap();
        meter
            .seed_workspace_file(vm.workspace().unwrap(), "/parent.txt", "parent only")
            .unwrap();
        while vm.register(&program, "vm").is_none() {
            vm.step(&program, &mut meter).unwrap();
        }
        let child = vm.register(&program, "vm").and_then(Value::as_vm).unwrap();
        let child_account = meter.vm(child).unwrap().child_account().unwrap();
        let child_workspace = meter.vm(child).unwrap().workspace().unwrap();
        let mut child_route = meter.ledger.route(&[child_account]).unwrap();
        meter.swap_route(&mut child_route);
        meter
            .seed_workspace_file(child_workspace, "/config.txt", "child")
            .unwrap();
        meter.swap_route(&mut child_route);
        vm.run(&program, &mut meter).unwrap();
        assert_eq!(
            String::from_utf8(vm.stdout().bytes()).unwrap(),
            "caught\nchild\nFalse\ncaught\nchild\nFalse\nparent\n"
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn collection_during_path_and_copy_jobs_preserves_workspace_and_output() {
        let (mut kernel, program, mut vm) =
            session("print(path_exists('/a/b/c.txt'))\nprint(read_file('/a/b/c.txt'))\n");
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        meter
            .seed_workspace_file(vm.workspace().unwrap(), "/a/b/c.txt", &"x".repeat(80))
            .unwrap();
        loop {
            let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
            drop(meter);
            let mut roots = EngineRoots::default();
            roots.add_session(&program, &vm);
            kernel.run_collection(&roots).unwrap();
            meter = kernel.meter(kernel.route(&[root]).unwrap());
            if done {
                break;
            }
        }
        assert_eq!(
            String::from_utf8(vm.stdout().bytes()).unwrap(),
            format!("True\n{}\n", "x".repeat(80))
        );
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn file_limits_reject_growth_without_changing_the_workspace() {
        let (mut kernel, program, vm) = session("print(path_exists('/a'))\n");
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        let baseline = meter.live_heap_bytes(root).unwrap();
        for (files, file_octets, storage_octets, text) in [
            (0, 1024, 1024, ""),
            (1, 3, 1024, "four"),
            (1, 4, WORKSPACE_FILE_STORAGE_OVERHEAD_BYTES + 3, "abc"),
        ] {
            meter.ledger.set_limits_for_test(
                root,
                ResourceLimits {
                    max_workspace_files: files,
                    max_workspace_file_octets: file_octets,
                    max_workspace_octets: storage_octets,
                    ..limits()
                },
            );
            let error = meter
                .seed_workspace_file(vm.workspace().unwrap(), "/a", text)
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::FileLimitError);
            assert_eq!(meter.live_heap_bytes(root).unwrap(), baseline);
            let workspace = meter.workspace(vm.workspace().unwrap()).unwrap();
            assert_eq!(workspace.file_count(), 0);
            assert_eq!(workspace.storage_octets(), 0);
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn path_lookup_and_read_slices_have_bounded_work() {
        let (mut kernel, program, mut vm) =
            session("value = read_file('/directory/subdirectory/target.txt')\n");
        let root = kernel.root();
        let route = kernel.route(&[root]).unwrap();
        let mut meter = kernel.meter(route);
        for index in 0..8 {
            meter
                .seed_workspace_file(
                    vm.workspace().unwrap(),
                    &format!("/directory/subdirectory/file-{index}.txt"),
                    "contents",
                )
                .unwrap();
        }
        meter
            .seed_workspace_file(
                vm.workspace().unwrap(),
                "/directory/subdirectory/target.txt",
                &"z".repeat(40),
            )
            .unwrap();
        loop {
            let resumed = vm.has_pending();
            let before = meter.account_work(root).unwrap();
            let done = vm.step(&program, &mut meter).unwrap() == Progress::Done(());
            let charged = meter.account_work(root).unwrap() - before;
            if resumed {
                assert!(charged <= 1, "resumed slice charged {charged} work");
            }
            if done {
                break;
            }
        }
        vm.dispose(&mut meter).unwrap();
        program.dispose(&mut meter).unwrap();
        assert_eq!(meter.live_heap_bytes(root).unwrap(), 0);
    }

    #[test]
    fn failed_read_slices_release_path_and_partial_output() {
        let source = "print(read_file('/directory/file.txt'))\n";
        let required = {
            let (mut kernel, program, mut vm) = session(source);
            let root = kernel.root();
            let route = kernel.route(&[root]).unwrap();
            let mut meter = kernel.meter(route);
            meter
                .seed_workspace_file(
                    vm.workspace().unwrap(),
                    "/directory/file.txt",
                    &"y".repeat(32),
                )
                .unwrap();
            vm.run(&program, &mut meter).unwrap();
            let work = meter.account_work(root).unwrap();
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            work
        };
        for budget in [1, 3, 8, required - 1] {
            let mut kernel = Kernel::new(limits());
            let root = kernel.root();
            let program = kernel
                .compile_root(root, source, CompileLimits::default())
                .unwrap();
            let route = kernel.route(&[root]).unwrap();
            let mut meter = kernel.meter(route);
            let mut vm = RegisterVm::new(&program, &mut meter).unwrap();
            meter
                .seed_workspace_file(
                    vm.workspace().unwrap(),
                    "/directory/file.txt",
                    &"y".repeat(32),
                )
                .unwrap();
            meter.ledger.set_limits_for_test(
                root,
                ResourceLimits {
                    max_work: Some(budget),
                    ..limits()
                },
            );
            let error = vm.run(&program, &mut meter).unwrap_err();
            assert_eq!(error.kind, ErrorKind::ResourceExhausted);
            vm.dispose(&mut meter).unwrap();
            program.dispose(&mut meter).unwrap();
            assert_eq!(meter.live_heap_bytes(root).unwrap(), 0, "budget {budget}");
        }
    }
}
