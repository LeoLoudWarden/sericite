use crate::Kernel;
use crate::accounting::ResourceLimits;
use crate::analysis_codec::{encode_analysis, encode_input_analysis};
use crate::compiler::CompileLimits;
use crate::error::{Error, ErrorKind};
use crate::heap::Handle;
use crate::observation::encode_event;
use crate::session::{HostSession, HostSessionOptions, SessionView};
use crate::snapshot_codec::{encode_breakpoints, encode_error_frames, encode_snapshot};

const HOST_HEAP_BYTES: u64 = 64 * 1024 * 1024;
static mut INPUT: Vec<u8> = Vec::new();
static mut OUTPUT: Vec<u8> = Vec::new();
static mut OUTPUT_LEN: usize = 0;
static mut STDOUT: Vec<u8> = Vec::new();
static mut STDOUT_LEN: usize = 0;
static mut HOST_CALL: Vec<u8> = Vec::new();
static mut EVENTS: Vec<u8> = Vec::new();
static mut EVENTS_LEN: usize = 0;
static mut HOST_CALL_LEN: usize = 0;
static mut LAST_WORK: u64 = 0;
static mut LAST_COMPILE_WORK: u64 = 0;
static mut LAST_RETIRED: u64 = 0;
static mut LAST_BITS: u32 = 0;
static mut LAST_OUTPUT_OCTETS: u64 = 0;
static mut LAST_DONE: u32 = 0;
static mut LAST_WAITING_INPUT: u32 = 0;
static mut LAST_PAUSED: u32 = 0;
static mut LAST_FAILED: u32 = 0;
static mut LAST_FAILURE_KIND: u32 = 0;
static mut LAST_TERMINATED: u32 = 0;
static mut LAST_FRAME_DEPTH: u32 = 0;
static mut LAST_SOURCE: u64 = u64::MAX;
static mut LAST_ERROR_SOURCE: u64 = u64::MAX;
static mut LAST_ERROR_LINE: u32 = 0;
static mut LAST_ERROR_COLUMN: u32 = 0;
static mut ERROR_FILENAME: Vec<u8> = Vec::new();
static mut ERROR_FRAMES: Vec<u8> = Vec::new();
static mut HOST_SESSION: Option<HostSession> = None;
static mut LAST_HANDLE: Option<Handle> = None;
static mut RESPONSE_VIEW_VALID: bool = false;

