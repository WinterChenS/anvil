//! Cross-platform system notifications for finished conversations.
//!
//! Every runtime path that produces a turn goes through `SessionService`, so
//! the notification hook lives at the session layer's terminal event instead of
//! in any frontend page. That covers ordinary chat, scheduled fires, DingTalk
//! channel turns and background worker wakes with one implementation and one
//! dedupe key (the run id).
//!
//! Delivery is best-effort and asynchronous for turn completion: a missing
//! notification daemon or a refused permission is written to the host log and
//! never fails the turn. There is deliberately no click-to-open callback; click
//! routing differs too much between macOS, Windows and Linux, so this module
//! only pops the notification.
//!
//! Platform implementations:
//! * macOS: `NSUserNotification` / `NSUserNotificationCenter`, delivered on the
//!   main thread (through `AppHandle::run_on_main_thread`).
//! * Windows: WinRT toast XML through `ToastNotificationManager`, delivered on
//!   the main thread.
//! * Linux: `notify-send` with a `gdbus org.freedesktop.Notifications.Notify`
//!   fallback, on a background thread. Every argument is passed as an argv
//!   element; no shell string is ever built.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use anvil_session::RunStatus;
use tauri::AppHandle;

use crate::log::HostLog;
use crate::prefs::LANGUAGE_EN_US;

/// Maximum number of user-visible characters in a notification body.
pub const BODY_MAX_CHARS: usize = 160;

/// The title and informative text of one notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
}

/// English is the only non-Chinese catalogue language; anything else falls back
/// to the default Chinese copy, matching the host's language normalization.
fn is_english(language: &str) -> bool {
    language.trim().eq_ignore_ascii_case(LANGUAGE_EN_US)
}

/// Collapses whitespace and removes control characters while keeping a single
/// space between words. Newlines and tabs therefore do not glue words together.
fn sanitize_text(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

/// Unicode-safe truncation: never splits a UTF-8 sequence and counts characters
/// (not bytes). A clipped string fits inside `max_chars` including the ellipsis.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

/// Localized title with the session title fallback to `Anvil`.
pub fn format_title(session_title: &str, status: RunStatus, language: &str) -> String {
    let cleaned = sanitize_text(session_title);
    let base = if cleaned.is_empty() {
        "Anvil"
    } else {
        cleaned.as_str()
    };
    let suffix = match (status, is_english(language)) {
        (RunStatus::Completed, false) => "已完成",
        (RunStatus::Completed, true) => "Done",
        (RunStatus::Failed, false) => "失败",
        (RunStatus::Failed, true) => "Failed",
        (RunStatus::Aborted, false) => "已停止",
        (RunStatus::Aborted, true) => "Stopped",
        (RunStatus::Running, false) => "运行中",
        (RunStatus::Running, true) => "Running",
    };
    format!("{base} · {suffix}")
}

/// Localized body: the cleaned final answer for a completed turn, the cleaned
/// error summary for a failed one, truncated to [`BODY_MAX_CHARS`].
pub fn format_body(
    status: RunStatus,
    error: Option<&str>,
    final_text: &str,
    language: &str,
) -> String {
    let english = is_english(language);
    let raw = match status {
        RunStatus::Completed => {
            let cleaned = sanitize_text(final_text);
            if cleaned.is_empty() {
                if english {
                    "Turn completed".to_string()
                } else {
                    "回复已完成".to_string()
                }
            } else {
                cleaned
            }
        }
        RunStatus::Failed => {
            let cleaned = sanitize_text(error.unwrap_or(""));
            if cleaned.is_empty() {
                if english {
                    "Run failed".to_string()
                } else {
                    "运行失败".to_string()
                }
            } else {
                cleaned
            }
        }
        _ => String::new(),
    };
    truncate_chars(&raw, BODY_MAX_CHARS)
}

/// Builds the notification for a finished run, or `None` when it must stay
/// silent (a user-stopped run, or a non-terminal status).
pub fn run_notification(
    session_title: &str,
    status: RunStatus,
    error: Option<&str>,
    final_text: &str,
    language: &str,
) -> Option<Notification> {
    if !matches!(status, RunStatus::Completed | RunStatus::Failed) {
        return None;
    }
    Some(Notification {
        title: format_title(session_title, status, language),
        body: format_body(status, error, final_text, language),
    })
}

/// Copy for the settings page's test button.
pub fn test_notification(language: &str) -> Notification {
    if is_english(language) {
        Notification {
            title: "Anvil · Test notification".to_string(),
            body: "System notifications are working.".to_string(),
        }
    } else {
        Notification {
            title: "Anvil · 测试通知".to_string(),
            body: "系统通知已接通。".to_string(),
        }
    }
}

/// Escapes text for XML element content / attributes used in a Windows toast.
#[allow(dead_code)]
pub(crate) fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// The toast XML handed to WinRT. Pure so it can be tested on every platform.
#[allow(dead_code)]
pub(crate) fn toast_xml(title: &str, body: &str) -> String {
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape_xml(title),
        escape_xml(body)
    )
}

