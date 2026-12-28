//! Bounded main-thread dispatch and bounded shutdown joins.
//!
//! Window and webview state getters in Tauri (`is_visible`, `url`, `bounds`,
//! ...) send a message to the main thread and wait for its answer with no
//! timeout. A background thread that calls one while the main thread is busy in
//! a synchronous command, waiting for a lock that thread holds, or already
//! inside `RunEvent::Exit` can therefore wedge the event loop or hang a shutdown
//! join forever. These helpers keep both waits bounded so a window close or exit
//! always finishes.

use std::sync::mpsc::channel;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tauri::AppHandle;

/// Runs `work` on the main thread and waits at most `timeout` for its answer.
///
/// Tauri runs the closure inline when the caller already is the main thread, so
/// that case completes without a round trip. `None` means dispatch failed or
/// the main thread did not answer in time; callers fall back to a cached value
/// or a safe failure instead of blocking.
pub fn run_on_main<T, W>(app: &AppHandle, timeout: Duration, work: W) -> Option<T>
where
    T: Send + 'static,
    W: FnOnce() -> T + Send + 'static,
{
    let app = app.clone();
    dispatch_bounded(
        timeout,
        move |task| {
            app.run_on_main_thread(move || task())
                .map_err(|error| error.to_string())
        },
        work,
    )
}

/// The pure dispatch primitive behind [`run_on_main`], testable without Tauri.
pub fn dispatch_bounded<T, D, W>(timeout: Duration, dispatch: D, work: W) -> Option<T>
where
    T: Send + 'static,
    D: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> Result<(), String>,
    W: FnOnce() -> T + Send + 'static,
{
    let (sender, receiver) = channel();
    let mut work = Some(work);
    let task: Box<dyn FnOnce() + Send + 'static> = Box::new(move || {
        if let Some(work) = work.take() {
            let _ = sender.send(work());
        }
    });
    if dispatch(task).is_err() {
        return None;
    }
    receiver.recv_timeout(timeout).ok()
}

/// Waits at most `timeout` for one thread to finish.
///
/// Returns `true` when the thread finished and was joined. On timeout the
/// handle is dropped (detached): the process is exiting and a stuck thread must
/// not keep the shutdown handler on the main thread forever.
pub fn join_bounded(handle: JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if handle.is_finished() {
            let _ = handle.join();
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Joins every thread that finishes before one shared deadline.
///
/// Returns how many were still running at the deadline; those handles are
/// detached rather than blocking the caller.
pub fn join_all_bounded(handles: Vec<JoinHandle<()>>, timeout: Duration) -> usize {
    let deadline = Instant::now() + timeout;
    let mut pending: Vec<JoinHandle<()>> = Vec::new();
    for handle in handles {
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            pending.push(handle);
        }
    }
    while !pending.is_empty() {
        let mut still_running = Vec::new();
        for handle in pending.drain(..) {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                still_running.push(handle);
            }
        }
        pending = still_running;
        if pending.is_empty() {
            return 0;
        }
        if Instant::now() >= deadline {
            return pending.len();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_dispatch_returns_the_work_result() {
        let answer = dispatch_bounded(
            Duration::from_millis(200),
            |task| {
                task();
                Ok(())
            },
            || 7_u32,
        );
        assert_eq!(answer, Some(7));
    }

    #[test]
    fn dispatch_on_another_thread_returns_the_work_result() {
        let answer = dispatch_bounded(
            Duration::from_millis(500),
            |task| {
                std::thread::spawn(move || task());
                Ok(())
            },
            || "done".to_string(),
        );
        assert_eq!(answer, Some("done".to_string()));
    }

    #[test]
    fn a_dispatch_that_never_runs_is_bounded() {
        let answer = dispatch_bounded::<u32, _, _>(
            Duration::from_millis(20),
            |_task| Ok(()),
            || 9,
        );
        assert_eq!(answer, None);
    }

    #[test]
    fn a_rejected_dispatch_is_bounded() {
        let answer = dispatch_bounded::<u32, _, _>(
            Duration::from_millis(20),
            |_task| Err("main thread gone".to_string()),
            || 9,
        );
        assert_eq!(answer, None);
    }

    #[test]
    fn a_finished_thread_is_joined() {
        let handle = std::thread::spawn(|| {});
        assert!(join_bounded(handle, Duration::from_millis(500)));
    }

    #[test]
    fn a_stuck_thread_is_detached_at_the_deadline() {
        let (release, wait) = channel();
        let handle = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        assert!(!join_bounded(handle, Duration::from_millis(20)));
        let _ = release.send(());
    }

    #[test]
    fn join_all_reports_only_the_threads_still_running() {
        let (release, wait) = channel();
        let finished = std::thread::spawn(|| {});
        let stuck = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        let remaining = join_all_bounded(vec![finished, stuck], Duration::from_millis(20));
        assert_eq!(remaining, 1);
        let _ = release.send(());
    }
}
