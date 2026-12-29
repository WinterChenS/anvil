//! Peak resident set size for the probe's timing/memory evidence.
//!
//! Unix exposes the process lifetime peak directly via `getrusage`. Windows
//! has no cheaper equivalent here, so a small sampler thread records the
//! working set peak while the probe runs.

#[cfg(unix)]
pub fn start_sampler() {}

#[cfg(unix)]
pub fn peak_rss_bytes() -> Option<u64> {
    // SAFETY: `getrusage` only writes into the zeroed `rusage` structure.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0 {
            let raw = usage.ru_maxrss as u64;
            // macOS reports bytes; Linux reports KiB.
            Some(if cfg!(target_os = "macos") {
                raw
            } else {
                raw * 1024
            })
        } else {
            None
        }
    }
}

#[cfg(windows)]
mod windows_impl {
    use std::sync::Once;
    use std::sync::atomic::{AtomicU64, Ordering};

    static PEAK: AtomicU64 = AtomicU64::new(0);
    static START: Once = Once::new();

    fn sample() -> u64 {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        // SAFETY: both calls only read current-process statistics; `cb` is set
        // to the structure's size before the call.
        unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
                counters.WorkingSetSize as u64
            } else {
                0
            }
        }
    }

    fn observe() {
        PEAK.fetch_max(sample(), Ordering::Relaxed);
    }

    pub fn start_sampler() {
        START.call_once(|| {
            observe();
            std::thread::spawn(|| {
                loop {
                    observe();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            });
        });
        observe();
    }

    pub fn peak_rss_bytes() -> Option<u64> {
        observe();
        let value = PEAK.load(Ordering::Relaxed);
        (value > 0).then_some(value)
    }
}

#[cfg(windows)]
pub use windows_impl::{peak_rss_bytes, start_sampler};

#[cfg(not(any(unix, windows)))]
pub fn start_sampler() {}

#[cfg(not(any(unix, windows)))]
pub fn peak_rss_bytes() -> Option<u64> {
    None
}
