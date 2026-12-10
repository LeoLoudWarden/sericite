use crate::Kernel;
use crate::accounting::ResourceLimits;
use crate::compiler::CompileLimits;
use crate::error::{Error, ErrorKind};
use crate::output::VirtualStdout;
use crate::value::Value;
use crate::vm::RegisterVm;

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

fn set_stdout(stdout: &VirtualStdout) -> Result<(), Error> {
    if stdout.len() > BUFFER_CAPACITY {
        return Err(Error::internal("WASM stdout buffer is too small"));
    }
    let bytes = stdout.bytes();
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

fn record_vm(
    meter: &crate::accounting::Meter<'_>,
    vm: &RegisterVm,
    root: crate::accounting::AccountId,
) -> Result<(), Error> {
    set_stdout(vm.stdout())?;
    let work = meter.account_work(root)?;
    let output = meter.account_output_octets(root)?;
    let retired = vm.instructions_retired();
    unsafe {
        std::ptr::addr_of_mut!(LAST_WORK).write(work);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(output);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(retired);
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

fn run_source(
    input_len: u32,
    max_compile_work: u64,
    max_work: u64,
    max_integer_bits: u32,
    max_output_octets: u64,
    debug_result: bool,
) -> u32 {
    unsafe {
        std::ptr::addr_of_mut!(OUTPUT_LEN).write(0);
        std::ptr::addr_of_mut!(STDOUT_LEN).write(0);
        std::ptr::addr_of_mut!(LAST_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(0);
        std::ptr::addr_of_mut!(LAST_RETIRED).write(0);
        std::ptr::addr_of_mut!(LAST_BITS).write(0);
        std::ptr::addr_of_mut!(LAST_OUTPUT_OCTETS).write(0);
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
    let mut kernel = Kernel::new(ResourceLimits {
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
    });
    let root = kernel.root();
    let program = match kernel.compile_root(
        root,
        source,
        CompileLimits {
            max_compile_work,
            max_compile_heap_bytes: (16 * BUFFER_CAPACITY) as u64,
            ..CompileLimits::default()
        },
    ) {
        Ok(program) => program,
        Err(error) => return fail(error),
    };
    unsafe {
        std::ptr::addr_of_mut!(LAST_COMPILE_WORK).write(program.compile_work());
    }
    let route = match kernel.route(&[root]) {
        Ok(route) => route,
        Err(error) => return fail(error),
    };
    let mut meter = kernel.meter(route);
    let mut vm = match RegisterVm::new(&program, &mut meter) {
        Ok(vm) => vm,
        Err(error) => {
            let work = meter.account_work(root).unwrap_or(0);
            unsafe {
                std::ptr::addr_of_mut!(LAST_WORK).write(work);
            }
            let _ = program.dispose(&mut meter);
            return fail(error);
        }
    };
    if let Err(error) = vm.run(&program, &mut meter) {
        let _ = record_vm(&meter, &vm, root);
        let _ = vm.dispose(&mut meter);
        let _ = program.dispose(&mut meter);
        return fail(error);
    }
    if let Err(error) = record_vm(&meter, &vm, root) {
        let _ = vm.dispose(&mut meter);
        let _ = program.dispose(&mut meter);
        return fail(error);
    }
    let bits = if debug_result {
        let Some(result) = vm.register(&program, "result").and_then(Value::as_bigint) else {
            let _ = vm.dispose(&mut meter);
            let _ = program.dispose(&mut meter);
            return fail(Error::name("result variable is not defined"));
        };
        let value = match meter.bigint(result) {
            Ok(value) => value,
            Err(error) => {
                let _ = vm.dispose(&mut meter);
                let _ = program.dispose(&mut meter);
                return fail(error);
            }
        };
        let text = value.to_hex();
        let bits = value.bit_length();
        if let Err(error) = set_output(&text) {
            let _ = vm.dispose(&mut meter);
            let _ = program.dispose(&mut meter);
            return fail(error);
        }
        bits
    } else {
        0
    };
    if let Err(error) = vm.dispose(&mut meter) {
        let _ = program.dispose(&mut meter);
        return fail(error);
    }
    if let Err(error) = program.dispose(&mut meter) {
        return fail(error);
    }
    unsafe {
        std::ptr::addr_of_mut!(LAST_BITS).write(bits);
    }
    0
}
