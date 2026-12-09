//! 推理期间的进程峰值工作集。`state.full()` 是阻塞调用，没法在同一线程里
//! 周期采样，所以起一个只读采样线程；它不参与音频路径，也不影响推理耗时。

use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};

static PEAK: AtomicUsize = AtomicUsize::new(0);
static START: Once = Once::new();

#[cfg(windows)]
fn sample_working_set() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: 两个调用都只读取当前进程的统计信息；counters 已按结构体大小初始化 cb。
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) != 0 {
            counters.WorkingSetSize
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
fn sample_working_set() -> usize {
    0
}

fn observe(value: usize) {
    PEAK.fetch_max(value, Ordering::Relaxed);
}

/// 开始采样（幂等）。第一次调用之后，本进程其余时间都在记录峰值。
pub fn reset_peak() {
    START.call_once(|| {
        observe(sample_working_set());
        std::thread::spawn(|| {
            loop {
                observe(sample_working_set());
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
    });
    observe(sample_working_set());
}

pub fn peak_working_set() -> usize {
    observe(sample_working_set());
    PEAK.load(Ordering::Relaxed)
}