static SEEN_RUNS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Claims one run id for notification. Returns `false` when this run was
/// already announced in this process.
fn claim_run(run_id: &str) -> bool {
    let seen = SEEN_RUNS.get_or_init(|| Mutex::new(HashSet::new()));
    match seen.lock() {
        Ok(mut set) => {
            if !set.insert(run_id.to_string()) {
                return false;
            }
            // Keep the dedupe set bounded without ever dropping the newest id.
            if set.len() > 2048 {
                set.clear();
                set.insert(run_id.to_string());
            }
            true
        }
        // A poisoned lock must not make the app lose a notification forever.
        Err(_) => true,
    }
}

/// Dedupe + delivery with an injectable closure. Tests pass a recorder closure
/// so no unit test ever reaches the platform notification APIs.
pub(crate) fn deliver_run_notification<F: FnOnce(&Notification)>(
    notification: Option<Notification>,
    run_id: &str,
    deliver: F,
) -> bool {
    let Some(notification) = notification else {
        return false;
    };
    if !claim_run(run_id) {
        return false;
    }
    deliver(&notification);
    true
}

/// Entry point for the session terminal hook. Non-blocking: platform delivery
/// is scheduled on the thread it needs, and failures go only to the host log.
pub fn notify_run_finished(
    app: &AppHandle,
    session_title: &str,
    run_id: &str,
    status: RunStatus,
    error: Option<&str>,
    final_text: &str,
    language: &str,
    log: &HostLog,
) {
    let content = run_notification(session_title, status, error, final_text, language);
    deliver_run_notification(content, run_id, |notification| {
        deliver_async(
            app,
            notification.title.clone(),
            notification.body.clone(),
            log.clone(),
        );
    });
}

/// Entry point for the settings page's test button. Waits for the platform call
/// so the page can report success or the exact failure. The Tauri command runs
/// this on a blocking worker thread, never on the main thread, so macOS and
/// Windows can hand delivery to the main thread and wait for its answer.
pub fn send_test(app: &AppHandle, language: &str, log: &HostLog) -> Result<(), String> {
    let notification = test_notification(language);
    deliver_test(&notification, log, |title, body| {
        deliver_sync(app, title, body)
    })
}

/// Test delivery with an injectable platform call, so unit tests can exercise
/// the exact logging and error path from a non-main thread without popping a
/// real notification.
fn deliver_test<F>(notification: &Notification, log: &HostLog, deliver: F) -> Result<(), String>
where
    F: FnOnce(&str, &str) -> Result<(), String>,
{
    match deliver(&notification.title, &notification.body) {
        Ok(()) => {
            log.info("notifications: test notification sent");
            Ok(())
        }
        Err(error) => {
            log.error(&format!("notifications: test notification failed: {error}"));
            Err(error)
        }
    }
}

// ---------------------------------------------------------------------------
// macOS: NSUserNotificationCenter (deprecated but still available on the
// supported macOS range without adding a new crate)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn deliver_macos(title: &str, body: &str) -> Result<(), String> {
    use objc2::AnyThread;
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSString, NSUserNotification, NSUserNotificationCenter};

    autoreleasepool(|_| {
        let notification = NSUserNotification::init(NSUserNotification::alloc());
        let title = NSString::from_str(title);
        let body = NSString::from_str(body);
        notification.setTitle(Some(&title));
        notification.setInformativeText(Some(&body));
        let center = NSUserNotificationCenter::defaultUserNotificationCenter();
        center.deliverNotification(&notification);
        Ok(())
    })
}

#[cfg(target_os = "macos")]
fn deliver_sync(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let title = title.to_string();
    let body = body.to_string();
    app.run_on_main_thread(move || {
        let _ = sender.send(deliver_macos(&title, &body));
    })
    .map_err(|error| format!("cannot reach the main thread: {error}"))?;
    receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| format!("the main thread did not answer: {error}"))?
}

#[cfg(target_os = "macos")]
fn deliver_async(app: &AppHandle, title: String, body: String, log: HostLog) {
    let delivery_log = log.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if let Err(error) = deliver_macos(&title, &body) {
            delivery_log.error(&format!("notifications: macOS delivery failed: {error}"));
        }
    }) {
        log.error(&format!(
            "notifications: cannot reach the main thread: {error}"
        ));
    }
}

