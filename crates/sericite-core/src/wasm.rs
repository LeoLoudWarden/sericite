use crate::Kernel;
use crate::accounting::ResourceLimits;
use crate::compiler::CompileLimits;
use crate::error::{Error, ErrorKind};
use crate::session::{HostSession, SessionView};

const BUFFER_CAPACITY: usize = 64 * 1024;
static mut INPUT: [u8; BUFFER_CAPACITY] = [0; BUFFER_CAPACITY];
static mut OUTPUT: [u8; BUFFER_CAPACITY] = [0; BUFFER_CAPACITY];
static mut OUTPUT_LEN: usize = 0;
static mut STDOUT: [u8; BUFFER_CAPACITY] = [0; BUFFER_CAPACITY];
static mut STDOUT_LEN: usize = 0;
static mut LAST_WORK: u64 = 0;
static mut LAST_COMPILE_WORK: u64 = 0;
static mut LAST_RETIRED: u64 = 0;
static mut LAST_BITS: u32 = 0;
static mut LAST_OUTPUT_OCTETS: u64 = 0;
static mut LAST_DONE: u32 = 0;
static mut LAST_WAITING_INPUT: u32 = 0;
static mut LAST_FAILED: u32 = 0;
static mut LAST_FRAME_DEPTH: u32 = 0;
static mut HOST_SESSION: Option<HostSession> = None;

