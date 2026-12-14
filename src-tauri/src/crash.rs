//! What the process does when something below Rust takes it down.
//!
//! A native fault in the decoder leaves no panic, no error and no log line — the
//! process is simply gone, which is what "the app disappeared" looks like from
//! the outside. Windows does have somewhere to ask: the unhandled-exception
//! filter runs before the process dies, and the exception code alone says
//! whether it was a stack overflow (`0xC00000FD`), an access violation
//! (`0xC0000005`) or a fail-fast from the stack cookie (`0xC0000409`).
//!
//! This writes that down and lets Windows finish the job. It deliberately does
//! not try to continue: a process that survived a corrupted stack is worse than
//! one that restarted.

#[cfg(windows)]
pub fn install() {
    /// `EXCEPTION_CONTINUE_SEARCH`: let Windows finish, we only wanted to know.
    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

    /// Declared here rather than pulled in behind a feature flag: this is the
    /// whole surface needed, and kernel32 always has it.
    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(
            filter: Option<unsafe extern "system" fn(*mut ExceptionPointers) -> i32>,
        ) -> *mut core::ffi::c_void;
    }

    /// `EXCEPTION_RECORD`, as the system lays it out.
    #[repr(C)]
    struct ExceptionRecord {
        code: u32,
        flags: u32,
        record: *mut ExceptionRecord,
        address: *mut core::ffi::c_void,
        /// Enough parameters for every code Windows uses.
        information: [usize; 15],
    }

    #[repr(C)]
    struct ExceptionPointers {
        exception_record: *mut ExceptionRecord,
        context: *mut core::ffi::c_void,
    }

    unsafe extern "system" fn filter(info: *mut ExceptionPointers) -> i32 {
        if !info.is_null() {
            let record = unsafe { (*info).exception_record };
            if !record.is_null() {
                let code = unsafe { (*record).code };
                let address = unsafe { (*record).address } as usize;
                crate::log::error(format!(
                    "fatal: the process is going down with exception 0x{code:08X} at 0x{address:016X} ({})",
                    describe(code)
                ));
            }
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    unsafe {
        SetUnhandledExceptionFilter(Some(filter));
    }
}

/// Nothing to install where the OS has no unhandled-exception filter to ask.
///
/// The caller is the startup path, which is the same on every platform; keeping
/// the function present (rather than guarding the call) means the Linux and
/// macOS builds compile without carrying a Windows-only condition at the call
/// site, and a future platform can fill this in without touching startup.
#[cfg(not(windows))]
pub fn install() {}

/// Write down which copy of the C++ runtime the process actually loaded.
///
/// whisper.cpp is C++. If the loader picks up a `libstdc++-6.dll` built by a
/// different GCC — Git for Windows ships one and puts it on PATH — the first
/// `std::ifstream` in whisper touches a vtable that does not match and the
/// process dies with an access violation. That failure looks like "the app just
/// disappears", so the path of the loaded module belongs in the log.
#[cfg(windows)]
pub fn log_runtime_dlls() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut core::ffi::c_void;
        fn GetModuleFileNameW(module: *mut core::ffi::c_void, name: *mut u16, size: u32) -> u32;
    }

    for dll in ["libstdc++-6.dll", "libgcc_s_seh-1.dll", "libwinpthread-1.dll"] {
        let wide: Vec<u16> = dll.encode_utf16().chain(std::iter::once(0)).collect();
        let module = unsafe { GetModuleHandleW(wide.as_ptr()) };
        if module.is_null() {
            crate::log::info(format!("runtime: {dll} is not loaded"));
            continue;
        }
        let mut buffer = [0_u16; 512];
        let length = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) };
        let path = OsString::from_wide(&buffer[..length as usize]);
        crate::log::info(format!("runtime: {dll} loaded from {:?}", path));
    }
}

#[cfg(not(windows))]
pub fn log_runtime_dlls() {}

/// The names a support engineer recognises.
#[cfg(windows)]
fn describe(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "access violation",
        0xC000_00FD => "stack overflow",
        0xC000_0409 => "fail-fast (stack cookie or abort)",
        0xC000_0374 => "fail-fast exception",
        0xC000_001D => "invalid parameter",
        0x8000_0003 => "breakpoint",
        _ => "unknown exception",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(windows)]
    fn the_codes_are_named() {
        assert_eq!(super::describe(0xC000_00FD), "stack overflow");
        assert_eq!(super::describe(0xC000_0005), "access violation");
        assert_eq!(super::describe(0xC000_0409), "fail-fast (stack cookie or abort)");
    }
}
