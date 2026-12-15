// A release binary started from Explorer / the Start menu must not open a
// console window first: this is a GUI app. Debug builds keep the console so
// `cargo run` and the native test runner still show diagnostics. Startup
// failures are reported by a message box (see below), not by stderr.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Err(error) = anvil::desktop::run() {
        eprintln!("Anvil: {error}");
        report_startup_failure(&error.to_string());
        std::process::exit(1);
    }
    quit_without_running_foreign_destructors();
}

/// Leave the process without letting the ONNX Runtime's C++ teardown run.
///
/// The voice-activity model loads `libonnxruntime.dylib` at run time. When that
/// library is in the process, ordinary exit — `main` returning, or `exit()`,
/// which runs the same `atexit` chain — walks its C++ static destructors and
/// throws out of one of them:
///
/// ```text
/// libc++abi: terminating due to uncaught exception of type
/// std::__1::system_error: mutex lock failed: Invalid argument
/// ```
///
/// which turns a clean quit into SIGABRT and a crash report, after the app has
/// already shut down (the `RunEvent::Exit` handler above has closed the ledger
/// and stopped the workers by then). Reproduced with a standalone binary that
/// only calls `ort::init_from(...).commit()`: exit code 134, or 0 with `_exit`.
/// Windows and Linux tear the library down without this, so the shortcut is
/// macOS only, and only on the success path — a startup failure must still
/// report itself normally.
#[cfg(target_os = "macos")]
fn quit_without_running_foreign_destructors() {
    // SAFETY: `_exit` takes no arguments, touches no Rust state, and every write
    // the app cares about is flushed by then: the log writes and flushes per
    // line, and SQLite commits are in its own WAL.
    unsafe { libc::_exit(0) }
}

#[cfg(not(target_os = "macos"))]
fn quit_without_running_foreign_destructors() {}

/// A desktop app started by double-click has no console, so an error printed to
/// stderr is invisible and a failed preflight looks like "it will not start".
/// Put the message somewhere it can be read, and show it.
fn report_startup_failure(error: &str) {
    let path = std::env::temp_dir().join("anvil-startup-error.txt");
    let text = format!(
        "Anvil 无法启动 / Anvil could not start\n\n{error}\n\n诊断信息已写入 / details: {}\n",
        path.display()
    );
    let _ = std::fs::write(&path, &text);
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

        let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
        let body = wide(&text);
        let title = wide("Anvil");
        // Ignoring the result is deliberate: if the dialog itself fails there is
        // nothing left to report to.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}