// ---------------------------------------------------------------------------
// Windows: WinRT toast notifications
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn deliver_windows(title: &str, body: &str) -> Result<(), String> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::core::HSTRING;

    let xml = toast_xml(title, body);
    let document = XmlDocument::new()
        .map_err(|error| format!("create toast XML document: {error}"))?;
    document
        .LoadXml(&HSTRING::from(xml.as_str()))
        .map_err(|error| format!("load toast XML: {error}"))?;
    let toast = ToastNotification::CreateToastNotification(&document)
        .map_err(|error| format!("create toast notification: {error}"))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
        "app.anvil.desktop",
    ))
    .map_err(|error| format!("create toast notifier: {error}"))?;
    notifier
        .Show(&toast)
        .map_err(|error| format!("show toast notification: {error}"))
}

#[cfg(target_os = "windows")]
fn deliver_sync(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let title = title.to_string();
    let body = body.to_string();
    app.run_on_main_thread(move || {
        let _ = sender.send(deliver_windows(&title, &body));
    })
    .map_err(|error| format!("cannot reach the main thread: {error}"))?;
    receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| format!("the main thread did not answer: {error}"))?
}

#[cfg(target_os = "windows")]
fn deliver_async(app: &AppHandle, title: String, body: String, log: HostLog) {
    let delivery_log = log.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if let Err(error) = deliver_windows(&title, &body) {
            delivery_log.error(&format!("notifications: Windows delivery failed: {error}"));
        }
    }) {
        log.error(&format!(
            "notifications: cannot reach the main thread: {error}"
        ));
    }
}

// ---------------------------------------------------------------------------
// Linux: notify-send with a gdbus fallback (argv arrays only)
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
fn command_succeeds(program: &str, args: &[&str]) -> Result<(), String> {
    use std::process::{Command, Stdio};

    let status = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{program} exited with {status}")),
        Err(error) => Err(format!("{program}: {error}")),
    }
}

#[cfg(target_os = "linux")]
fn deliver_linux(title: &str, body: &str) -> Result<(), String> {
    let notify = command_succeeds(
        "notify-send",
        &["--app-name", "Anvil", "--", title, body],
    );
    if notify.is_ok() {
        return Ok(());
    }
    let fallback = command_succeeds(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.freedesktop.Notifications",
            "--object-path",
            "/org/freedesktop/Notifications",
            "--method",
            "org.freedesktop.Notifications.Notify",
            "Anvil",
            "0",
            "",
            title,
            body,
            "[]",
            "{}",
            "5000",
        ],
    );
    fallback.map_err(|error| {
        format!(
            "{}; {}",
            notify.err().unwrap_or_else(|| "notify-send failed".to_string()),
            error
        )
    })
}

#[cfg(target_os = "linux")]
fn deliver_sync(_app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    deliver_linux(title, body)
}

#[cfg(target_os = "linux")]
fn deliver_async(_app: &AppHandle, title: String, body: String, log: HostLog) {
    let delivery_log = log.clone();
    let spawned = std::thread::Builder::new()
        .name("anvil-notifications".to_string())
        .spawn(move || {
            if let Err(error) = deliver_linux(&title, &body) {
                delivery_log.error(&format!(
                    "notifications: Linux delivery failed: {error}"
                ));
            }
        });
    if let Err(error) = spawned {
        log.error(&format!(
            "notifications: cannot spawn delivery thread: {error}"
        ));
    }
}