#[unsafe(no_mangle)]
pub extern "C" fn sericite_input_ptr() -> *mut u8 {
    std::ptr::addr_of_mut!(INPUT).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_output_ptr() -> *const u8 {
    std::ptr::addr_of!(OUTPUT).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_output_len() -> u32 {
    unsafe { std::ptr::addr_of!(OUTPUT_LEN).read() as u32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_stdout_ptr() -> *const u8 {
    std::ptr::addr_of!(STDOUT).cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_stdout_len() -> u32 {
    unsafe { std::ptr::addr_of!(STDOUT_LEN).read() as u32 }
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
pub extern "C" fn sericite_last_failed() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_FAILED).read() }
}

#[unsafe(no_mangle)]
pub extern "C" fn sericite_last_frame_depth() -> u32 {
    unsafe { std::ptr::addr_of!(LAST_FRAME_DEPTH).read() }
}

fn set_output(text: &str) -> Result<(), Error> {
    if text.len() > BUFFER_CAPACITY {
        return Err(Error::internal("WASM response buffer is too small"));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            text.as_ptr(),
            std::ptr::addr_of_mut!(OUTPUT).cast::<u8>(),
            text.len(),
        );
        std::ptr::addr_of_mut!(OUTPUT_LEN).write(text.len());
    }
    Ok(())
}

fn set_stdout_bytes(bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() > BUFFER_CAPACITY {
        return Err(Error::internal("WASM stdout buffer is too small"));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            std::ptr::addr_of_mut!(STDOUT).cast::<u8>(),
            bytes.len(),
        );
        std::ptr::addr_of_mut!(STDOUT_LEN).write(bytes.len());
    }
    Ok(())
}

fn record_session(view: &SessionView) -> Result<(), Error> {
    set_stdout_bytes(&view.stdout)?;
    unsafe {
        std::ptr::addr_of_mut!(LAST_WORK).write(view.work);
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(view.compile_work);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(view.output_octets);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(view.retired);
        std::ptr::addr_of_mut!(LAST_DONE).write(view.done as u32);
        std::ptr::addr_of_mut!(LAST_WAITING_INPUT).write(view.waiting_input as u32);
        std::ptr::addr_of_mut!(LAST_FAILED).write(view.failed as u32);
        std::ptr::addr_of_mut!(LAST_FRAME_DEPTH).write(view.frame_depth);
    }
    Ok(())
}

fn fail(error: Error) -> u32 {
    let _ = set_output(error.text());
    match error.kind {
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

#[unsafe(no_mangle)]
pub extern "C" fn sericite_parse_decimal(
    input_len: u32,
    max_work: u64,
    max_integer_bits: u32,
) -> u32 {
    unsafe {
        std::ptr::addr_of_mut!(OUTPUT_LEN).write(0);
        std::ptr::addr_of_mut!(STDOUT_LEN).write(0);
        std::ptr::addr_of_mut!(LAST_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(0);
        std::ptr::addr_of_mut!(LAST_BITS).write(0);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(0);
        std::ptr::addr_of_mut!(LAST_DONE).write(0);
        std::ptr::addr_of_mut!(LAST_WAITING_INPUT).write(0);
        std::ptr::addr_of_mut!(LAST_FAILED).write(0);
        std::ptr::addr_of_mut!(LAST_FRAME_DEPTH).write(0);
    }
    if input_len as usize > BUFFER_CAPACITY {
        return fail(Error::conversion("decimal input exceeds the host buffer"));
    }
    let input = unsafe {
        std::slice::from_raw_parts(sericite_input_ptr().cast_const(), input_len as usize)
    };
    let Ok(input) = std::str::from_utf8(input) else {
        return fail(Error::conversion("decimal input is not valid UTF-8"));
    };
    let mut kernel = Kernel::new(ResourceLimits {
        max_work: Some(max_work),
        max_live_heap_bytes: (16 * BUFFER_CAPACITY) as u64,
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
        std::ptr::addr_of_mut!(LAST_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(0);
        std::ptr::addr_of_mut!(LAST_BITS).write(0);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(0);
        std::ptr::addr_of_mut!(LAST_DONE).write(0);
        std::ptr::addr_of_mut!(LAST_WAITING_INPUT).write(0);
        std::ptr::addr_of_mut!(LAST_FAILED).write(0);
        std::ptr::addr_of_mut!(LAST_FRAME_DEPTH).write(0);
    }
}

fn resource_limits(max_work: u64, max_integer_bits: u32, max_output_octets: u64) -> ResourceLimits {
    ResourceLimits {
        max_work: Some(max_work),
        max_live_heap_bytes: (16 * BUFFER_CAPACITY) as u64,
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
    let session = match session {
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
    let bytes = request_bytes(input, position, 4)?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn request_text<'a>(input: &'a [u8], position: &mut usize) -> Result<&'a str, Error> {
    let length = request_u32(input, position)? as usize;
    std::str::from_utf8(request_bytes(input, position, length)?)
        .map_err(|_| Error::type_error("workspace request text is not valid UTF-8"))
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
    if input_len as usize > BUFFER_CAPACITY {
        return fail(Error::type_error(
            "workspace request exceeds the host buffer",
        ));
    }
    if file_count as usize > input_len as usize / 8 {
        return fail(Error::type_error("workspace request file count is invalid"));
    }
    let input = unsafe {
        std::slice::from_raw_parts(sericite_input_ptr().cast_const(), input_len as usize)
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
        Ok(HostSession::new_with_files(
            source,
            entry_file,
            &files,
            resource_limits(max_work, max_integer_bits, max_output_octets),
            CompileLimits {
                max_compile_work,
                max_compile_heap_bytes: (16 * BUFFER_CAPACITY) as u64,
                ..CompileLimits::default()
            },
            debug_result != 0,
        )?)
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
    if input_len as usize > BUFFER_CAPACITY {
        return fail(Error::syntax("source exceeds the host buffer"));
    }
    let input = unsafe {
        std::slice::from_raw_parts(sericite_input_ptr().cast_const(), input_len as usize)
    };
    let Ok(source) = std::str::from_utf8(input) else {
        return fail(Error::syntax("source is not valid UTF-8"));
    };
    install_session(HostSession::new(
        source,
        resource_limits(max_work, max_integer_bits, max_output_octets),
        CompileLimits {
            max_compile_work,
            max_compile_heap_bytes: (16 * BUFFER_CAPACITY) as u64,
            ..CompileLimits::default()
        },
        debug_result != 0,
    ))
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
    if input_len as usize > BUFFER_CAPACITY {
        return fail(Error::conversion("input exceeds the host buffer"));
    }
    let input = unsafe {
        std::slice::from_raw_parts(sericite_input_ptr().cast_const(), input_len as usize)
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
pub extern "C" fn sericite_session_close() -> u32 {
    let session = unsafe { (&mut *std::ptr::addr_of_mut!(HOST_SESSION)).take() };
    match session {
        Some(session) => match session.dispose() {
            Ok(_) => 0,
            Err(error) => fail(error),
        },
        None => 0,
    }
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