#[unsafe(no_mangle)]
pub extern "C" fn sericite_abi_version() -> u32 {
    4
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_analysis_abi_version() -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_analyze(input_len: u32) -> u32 {
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let Ok(source) = std::str::from_utf8(input) else {
        return fail(Error::conversion("analysis source is not valid UTF-8"));
    };
    let mut kernel = Kernel::new(ResourceLimits::default());
    let root = kernel.root();
    match kernel
        .analyze(root, source, CompileLimits::default())
        .and_then(|analysis| encode_analysis(&analysis, source))
    {
        Ok(output) => match set_output_bytes(&output) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_analyze_input(input_len: u32) -> u32 {
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let Ok(source) = std::str::from_utf8(input) else {
        return fail(Error::conversion(
            "input analysis source is not valid UTF-8",
        ));
    };
    let mut kernel = Kernel::new(ResourceLimits::default());
    let root = kernel.root();
    match kernel.analyze_input(root, source, CompileLimits::default()) {
        Ok(analysis) => match set_output_bytes(&encode_input_analysis(analysis)) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_input_resize(length: u32) -> *mut u8 {
    let input = unsafe { &mut *std::ptr::addr_of_mut!(INPUT) };
    input.resize(length as usize, 0);
    input.as_mut_ptr()
}

fn input_bytes(input_len: u32) -> Result<&'static [u8], Error> {
    let input = unsafe { &*std::ptr::addr_of!(INPUT) };
    if input_len as usize > input.len() {
        return Err(Error::type_error(
            "host input length exceeds the resized buffer",
        ));
    }
    Ok(&input[..input_len as usize])
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_addon_name_valid(input_len: u32) -> u32 {
    match input_bytes(input_len) {
        Ok(name) => std::str::from_utf8(name).is_ok_and(crate::native::is_valid_addon_name) as u32,
        Err(_) => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_output_ptr() -> *const u8 {
    unsafe { (&*std::ptr::addr_of!(OUTPUT)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_output_len() -> u32 {
    unsafe { std::ptr::addr_of!(OUTPUT_LEN).read() as u32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_stdout_ptr() -> *const u8 {
    unsafe { (&*std::ptr::addr_of!(STDOUT)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_stdout_len() -> u32 {
    unsafe { std::ptr::addr_of!(STDOUT_LEN).read() as u32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_host_call_ptr() -> *const u8 {
    unsafe { (&*std::ptr::addr_of!(HOST_CALL)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_host_call_len() -> u32 {
    unsafe { std::ptr::addr_of!(HOST_CALL_LEN).read() as u32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_events_ptr() -> *const u8 {
    unsafe { (&*std::ptr::addr_of!(EVENTS)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_events_len() -> u32 {
    unsafe { std::ptr::addr_of!(EVENTS_LEN).read() as u32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_work() -> u64 {
    unsafe { std::ptr::addr_of!(LAST_WORK).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_compile_work() -> u64 {
    unsafe { std::ptr::addr_of!(LAST_COMPILE_WORK).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_retired() -> u64 {
    unsafe { std::ptr::addr_of!(LAST_RETIRED).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_bit_length() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_BITS).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_output_octets() -> u64 {
    unsafe { std::ptr::addr_of!(LAST_OUTPUT_OCTETS).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_done() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_DONE).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_waiting_input() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_WAITING_INPUT).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_paused() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_PAUSED).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_failed() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_FAILED).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_failure_kind() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_FAILURE_KIND).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_terminated() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_TERMINATED).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_frame_depth() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_FRAME_DEPTH).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_source() -> u64 {
    unsafe { std::ptr::addr_of!(LAST_SOURCE).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_error_source() -> u64 {
    unsafe { std::ptr::addr_of!(LAST_ERROR_SOURCE).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_error_line() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_ERROR_LINE).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_error_column() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_ERROR_COLUMN).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_error_filename_ptr() -> *const u8 {
    unsafe { (&*std::ptr::addr_of!(ERROR_FILENAME)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_error_filename_len() -> u32 {
    unsafe { (&*std::ptr::addr_of!(ERROR_FILENAME)).len() as u32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_error_frames_ptr() -> *const u8 {
    unsafe { (&*std::ptr::addr_of!(ERROR_FRAMES)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_error_frames_len() -> u32 {
    unsafe { (&*std::ptr::addr_of!(ERROR_FRAMES)).len() as u32 }
}

fn set_output_bytes(bytes: &[u8]) -> Result<(), Error> {
    let output = unsafe { &mut *std::ptr::addr_of_mut!(OUTPUT) };
    output.clear();
    output.extend_from_slice(bytes);
    unsafe {
        std::ptr::addr_of_mut!(OUTPUT_LEN).write(bytes.len());
    }
    Ok(())
}

fn set_output(text: &str) -> Result<(), Error> {
    set_output_bytes(text.as_bytes())
}

fn set_stdout_bytes(bytes: &[u8]) -> Result<(), Error> {
    let stdout = unsafe { &mut *std::ptr::addr_of_mut!(STDOUT) };
    stdout.clear();
    stdout.extend_from_slice(bytes);
    unsafe {
        std::ptr::addr_of_mut!(STDOUT_LEN).write(bytes.len());
    }
    Ok(())
}

fn record_events(view: &SessionView) {
    let events = unsafe { &mut *std::ptr::addr_of_mut!(EVENTS) };
    events.clear();
    for event in &view.events {
        events.extend_from_slice(&encode_event(event));
    }
    unsafe {
        std::ptr::addr_of_mut!(EVENTS_LEN).write(events.len());
    }
}

fn record_session(view: &SessionView) -> Result<(), Error> {
    set_stdout_bytes(&view.stdout)?;
    let host_call = unsafe { &mut *std::ptr::addr_of_mut!(HOST_CALL) };
    host_call.clear();
    if let Some(call) = &view.host_call {
        host_call.extend_from_slice(&call.payload);
    }
    record_events(view);
    unsafe {
        std::ptr::addr_of_mut!(HOST_CALL_LEN).write(host_call.len());
        std::ptr::addr_of_mut!(LAST_WORK).write(view.work);
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(view.compile_work);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(view.output_octets);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(view.retired);
        std::ptr::addr_of_mut!(LAST_DONE).write(view.done as u32);
        std::ptr::addr_of_mut!(LAST_WAITING_INPUT).write(view.waiting_input as u32);
        std::ptr::addr_of_mut!(LAST_PAUSED).write(view.paused as u32);
        std::ptr::addr_of_mut!(LAST_FAILED).write(view.failed as u32);
        std::ptr::addr_of_mut!(LAST_FAILURE_KIND).write(view.failure_kind.map_or(0, error_status));
        std::ptr::addr_of_mut!(LAST_TERMINATED).write(view.terminated as u32);
        std::ptr::addr_of_mut!(LAST_FRAME_DEPTH).write(view.frame_depth);
        std::ptr::addr_of_mut!(LAST_SOURCE)
            .write(view.source.map_or(u64::MAX, |source| source.get()));
        std::ptr::addr_of_mut!(RESPONSE_VIEW_VALID).write(true);
    }
    Ok(())
}

fn error_status(kind: ErrorKind) -> u32 {
    match kind {
        ErrorKind::ResourceExhausted => 1,
        ErrorKind::ConversionError => 2,
        ErrorKind::InternalError => 3,
        ErrorKind::CompileResourceExhausted => 4,
        ErrorKind::SyntaxError => 5,
        ErrorKind::NameError => 6,
        ErrorKind::TypeError => 7,
        ErrorKind::RuntimeError => 8,
        ErrorKind::ZeroDivision => 9,
        ErrorKind::IndexError => 10,
        ErrorKind::ValueError => 11,
        ErrorKind::KeyError => 12,
        ErrorKind::ArityError => 13,
        ErrorKind::ContractError => 14,
        ErrorKind::AttributeError => 15,
        ErrorKind::RaiseError => 16,
        ErrorKind::InputError => 17,
        ErrorKind::ImportError => 18,
        ErrorKind::FileNotFound => 19,
        ErrorKind::FileExists => 20,
        ErrorKind::IsDirectory => 21,
        ErrorKind::NotDirectory => 22,
        ErrorKind::FileLimitError => 23,
        ErrorKind::AddonError => 24,
        ErrorKind::HostError => 25,
    }
}

fn fail(error: Error) -> u32 {
    let _ = set_output(error.text());
    let last_frame = error.host_frames().last();
    let filename = unsafe { &mut *std::ptr::addr_of_mut!(ERROR_FILENAME) };
    filename.clear();
    if let Some(path) = error
        .filename()
        .or_else(|| last_frame.and_then(|frame| frame.filename.as_deref()))
    {
        filename.extend_from_slice(path.as_bytes());
    }
    let frames = unsafe { &mut *std::ptr::addr_of_mut!(ERROR_FRAMES) };
    frames.clear();
    frames.extend_from_slice(&encode_error_frames(error.host_frames()));
    unsafe {
        std::ptr::addr_of_mut!(LAST_ERROR_SOURCE).write(
            error
                .source()
                .or_else(|| last_frame.and_then(|frame| frame.source))
                .map_or(u64::MAX, |source| source.get()),
        );
        std::ptr::addr_of_mut!(LAST_ERROR_LINE).write(
            error
                .line()
                .or_else(|| last_frame.and_then(|frame| frame.line))
                .unwrap_or(0),
        );
        std::ptr::addr_of_mut!(LAST_ERROR_COLUMN).write(error.column().unwrap_or(0));
    }
    error_status(error.kind)
}

fn fail_response(error: Error) -> u32 {
    let status = fail(error);
    unsafe {
        std::ptr::addr_of_mut!(LAST_FAILED).write(1);
        std::ptr::addr_of_mut!(LAST_FAILURE_KIND).write(status);
        std::ptr::addr_of_mut!(RESPONSE_VIEW_VALID).write(true);
    }
    status
}

fn record_handle(handle: Handle) {
    unsafe {
        std::ptr::addr_of_mut!(LAST_HANDLE).write(Some(handle));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_handle_index() -> u64 {
    unsafe {
        std::ptr::addr_of!(LAST_HANDLE)
            .read()
            .map_or(u64::MAX, |handle| handle.index() as u64)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_handle_generation() -> u32 {
    unsafe {
        std::ptr::addr_of!(LAST_HANDLE)
            .read()
            .map_or(0, |handle| handle.generation())
    }
}

fn input_strings(input_len: u32) -> Result<Vec<String>, Error> {
    let input = input_bytes(input_len)?;
    let mut result = Vec::new();
    let mut position = 0;
    while position < input.len() {
        let header_end = position
            .checked_add(4)
            .ok_or_else(|| Error::type_error("text list header length overflow"))?;
        if header_end > input.len() {
            return Err(Error::type_error("truncated text list header"));
        }
        let header: [u8; 4] = input[position..header_end]
            .try_into()
            .map_err(|_| Error::internal("text list header length is inconsistent"))?;
        let length = u32::from_le_bytes(header) as usize;
        position = header_end;
        let end = position
            .checked_add(length)
            .ok_or_else(|| Error::type_error("text list item length overflow"))?;
        if end > input.len() {
            return Err(Error::type_error("truncated text list item"));
        }
        let text = std::str::from_utf8(&input[position..end])
            .map_err(|_| Error::type_error("text list item is not valid UTF-8"))?;
        result.push(text.to_owned());
        position = end;
    }
    Ok(result)
}

fn encode_strings(values: &[String]) -> Vec<u8> {
    let mut output = Vec::new();
    for value in values {
        output.extend_from_slice(&(value.len() as u32).to_le_bytes());
        output.extend_from_slice(value.as_bytes());
    }
    output
}

fn session_input(input_len: u32) -> Result<String, Error> {
    let input = input_bytes(input_len)?;
    Ok(std::str::from_utf8(input)
        .map_err(|_| Error::type_error("host input is not valid UTF-8"))?
        .to_owned())
}

fn with_session<R>(
    operation: impl FnOnce(&mut HostSession) -> Result<R, Error>,
) -> Result<R, Error> {
    let session = unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) };
    let session = session
        .as_mut()
        .ok_or_else(|| Error::new(ErrorKind::RuntimeError, "host session is not open"))?;
    operation(session)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_exec(input_len: u32) -> u32 {
    let source = match session_input(input_len) {
        Ok(source) => source,
        Err(error) => return fail(error),
    };
    match with_session(|session| session.exec(&source)) {
        Ok(view) => match record_session(&view) {
            Ok(()) if view.host_call.is_some() => 26,
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => {
            if let Ok(view) = with_session(|session| session.view()) {
                let _ = record_session(&view);
            }
            fail(error)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_terminate() -> u32 {
    match with_session(|session| {
        session.terminate()?;
        session.view()
    }) {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_install_host_output_writer(callback_id: u64) -> u32 {
    match with_session(|session| {
        session.install_host_output_writer(callback_id)?;
        session.view()
    }) {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_fail_input(kind_len: u32, message_len: u32) -> u32 {
    let total_len = match kind_len.checked_add(message_len) {
        Some(length) => length,
        None => return fail(Error::type_error("host input lengths overflow")),
    };
    let input = match input_bytes(total_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let kind_bytes = match input.get(..kind_len as usize) {
        Some(bytes) => bytes,
        None => return fail(Error::type_error("host error kind length is invalid")),
    };
    let message_bytes = match input.get(kind_len as usize..) {
        Some(bytes) => bytes,
        None => return fail(Error::type_error("host error text length is invalid")),
    };
    let kind = match std::str::from_utf8(kind_bytes) {
        Ok(kind) => kind,
        Err(_) => {
            return fail(Error::internal(
                "host virtual IO error kind is not valid UTF-8",
            ));
        }
    };
    let message = match std::str::from_utf8(message_bytes) {
        Ok(message) => message,
        Err(_) => {
            return fail(Error::conversion(
                "host virtual IO error text is not valid UTF-8",
            ));
        }
    };
    match with_session(|session| {
        session.fail_input(kind, message)?;
        session.view()
    }) {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_close_input() -> u32 {
    match with_session(|session| {
        session.close_input();
        session.view()
    }) {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_install_argv(input_len: u32) -> u32 {
    let values = match input_strings(input_len) {
        Ok(values) => values,
        Err(error) => return fail(error),
    };
    match with_session(|session| session.install_argv(&values)) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_create_vfs() -> u32 {
    match with_session(HostSession::create_vfs) {
        Ok(handle) => {
            record_handle(handle);
            0
        }
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_take_fs() -> u32 {
    match with_session(HostSession::take_fs) {
        Ok(handle) => {
            record_handle(handle);
            0
        }
        Err(error) => fail(error),
    }
}

fn workspace_handle(index: u64, generation: u32) -> Result<Handle, Error> {
    let index = usize::try_from(index)
        .map_err(|_| Error::type_error("workspace handle index is out of range"))?;
    Ok(Handle::new(index, generation))
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_commit_workspace(index: u64, generation: u32) -> u32 {
    let workspace = match workspace_handle(index, generation) {
        Ok(workspace) => workspace,
        Err(error) => return fail(error),
    };
    match with_session(|session| session.commit_detached_workspace(workspace)) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_dispose(index: u64, generation: u32) -> u32 {
    let workspace = match workspace_handle(index, generation) {
        Ok(workspace) => workspace,
        Err(error) => return fail(error),
    };
    match with_session(|session| session.dispose_vfs(workspace)) {
        Ok(()) => {
            let session = unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) };
            if session
                .as_ref()
                .is_some_and(|session| session.is_disposed() && !session.has_detached_workspaces())
            {
                session.take();
            }
            0
        }
        Err(error) => fail(error),
    }
}

fn with_vfs_handle<R>(
    index: u64,
    generation: u32,
    operation: impl FnOnce(&mut HostSession) -> Result<R, Error>,
) -> Result<R, Error> {
    with_session(|session| {
        if index == u64::MAX {
            session.set_vfs_override(None);
        } else {
            session.set_vfs_override(Some(workspace_handle(index, generation)?));
        }
        let result = operation(session);
        session.set_vfs_override(None);
        result
    })
}

fn input_pair(first_len: u32, second_len: u32) -> Result<(String, String), Error> {
    let total_len = first_len
        .checked_add(second_len)
        .ok_or_else(|| Error::type_error("host input lengths overflow"))?;
    let input = input_bytes(total_len)?;
    if input.len() != total_len as usize {
        return Err(Error::type_error("host text pair length mismatch"));
    }
    let first_bytes = input
        .get(..first_len as usize)
        .ok_or_else(|| Error::type_error("host first text length is invalid"))?;
    let second_bytes = input
        .get(first_len as usize..)
        .ok_or_else(|| Error::type_error("host second text length is invalid"))?;
    let first = std::str::from_utf8(first_bytes)
        .map_err(|_| Error::type_error("host text is not valid UTF-8"))?
        .to_owned();
    let second = std::str::from_utf8(second_bytes)
        .map_err(|_| Error::type_error("host text is not valid UTF-8"))?
        .to_owned();
    Ok((first, second))
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_read_file(
    index: u64,
    generation: u32,
    path_len: u32,
) -> u32 {
    let path = match session_input(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| session.read_file(&path)) {
        Ok(text) => {
            let _ = set_output(&text);
            0
        }
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_path_exists(
    index: u64,
    generation: u32,
    path_len: u32,
) -> u32 {
    let path = match session_input(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| session.path_exists(&path)) {
        Ok(value) => {
            let _ = set_output(if value { "true" } else { "false" });
            0
        }
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_list_dir(index: u64, generation: u32, path_len: u32) -> u32 {
    let path = match session_input(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| session.list_dir(&path)) {
        Ok(values) => {
            let _ = set_output_bytes(&encode_strings(&values));
            0
        }
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_write_file(
    index: u64,
    generation: u32,
    path_len: u32,
    text_len: u32,
) -> u32 {
    let (path, text) = match input_pair(path_len, text_len) {
        Ok(parts) => parts,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| {
        session.write_file(&path, &text)
    }) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_delete_file(
    index: u64,
    generation: u32,
    path_len: u32,
) -> u32 {
    let path = match session_input(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| session.delete_file(&path)) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_rename_file(
    index: u64,
    generation: u32,
    old_len: u32,
    new_len: u32,
) -> u32 {
    let (source, destination) = match input_pair(old_len, new_len) {
        Ok(parts) => parts,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| {
        session.rename_file(&source, &destination)
    }) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_copy_file(
    index: u64,
    generation: u32,
    old_len: u32,
    new_len: u32,
) -> u32 {
    let (source, destination) = match input_pair(old_len, new_len) {
        Ok(parts) => parts,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| {
        session.copy_file(&source, &destination)
    }) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_make_dir(index: u64, generation: u32, path_len: u32) -> u32 {
    let path = match session_input(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| session.make_dir(&path)) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_delete_dir(
    index: u64,
    generation: u32,
    path_len: u32,
) -> u32 {
    let path = match session_input(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| session.delete_dir(&path)) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_rename_dir(
    index: u64,
    generation: u32,
    old_len: u32,
    new_len: u32,
) -> u32 {
    let (source, destination) = match input_pair(old_len, new_len) {
        Ok(parts) => parts,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| {
        session.rename_dir(&source, &destination)
    }) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_vfs_copy_dir(
    index: u64,
    generation: u32,
    old_len: u32,
    new_len: u32,
) -> u32 {
    let (source, destination) = match input_pair(old_len, new_len) {
        Ok(parts) => parts,
        Err(error) => return fail(error),
    };
    match with_vfs_handle(index, generation, |session| {
        session.copy_dir(&source, &destination)
    }) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_parse_decimal(
    input_len: u32,
    max_work: u64,
    max_integer_bits: u32,
) -> u32 {
    unsafe {
        std::ptr::addr_of_mut!(OUTPUT_LEN).write(0);
        std::ptr::addr_of_mut!(STDOUT_LEN).write(0);
        std::ptr::addr_of_mut!(EVENTS_LEN).write(0);
        std::ptr::addr_of_mut!(HOST_CALL_LEN).write(0);
        std::ptr::addr_of_mut!(LAST_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(0);
        std::ptr::addr_of_mut!(LAST_BITS).write(0);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(0);
        std::ptr::addr_of_mut!(LAST_DONE).write(0);
        std::ptr::addr_of_mut!(LAST_WAITING_INPUT).write(0);
        std::ptr::addr_of_mut!(LAST_PAUSED).write(0);
        std::ptr::addr_of_mut!(LAST_FAILED).write(0);
        std::ptr::addr_of_mut!(LAST_FRAME_DEPTH).write(0);
    }
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let Ok(input) = std::str::from_utf8(input) else {
        return fail(Error::conversion("decimal input is not valid UTF-8"));
    };
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: Some(max_work),
        max_live_heap_bytes: HOST_HEAP_BYTES,
        max_allocation_bytes: None,
        max_heap_objects: 16,
        max_integer_bits,
        max_text_codepoints: 1024 * 1024,
        max_sequence_length: 1_000_000,
        max_mapping_entries: 1_000_000,
        max_output_octets: None,
        max_nesting_depth: 64,
        max_live_descendants: 1024,
        max_frames: 100,
        max_workspace_files: 1000,
        max_workspace_file_octets: 1024 * 1024,
        max_workspace_octets: 64 * 1024 * 1024,
    });
    let root = kernel.root();
    match kernel.parse_decimal(root, input) {
        Ok(handle) => {
            let value = match kernel.bigint(handle) {
                Ok(value) => value,
                Err(error) => return fail(error),
            };
            let text = value.to_hex();
            let bits = value.bit_length();
            if let Err(error) = set_output(&text) {
                return fail(error);
            }
            if let Err(error) = kernel.release(root, handle) {
                return fail(error);
            }
            let work = kernel.account(root).map(|account| account.work_used());
            unsafe {
                std::ptr::addr_of_mut!(LAST_WORK).write(work.unwrap_or(0));
                std::ptr::addr_of_mut!(LAST_BITS).write(bits);
            }
            0
        }
        Err(error) => {
            let work = kernel.account(root).map(|account| account.work_used());
            unsafe {
                std::ptr::addr_of_mut!(LAST_WORK).write(work.unwrap_or(0));
            }
            fail(error)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_run(
    input_len: u32,
    max_compile_work: u64,
    max_work: u64,
    max_integer_bits: u32,
    max_output_octets: u64,
) -> u32 {
    run_source(
        input_len,
        max_compile_work,
        max_work,
        max_integer_bits,
        max_output_octets,
        false,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_compile_run(
    input_len: u32,
    max_compile_work: u64,
    max_work: u64,
    max_integer_bits: u32,
    max_output_octets: u64,
) -> u32 {
    run_source(
        input_len,
        max_compile_work,
        max_work,
        max_integer_bits,
        max_output_octets,
        true,
    )
}

fn reset_observations() {
    unsafe {
        std::ptr::addr_of_mut!(OUTPUT_LEN).write(0);
        std::ptr::addr_of_mut!(STDOUT_LEN).write(0);
        std::ptr::addr_of_mut!(EVENTS_LEN).write(0);
        std::ptr::addr_of_mut!(HOST_CALL_LEN).write(0);
        std::ptr::addr_of_mut!(LAST_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(0);
        std::ptr::addr_of_mut!(LAST_BITS).write(0);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(0);
        std::ptr::addr_of_mut!(LAST_DONE).write(0);
        std::ptr::addr_of_mut!(LAST_WAITING_INPUT).write(0);
        std::ptr::addr_of_mut!(LAST_PAUSED).write(0);
        std::ptr::addr_of_mut!(LAST_FAILED).write(0);
        std::ptr::addr_of_mut!(LAST_FAILURE_KIND).write(0);
        std::ptr::addr_of_mut!(LAST_TERMINATED).write(0);
        std::ptr::addr_of_mut!(LAST_FRAME_DEPTH).write(0);
        std::ptr::addr_of_mut!(LAST_SOURCE).write(u64::MAX);
        std::ptr::addr_of_mut!(LAST_ERROR_SOURCE).write(u64::MAX);
        std::ptr::addr_of_mut!(LAST_ERROR_LINE).write(0);
        std::ptr::addr_of_mut!(LAST_ERROR_COLUMN).write(0);
        std::ptr::addr_of_mut!(LAST_HANDLE).write(None);
        std::ptr::addr_of_mut!(RESPONSE_VIEW_VALID).write(false);
        (&mut *std::ptr::addr_of_mut!(ERROR_FILENAME)).clear();
        (&mut *std::ptr::addr_of_mut!(ERROR_FRAMES)).clear();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_response_begin() {
    reset_observations();
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_response_finish(status: u32) -> u32 {
    if unsafe { std::ptr::addr_of!(RESPONSE_VIEW_VALID).read() } {
        return status;
    }
    let session = unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) };
    let Some(session) = session.as_mut() else {
        return status;
    };
    let result = session.view().and_then(|view| record_session(&view));
    match result {
        Ok(()) => status,
        Err(_) => fail_response(Error::internal("failed to record host session view")),
    }
}

fn resource_limits(max_work: u64, max_integer_bits: u32, max_output_octets: u64) -> ResourceLimits {
    ResourceLimits {
        max_work: Some(max_work),
        max_live_heap_bytes: HOST_HEAP_BYTES,
        max_allocation_bytes: None,
        max_heap_objects: 1024,
        max_integer_bits,
        max_text_codepoints: 1024 * 1024,
        max_sequence_length: 1_000_000,
        max_mapping_entries: 1_000_000,
        max_output_octets: Some(max_output_octets),
        max_nesting_depth: 64,
        max_live_descendants: 1024,
        max_frames: 100,
        max_workspace_files: 1000,
        max_workspace_file_octets: 1024 * 1024,
        max_workspace_octets: 64 * 1024 * 1024,
    }
}

fn install_session(session: Result<HostSession, Error>) -> u32 {
    let mut session = match session {
        Ok(session) => session,
        Err(error) => return fail(error),
    };
    if let Err(error) = session.view().and_then(|view| record_session(&view)) {
        let _ = session.dispose();
        return fail(error);
    }
    unsafe {
        std::ptr::addr_of_mut!(HOST_SESSION).write(Some(session));
    }
    0
}

fn request_bytes<'a>(
    input: &'a [u8],
    position: &mut usize,
    length: usize,
) -> Result<&'a [u8], Error> {
    let end = position
        .checked_add(length)
        .ok_or_else(|| Error::type_error("workspace request length overflow"))?;
    if end > input.len() {
        return Err(Error::type_error("workspace request is truncated"));
    }
    let bytes = &input[*position..end];
    *position = end;
    Ok(bytes)
}

fn request_u32(input: &[u8], position: &mut usize) -> Result<u32, Error> {
    let bytes: [u8; 4] = request_bytes(input, position, 4)?
        .try_into()
        .map_err(|_| Error::internal("u32 request width is inconsistent"))?;
    Ok(u32::from_le_bytes(bytes))
}

fn request_text<'a>(input: &'a [u8], position: &mut usize) -> Result<&'a str, Error> {
    let length = request_u32(input, position)? as usize;
    std::str::from_utf8(request_bytes(input, position, length)?)
        .map_err(|_| Error::type_error("workspace request text is not valid UTF-8"))
}

fn request_u64(input: &[u8], position: &mut usize) -> Result<u64, Error> {
    let bytes: [u8; 8] = request_bytes(input, position, 8)?
        .try_into()
        .map_err(|_| Error::internal("u64 request width is inconsistent"))?;
    Ok(u64::from_le_bytes(bytes))
}

fn request_i64(input: &[u8], position: &mut usize) -> Result<i64, Error> {
    let bytes: [u8; 8] = request_bytes(input, position, 8)?
        .try_into()
        .map_err(|_| Error::internal("i64 request width is inconsistent"))?;
    Ok(i64::from_le_bytes(bytes))
}

fn request_cumulative(input: &[u8], position: &mut usize) -> Result<Option<u64>, Error> {
    match request_i64(input, position)? {
        -1 => Ok(None),
        value if value >= 0 => Ok(Some(value as u64)),
        _ => Err(Error::type_error("cumulative limit is invalid")),
    }
}

fn request_limits(
    input: &[u8],
    position: &mut usize,
) -> Result<(CompileLimits, ResourceLimits), Error> {
    let compile = CompileLimits {
        max_compile_work: request_u64(input, position)?,
        max_compile_heap_bytes: request_u64(input, position)?,
        max_source_octets: request_u64(input, position)?,
        max_syntax_nesting: request_u32(input, position)?,
        max_emitted_instructions: request_u64(input, position)?,
    };
    let resource = ResourceLimits {
        max_work: request_cumulative(input, position)?,
        max_live_heap_bytes: request_u64(input, position)?,
        max_allocation_bytes: request_cumulative(input, position)?,
        max_heap_objects: request_u64(input, position)?,
        max_integer_bits: request_u32(input, position)?,
        max_text_codepoints: request_u64(input, position)?,
        max_sequence_length: request_u64(input, position)?,
        max_mapping_entries: request_u64(input, position)?,
        max_output_octets: request_cumulative(input, position)?,
        max_nesting_depth: request_u32(input, position)?,
        max_live_descendants: request_u64(input, position)?,
        max_frames: request_u32(input, position)?,
        max_workspace_files: request_u64(input, position)?,
        max_workspace_file_octets: request_u64(input, position)?,
        max_workspace_octets: request_u64(input, position)?,
    };
    Ok((compile, resource))
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_open_workspace(
    input_len: u32,
    program_kind: u32,
    file_count: u32,
    max_compile_work: u64,
    max_work: u64,
    max_integer_bits: u32,
    max_output_octets: u64,
    debug_result: u32,
) -> u32 {
    reset_observations();
    let occupied = unsafe { (&*std::ptr::addr_of!(HOST_SESSION)).is_some() };
    if occupied {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "a host session is already open",
        ));
    }
    if file_count as usize > input_len as usize / 8 {
        return fail(Error::type_error("workspace request file count is invalid"));
    }
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let request = (|| {
        let mut position = 0;
        let program = request_text(input, &mut position)?;
        let (source, entry_file) = match program_kind {
            0 => (Some(program), None),
            1 => (None, Some(program)),
            _ => {
                return Err(Error::type_error(
                    "workspace request program kind is invalid",
                ));
            }
        };
        let mut files = Vec::new();
        files
            .try_reserve_exact(file_count as usize)
            .map_err(|_| Error::type_error("workspace request file table allocation failed"))?;
        for _ in 0..file_count {
            let path = request_text(input, &mut position)?;
            let text = request_text(input, &mut position)?;
            files.push((path, text));
        }
        if position != input.len() {
            return Err(Error::type_error("workspace request has trailing data"));
        }
        HostSession::new_with_files(
            source,
            entry_file,
            &files,
            resource_limits(max_work, max_integer_bits, max_output_octets),
            CompileLimits {
                max_compile_work,
                max_compile_heap_bytes: HOST_HEAP_BYTES,
                ..CompileLimits::default()
            },
            debug_result != 0,
        )
    })();
    install_session(request)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_open(
    input_len: u32,
    max_compile_work: u64,
    max_work: u64,
    max_integer_bits: u32,
    max_output_octets: u64,
    debug_result: u32,
) -> u32 {
    reset_observations();
    let occupied = unsafe { (&*std::ptr::addr_of!(HOST_SESSION)).is_some() };
    if occupied {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "a host session is already open",
        ));
    }
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let Ok(source) = std::str::from_utf8(input) else {
        return fail(Error::syntax("source is not valid UTF-8"));
    };
    install_session(HostSession::new(
        source,
        resource_limits(max_work, max_integer_bits, max_output_octets),
        CompileLimits {
            max_compile_work,
            max_compile_heap_bytes: HOST_HEAP_BYTES,
            ..CompileLimits::default()
        },
        debug_result != 0,
    ))
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_view() -> u32 {
    match with_session(|session| session.view()) {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

fn drive_session(single_slice: bool) -> u32 {
    let session = unsafe {
        (&mut *std::ptr::addr_of_mut!(HOST_SESSION))
            .as_mut()
            .map(|session| session as &mut HostSession)
    };
    let Some(session) = session else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let result = if single_slice {
        session.step().map(|_| ())
    } else {
        session.resume()
    };
    let view = session.view();
    if let Err(error) = result {
        if let Ok(view) = view {
            let _ = record_session(&view);
        }
        return fail(error);
    }
    let view = match view {
        Ok(view) => view,
        Err(error) => return fail(error),
    };
    if let Err(error) = record_session(&view) {
        return fail(error);
    }
    if session.waiting_host_call() {
        return 26;
    }
    if view.done {
        match session.debug_result() {
            Ok(Some((text, bits))) => {
                if let Err(error) = set_output(&text) {
                    return fail(error);
                }
                unsafe {
                    std::ptr::addr_of_mut!(LAST_BITS).write(bits);
                }
            }
            Ok(None) => {}
            Err(error) => return fail(error),
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_step() -> u32 {
    drive_session(true)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_resume() -> u32 {
    drive_session(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_feed_input(input_len: u32) -> u32 {
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let Ok(text) = std::str::from_utf8(input) else {
        return fail(Error::conversion("input is not valid UTF-8"));
    };
    let session = unsafe {
        (&mut *std::ptr::addr_of_mut!(HOST_SESSION))
            .as_mut()
            .map(|session| session as &mut HostSession)
    };
    let Some(session) = session else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    if let Err(error) = session.feed_input(text) {
        if let Ok(view) = session.view() {
            let _ = record_session(&view);
        }
        return fail(error);
    }
    match session.view() {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_complete_host_call(call_id: u64, input_len: u32) -> u32 {
    let response = match input_bytes(input_len) {
        Ok(response) => response,
        Err(error) => return fail(error),
    };
    let session = unsafe {
        (&mut *std::ptr::addr_of_mut!(HOST_SESSION))
            .as_mut()
            .map(|session| session as &mut HostSession)
    };
    let Some(session) = session else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    if let Err(error) = session.complete_host_call(call_id, response) {
        return fail(error);
    }
    match session.view() {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_request_dispose() -> u32 {
    match with_session(|session| {
        session.request_dispose();
        Ok(())
    }) {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

fn close_host_session(collect: bool) -> u32 {
    if unsafe { &*std::ptr::addr_of!(HOST_SESSION) }.is_none() {
        unsafe { std::ptr::addr_of_mut!(EVENTS_LEN).write(0) };
        return 0;
    }
    let previous = match with_session(|session| session.view()) {
        Ok(view) => view,
        Err(error) => return fail(error),
    };
    let session = unsafe { (&mut *std::ptr::addr_of_mut!(HOST_SESSION)).take() };
    let mut session = match session {
        Some(session) => session,
        None => {
            unsafe { std::ptr::addr_of_mut!(EVENTS_LEN).write(0) };
            return 0;
        }
    };
    let result = if collect {
        session.collect()
    } else {
        session.dispose()
    };
    match result {
        Ok(view) => {
            let mut response = previous;
            response.events.extend(view.events);
            if let Err(error) = record_session(&response) {
                return fail(error);
            }
            if session.has_detached_workspaces() {
                unsafe {
                    std::ptr::addr_of_mut!(HOST_SESSION).write(Some(session));
                }
            }
            0
        }
        Err(error) => {
            let _ = record_session(&previous);
            fail(error)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_close() -> u32 {
    close_host_session(false)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_collect() -> u32 {
    close_host_session(true)
}

fn run_source(
    input_len: u32,
    max_compile_work: u64,
    max_work: u64,
    max_integer_bits: u32,
    max_output_octets: u64,
    debug_result: bool,
) -> u32 {
    let status = sericite_session_open(
        input_len,
        max_compile_work,
        max_work,
        max_integer_bits,
        max_output_octets,
        debug_result as u32,
    );
    if status != 0 {
        return status;
    }
    let status = sericite_session_resume();
    let close_status = sericite_session_close();
    if status == 0 { close_status } else { status }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_open_workspace_v2(
    input_len: u32,
    program_kind: u32,
    file_count: u32,
    debug_result: u32,
    buffer_output: u32,
    host_addon_count: u32,
) -> u32 {
    reset_observations();
    let occupied = unsafe { (&*std::ptr::addr_of!(HOST_SESSION)).is_some() };
    if occupied {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "a host session is already open",
        ));
    }
    if file_count as usize > input_len as usize / 8 {
        return fail(Error::type_error("workspace request file count is invalid"));
    }
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let request = (|| {
        let mut position = 0;
        let program = request_text(input, &mut position)?;
        let (source, entry_file) = match program_kind {
            0 => (Some(program), None),
            1 => (None, Some(program)),
            _ => {
                return Err(Error::type_error(
                    "workspace request program kind is invalid",
                ));
            }
        };
        let mut files = Vec::new();
        files
            .try_reserve_exact(file_count as usize)
            .map_err(|_| Error::type_error("workspace request file table allocation failed"))?;
        for _ in 0..file_count {
            let path = request_text(input, &mut position)?;
            let text = request_text(input, &mut position)?;
            files.push((path, text));
        }
        let (compile_limits, resource_limits) = request_limits(input, &mut position)?;
        let mut host_addons = Vec::new();
        host_addons
            .try_reserve_exact(host_addon_count as usize)
            .map_err(|_| Error::type_error("host addon table allocation failed"))?;
        for _ in 0..host_addon_count {
            let callback_id = request_u64(input, &mut position)?;
            let name = request_text(input, &mut position)?;
            host_addons.push((name, callback_id));
        }
        if position != input.len() {
            return Err(Error::type_error("workspace request has trailing data"));
        }
        let mut session = HostSession::new_with_files(
            source,
            entry_file,
            &files,
            resource_limits,
            compile_limits,
            debug_result != 0,
        )?;
        session.set_buffer_output(buffer_output != 0);
        for (name, callback_id) in host_addons {
            session.install_host_addon(name, callback_id)?;
        }
        Ok(session)
    })();
    install_session(request)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_open_workspace_handle_v2(
    input_len: u32,
    program_kind: u32,
    file_count: u32,
    workspace_index: u64,
    workspace_generation: u32,
    debug_result: u32,
    buffer_output: u32,
    host_addon_count: u32,
) -> u32 {
    reset_observations();
    let occupied = unsafe { (&*std::ptr::addr_of!(HOST_SESSION)).is_some() };
    if file_count as usize > input_len as usize / 8 {
        return fail(Error::type_error("workspace request file count is invalid"));
    }
    let input = match input_bytes(input_len) {
        Ok(input) => input,
        Err(error) => return fail(error),
    };
    let request = (|| {
        let mut position = 0;
        let program = request_text(input, &mut position)?;
        let (source, entry_file) = match program_kind {
            0 => (Some(program), None),
            1 => (None, Some(program)),
            _ => {
                return Err(Error::type_error(
                    "workspace request program kind is invalid",
                ));
            }
        };
        let mut files = Vec::new();
        files
            .try_reserve_exact(file_count as usize)
            .map_err(|_| Error::type_error("workspace request file table allocation failed"))?;
        for _ in 0..file_count {
            let path = request_text(input, &mut position)?;
            let text = request_text(input, &mut position)?;
            files.push((path, text));
        }
        let (compile_limits, resource_limits) = request_limits(input, &mut position)?;
        let mut host_addons = Vec::new();
        host_addons
            .try_reserve_exact(host_addon_count as usize)
            .map_err(|_| Error::type_error("host addon table allocation failed"))?;
        for _ in 0..host_addon_count {
            let callback_id = request_u64(input, &mut position)?;
            let name = request_text(input, &mut position)?;
            host_addons.push((name, callback_id));
        }
        if position != input.len() {
            return Err(Error::type_error("workspace request has trailing data"));
        }
        Ok((
            source,
            entry_file,
            files,
            resource_limits,
            compile_limits,
            host_addons,
        ))
    })();
    let (source, entry_file, files, resource_limits, compile_limits, host_addons) = match request {
        Ok(request) => request,
        Err(error) => return fail(error),
    };
    let workspace = match workspace_handle(workspace_index, workspace_generation) {
        Ok(workspace) => workspace,
        Err(error) => return fail(error),
    };
    let options = HostSessionOptions {
        source,
        entry_file,
        files: &files,
        limits: resource_limits,
        compile_limits,
        debug_result: debug_result != 0,
    };
    if occupied {
        return match with_session(|session| {
            session.reopen_with_workspace(options, workspace)?;
            session.set_buffer_output(buffer_output != 0);
            for (name, callback_id) in host_addons {
                session.install_host_addon(name, callback_id)?;
            }
            session.view()
        }) {
            Ok(view) => match record_session(&view) {
                Ok(()) => 0,
                Err(error) => fail(error),
            },
            Err(error) => fail(error),
        };
    }
    let request = (|| {
        let mut session = HostSession::new_with_workspace(
            source,
            entry_file,
            &files,
            workspace,
            resource_limits,
            compile_limits,
            debug_result != 0,
        )?;
        session.set_buffer_output(buffer_output != 0);
        for (name, callback_id) in host_addons {
            session.install_host_addon(name, callback_id)?;
        }
        Ok(session)
    })();
    install_session(request)
}

fn debug_result(
    session: &mut HostSession,
    result: Result<crate::snapshot::SnapshotInput, Error>,
) -> u32 {
    debug_result_using(session, result, false)
}

fn observation_debug_result(
    session: &mut HostSession,
    result: Result<crate::snapshot::SnapshotInput, Error>,
) -> u32 {
    debug_result_using(session, result, true)
}

fn debug_result_using(
    session: &mut HostSession,
    result: Result<crate::snapshot::SnapshotInput, Error>,
    observation: bool,
) -> u32 {
    match result.and_then(|input| {
        if observation {
            session.finish_observation_snapshot(input)
        } else {
            session.finish_snapshot(input)
        }
    }) {
        Ok(snapshot) => {
            let bytes = encode_snapshot(&snapshot);
            if let Err(error) = set_output_bytes(&bytes) {
                return fail(error);
            }
            match session.view() {
                Ok(view) => match record_session(&view) {
                    Ok(()) => 0,
                    Err(error) => fail(error),
                },
                Err(error) => fail(error),
            }
        }
        Err(error) => {
            if let Ok(view) = session.view() {
                let _ = record_session(&view);
            }
            fail(error)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_snapshot() -> u32 {
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let result = session.snapshot();
    debug_result(session, result)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_snapshot_vm(index: u64, generation: u32) -> u32 {
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let Ok(index) = usize::try_from(index) else {
        return fail(Error::type_error("VM handle index is out of range"));
    };
    let result = session.snapshot_vm(Handle { index, generation });
    debug_result(session, result)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_observe_snapshot() -> u32 {
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let result = session.observation_snapshot();
    observation_debug_result(session, result)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_observe_snapshot_vm(index: u64, generation: u32) -> u32 {
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let Ok(index) = usize::try_from(index) else {
        return fail(Error::type_error("VM handle index is out of range"));
    };
    let result = session.observation_snapshot_vm(Handle { index, generation });
    observation_debug_result(session, result)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_step_statement() -> u32 {
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let result = session.step_statement_debug();
    debug_result(session, result)
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_step_instruction() -> u32 {
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let result = session.step_instruction_debug();
    debug_result(session, result)
}

fn debug_path(path_len: u32) -> Result<Option<&'static str>, Error> {
    if path_len == u32::MAX {
        return Ok(None);
    }
    let bytes = input_bytes(path_len)?;
    match std::str::from_utf8(bytes) {
        Ok(path) => Ok(Some(path)),
        Err(_) => Err(Error::type_error("breakpoint path is not valid UTF-8")),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_add_breakpoint(line: u32, path_len: u32) -> u32 {
    let path = match debug_path(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    if let Err(error) = session.add_breakpoint(line, path) {
        return fail(error);
    }
    match session.view() {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_remove_breakpoint(line: u32, path_len: u32) -> u32 {
    let path = match debug_path(path_len) {
        Ok(path) => path,
        Err(error) => return fail(error),
    };
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    if let Err(error) = session.remove_breakpoint(line, path) {
        return fail(error);
    }
    match session.view() {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_session_breakpoints() -> u32 {
    let Some(session) = (unsafe { &mut *std::ptr::addr_of_mut!(HOST_SESSION) }).as_mut() else {
        return fail(Error::new(
            ErrorKind::RuntimeError,
            "no host session is open",
        ));
    };
    let positions = match session.breakpoints() {
        Ok(positions) => positions,
        Err(error) => return fail(error),
    };
    let bytes = encode_breakpoints(&positions);
    if let Err(error) = set_output_bytes(&bytes) {
        return fail(error);
    }
    match session.view() {
        Ok(view) => match record_session(&view) {
            Ok(()) => 0,
            Err(error) => fail(error),
        },
        Err(error) => fail(error),
    }
}