// ---------------------------------------------------------------------------
// Other platforms: reported as unsupported and logged, never panic
// ---------------------------------------------------------------------------

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn deliver_sync(_app: &AppHandle, _title: &str, _body: &str) -> Result<(), String> {
    Err("system notifications are unsupported on this platform".to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn deliver_async(_app: &AppHandle, _title: String, _body: String, log: HostLog) {
    log.error("notifications: system notifications are unsupported on this platform");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_use_the_session_name_and_localized_status() {
        assert_eq!(
            format_title("周报整理", RunStatus::Completed, "zh-CN"),
            "周报整理 · 已完成"
        );
        assert_eq!(
            format_title("Weekly report", RunStatus::Failed, "en-US"),
            "Weekly report · Failed"
        );
        assert_eq!(
            format_title("", RunStatus::Completed, "zh-CN"),
            "Anvil · 已完成"
        );
        assert_eq!(
            format_title("   \n\t ", RunStatus::Failed, "en-US"),
            "Anvil · Failed"
        );
        // Control characters and whitespace in a title are cleaned too.
        assert_eq!(
            format_title("A\u{0007}B\n C", RunStatus::Completed, "en-US"),
            "A B C · Done"
        );
    }

    #[test]
    fn completed_body_cleans_control_chars_and_whitespace() {
        assert_eq!(
            format_body(
                RunStatus::Completed,
                None,
                "  Hello\u{0000}\u{001b} world\n\n  again\t!  ",
                "zh-CN"
            ),
            "Hello world again !"
        );
    }

    #[test]
    fn empty_completed_reply_uses_localized_fallback() {
        assert_eq!(
            format_body(RunStatus::Completed, None, " \n\t\u{0007}", "zh-CN"),
            "回复已完成"
        );
        assert_eq!(
            format_body(RunStatus::Completed, None, "", "en-US"),
            "Turn completed"
        );
    }

    #[test]
    fn failed_body_prefers_the_error_summary_and_has_a_fallback() {
        assert_eq!(
            format_body(
                RunStatus::Failed,
                Some("runtime crashed\nat line 42"),
                "partial answer",
                "zh-CN"
            ),
            "runtime crashed at line 42"
        );
        assert_eq!(
            format_body(RunStatus::Failed, Some("  "), "partial", "en-US"),
            "Run failed"
        );
        assert_eq!(
            format_body(RunStatus::Failed, None, "", "zh-CN"),
            "运行失败"
        );
    }

    #[test]
    fn aborted_runs_never_build_a_notification() {
        assert_eq!(
            run_notification("Chat", RunStatus::Aborted, None, "partial", "zh-CN"),
            None
        );
        assert_eq!(
            run_notification("Chat", RunStatus::Running, None, "partial", "en-US"),
            None
        );
    }

    #[test]
    fn truncation_is_unicode_safe_and_capped_at_160_chars() {
        let raw = "汉".repeat(200);
        let body = format_body(RunStatus::Completed, None, &raw, "zh-CN");
        assert_eq!(body.chars().count(), BODY_MAX_CHARS);
        assert!(body.ends_with('…'));
        assert_eq!(body.chars().filter(|ch| *ch == '汉').count(), 159);

        let emoji = "🙂".repeat(180);
        let body = format_body(RunStatus::Completed, None, &emoji, "en-US");
        assert_eq!(body.chars().count(), BODY_MAX_CHARS);
        assert!(body.ends_with('…'));
        assert!(body.chars().take(159).all(|ch| ch == '🙂'));

        let exact = "a".repeat(BODY_MAX_CHARS);
        assert_eq!(
            format_body(RunStatus::Completed, None, &exact, "en-US"),
            exact
        );
    }

    #[test]
    fn toast_xml_escapes_markup_and_quotes() {
        let xml = toast_xml("A & B <C> \"D\" 'E'", "x < y & z");
        assert!(xml.contains("A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos;"));
        assert!(xml.contains("x &lt; y &amp; z"));
        assert!(!xml.contains("<C>"));
    }

    #[test]
    fn test_copy_follows_language() {
        assert_eq!(
            test_notification("zh-CN"),
            Notification {
                title: "Anvil · 测试通知".to_string(),
                body: "系统通知已接通。".to_string(),
            }
        );
        assert_eq!(
            test_notification("en-US"),
            Notification {
                title: "Anvil · Test notification".to_string(),
                body: "System notifications are working.".to_string(),
            }
        );
    }

    #[test]
    fn injectable_delivery_fires_once_per_run_id() {
        let mut delivered = Vec::new();
        let notification = run_notification(
            "Chat",
            RunStatus::Completed,
            None,
            "done",
            "zh-CN",
        );
        let run_id = format!("test-run-dedupe-{}", std::process::id());
        assert!(deliver_run_notification(
            notification.clone(),
            &run_id,
            |item| delivered.push(item.clone())
        ));
        assert!(!deliver_run_notification(
            notification,
            &run_id,
            |item| delivered.push(item.clone())
        ));
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].title, "Chat · 已完成");
        assert_eq!(delivered[0].body, "done");

        // An aborted run has no notification, so it never reaches the closure.
        let mut aborted_calls = 0;
        assert!(!deliver_run_notification(
            run_notification("Chat", RunStatus::Aborted, None, "partial", "zh-CN"),
            "test-run-aborted",
            |_| aborted_calls += 1
        ));
        assert_eq!(aborted_calls, 0);
    }

    #[test]
    fn test_delivery_logic_succeeds_from_a_non_main_thread() {
        let dir = std::env::temp_dir().join(format!(
            "anvil-notifications-test-{}",
            std::process::id()
        ));
        let log = HostLog::open(&dir).expect("open test host log");
        let worker = std::thread::Builder::new()
            .name("anvil-notifications-test".to_string())
            .spawn(move || {
                let notification = test_notification("en-US");
                deliver_test(&notification, &log, |title, body| {
                    assert_eq!(title, "Anvil · Test notification");
                    assert_eq!(body, "System notifications are working.");
                    Ok(())
                })
            })
            .expect("spawn non-main thread");
        worker
            .join()
            .expect("non-main delivery logic panicked")
            .expect("non-main delivery logic failed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
