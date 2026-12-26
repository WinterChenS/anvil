//! Host adapters for the SUPERBOT-CORE coordinator.
//!
//! Production binds the coordinator's [`Backend`] to the real existing
//! services (actions catalogue/prepare/execute, the fail-closed browser agent,
//! session status reads and host logging) and its [`Reasoner`] to one isolated
//! bundled-Pi print-mode turn. The Tauri commands below are the only new IPC
//! entry points; the event is only an invalidation signal.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::SessionQuery;
use anvil_session::model::SessionStatus;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};

use crate::session::SessionState;
use crate::state::HostState;

use super::{Backend, ReasonRequest, Reasoner, SubagentTick, Superbot, actions, browser, pi, subagent};

/// Invalidation event only: the UI must read a fresh snapshot, never treat the
/// payload as a business result.
pub const CHANGED_EVENT: &str = "anvil://superbot-changed";

struct HostBackend {
    app: AppHandle,
}

impl HostBackend {
    fn notify_output(&self, message_id: &str, text: &str, followup: bool) {
        let Some(host) = self.app.try_state::<HostState>() else {
            return;
        };
        let preferences = host.config.preferences.snapshot();
        if followup {
            crate::notifications::notify_followup_message(
                &self.app,
                message_id,
                text,
                &preferences.language,
                preferences.notify_on_completion,
                &host.config.log,
            );
        } else {
            crate::notifications::notify_assistant_message(
                &self.app,
                message_id,
                text,
                &preferences.language,
                preferences.notify_on_completion,
                &host.config.log,
            );
        }
    }
}

impl Backend for HostBackend {
    fn catalog(&self) -> Value {
        actions::catalog()
    }

    fn context(&self, query: &str) -> Value {
        actions::context(&self.app, query)
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        actions::prepare(&self.app, name, args)
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        actions::execute(&self.app, prepared, approved)
    }

    fn perform(&self, task_id: &str, prepared: &Value, approved: bool) -> Result<Value, String> {
        actions::execute_task(&self.app, Some(task_id), prepared, approved)
    }

    fn notify_assistant(&self, message_id: &str, text: &str) {
        self.notify_output(message_id, text, false);
    }

    fn notify_followup(&self, message_id: &str, text: &str) {
        self.notify_output(message_id, text, true);
    }

    fn tick_subagent(&self, _task_id: &str, run_id: &str) -> Result<SubagentTick, String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Err("superbot: session service is not ready".to_string());
        };
        let outcome = subagent::tick(&state, run_id)?;
        Ok(SubagentTick {
            terminal: outcome.terminal,
            delivered: outcome.delivered,
            ok: outcome.ok,
            detail: outcome.detail,
        })
    }

    fn cancel_subagent(&self, task_id: &str, run_id: Option<&str>) -> Result<(), String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Ok(());
        };
        subagent::cancel(&state, Some(task_id), run_id)
    }

    fn browser_run(
        &self,
        goal: &str,
        control: &std::sync::mpsc::Receiver<Value>,
        progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        browser::run(&self.app, goal, control, progress)
    }

    fn emit_changed(&self) {
        let _ = self.app.emit(CHANGED_EVENT, json!({ "changed": true }));
    }

    fn bundled_pi(&self) -> Result<Arc<BundledPi>, String> {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return Err("superbot: session service is not ready".to_string());
        };
        if let Some(bundle) = state.bundled_pi() {
            return Ok(bundle);
        }
        if let Some(reason) = state.pi_failure() {
            return Err(format!("superbot: bundled Pi is unavailable: {reason}"));
        }
        Err("superbot: bundled Pi is not ready".to_string())
    }

    fn any_chat_running(&self) -> bool {
        let Some(state) = self.app.try_state::<SessionState>() else {
            return false;
        };
        state
            .with_reader(|store| {
                let page = store
                    .sessions(&SessionQuery {
                        limit: Some(200),
                        ..Default::default()
                    })
                    .map_err(|error| error.to_wire().to_string())?;
                Ok(page
                    .sessions
                    .iter()
                    .any(|session| session.status == SessionStatus::Running))
            })
            .unwrap_or(false)
    }

    fn log(&self, line: &str) {
        if let Some(host) = self.app.try_state::<HostState>() {
            host.config.log.info(line);
        }
    }
}

struct BundledPiReasoner {
    backend: Arc<dyn Backend>,
    cancel: Arc<AtomicBool>,
}

impl Reasoner for BundledPiReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        let bundle = self.backend.bundled_pi()?;
        let stream = pi::run_with_cancel(
            &bundle,
            &request.system,
            &request.prompt,
            Duration::from_millis(pi::PI_TIMEOUT_MS),
            &self.cancel,
        )?;
        let text = pi::extract_final_text(&stream);
        if text.trim().is_empty() {
            return Err("superbot: bundled Pi returned no structured output".to_string());
        }
        Ok(text)
    }
}

/// Tauri-managed coordinator plus the dormant proactive tick scheduler.
pub struct SuperbotState {
    superbot: Arc<Superbot>,
    cancel_reasoning: Arc<AtomicBool>,
    scheduler_stop: Arc<(Mutex<bool>, Condvar)>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
}

impl SuperbotState {
    /// The coordinator handle used by the IPC commands.
    pub fn coordinator(&self) -> Arc<Superbot> {
        Arc::clone(&self.superbot)
    }

    /// Stop the scheduler and every coordinator thread. Safe to call twice.
    pub fn shutdown(&self) {
        self.cancel_reasoning.store(true, Ordering::SeqCst);
        {
            let (lock, wake) = &*self.scheduler_stop;
            if let Ok(mut stop) = lock.lock() {
                *stop = true;
                wake.notify_all();
            }
        }
        let scheduler = self
            .scheduler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(scheduler) = scheduler {
            let _ = scheduler.join();
        }
        self.superbot.shutdown();
    }
}

/// Minutes east of UTC. `ANVIL_UTC_OFFSET` mirrors the existing connector
/// helper; the fallback (UTC+8) matches that helper's documented default.
fn local_offset_minutes() -> i32 {
    if let Ok(raw) = std::env::var("ANVIL_UTC_OFFSET") {
        if let Ok(value) = raw.parse::<i32>() {
            return value.clamp(-840, 840);
        }
    }
    480
}

/// Build the coordinator and its scheduler thread. The scheduler stays dormant
/// (no tick, no session-ledger read, no Pi) until `enabled && proactive`.
pub fn start(app: AppHandle) -> SuperbotState {
    let backend: Arc<dyn Backend> = Arc::new(HostBackend { app: app.clone() });
    let cancel_reasoning = Arc::new(AtomicBool::new(false));
    let reasoner: Arc<dyn Reasoner> = Arc::new(BundledPiReasoner {
        backend: Arc::clone(&backend),
        cancel: Arc::clone(&cancel_reasoning),
    });
    let data_dir = app
        .try_state::<HostState>()
        .map(|state| state.config.data_dir.clone())
        .unwrap_or_default();
    let now = anvil_session::clock::unix_millis();
    let superbot = Superbot::new(data_dir, backend, reasoner, now);

    let stop = Arc::new((Mutex::new(false), Condvar::new()));
    let scheduler = {
        let superbot = Arc::clone(&superbot);
        let stop = Arc::clone(&stop);
        thread::Builder::new()
            .name("anvil-superbot-scheduler".to_string())
            .spawn(move || loop {
                let (lock, wake) = &*stop;
                let guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if *guard {
                    break;
                }
                let (guard, _) = wake
                    .wait_timeout(guard, Duration::from_secs(30))
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if *guard {
                    break;
                }
                drop(guard);
                if superbot.enabled_and_proactive() {
                    let now = anvil_session::clock::unix_millis();
                    if let Err(error) = superbot.tick(now, local_offset_minutes()) {
                        eprintln!("anvil: superbot tick: {error}");
                    }
                }
            })
            .ok()
    };
    SuperbotState {
        superbot,
        cancel_reasoning,
        scheduler_stop: stop,
        scheduler: Mutex::new(scheduler),
    }
}

/// Read the snapshot. An ordinary command, no side effects.
#[tauri::command]
pub async fn superbot_snapshot(app: AppHandle) -> Result<Value, String> {
    let state = app
        .try_state::<SuperbotState>()
        .ok_or_else(|| "superbot: coordinator is not available".to_string())?;
    let superbot = state.coordinator();
    superbot.snapshot(anvil_session::clock::unix_millis())
}

/// A UI `{type:"visible",visible:false}` command is real only when the main
/// window actually left the foreground. Moving focus into the embedded browser
/// pane inside the same window fires the page's `blur` while the OS window stays
/// focused and visible; treating that as leaving cancelled every live browser
/// task (the native flow closed its own tab right after the first page load).
fn visibility_false_is_spurious(
    request: &Value,
    window_focused: bool,
    window_visible: bool,
    window_minimized: bool,
) -> bool {
    request.get("type").and_then(Value::as_str) == Some("visible")
        && request.get("visible").and_then(Value::as_bool) == Some(false)
        && window_focused
        && window_visible
        && !window_minimized
}

/// Send one UI command. Only this trusted window can call it; approval
/// execution still uses the host-held prepared token from `prepare`.
#[tauri::command]
pub async fn superbot_command(app: AppHandle, request: Value) -> Result<Value, String> {
    let state = app
        .try_state::<SuperbotState>()
        .ok_or_else(|| "superbot: coordinator is not available".to_string())?;
    let superbot = state.coordinator();
    let now = anvil_session::clock::unix_millis();
    if request.get("type").and_then(Value::as_str) == Some("visible")
        && request.get("visible").and_then(Value::as_bool) == Some(false)
    {
        let (focused, visible, minimized) = match app.get_window("main") {
            Some(window) => (
                window.is_focused().unwrap_or(false),
                window.is_visible().unwrap_or(false),
                window.is_minimized().unwrap_or(false),
            ),
            None => (false, false, false),
        };
        if visibility_false_is_spurious(&request, focused, visible, minimized) {
            return superbot.snapshot(now);
        }
    }
    superbot.command(request, now)
}

/// Encrypt one credential payload with the catalog's existing secret store
/// (`secrets::protect` + `Store::store_credential`). Errors only carry the
/// catalog error code: the plaintext and ciphertext never reach a message.
pub(super) fn store_credential_payload(
    catalog_database: &Path,
    name: &str,
    payload: &str,
    at: &str,
) -> Result<(), String> {
    let mut store = anvil_catalog::Store::open(catalog_database)
        .map_err(|error| format!("superbot: 打开凭证存储失败（{}）", error.code()))?;
    let dir = store.dir().to_path_buf();
    let ciphertext = anvil_catalog::secrets::protect(&dir, payload)
        .map_err(|error| format!("superbot: 加密凭证失败（{}）", error.code()))?;
    store
        .store_credential(name, &ciphertext, at)
        .map_err(|error| format!("superbot: 写入凭证失败（{}）", error.code()))?;
    Ok(())
}

/// Submit one login credential request from the trusted local UI. Values only
/// travel from the modal to this command and into encrypted host storage;
/// nothing is returned or logged in plaintext.
#[tauri::command]
pub async fn superbot_submit_credential(app: AppHandle, request: Value) -> Result<Value, String> {
    let state = app
        .try_state::<SuperbotState>()
        .ok_or_else(|| "superbot: coordinator is not available".to_string())?;
    let session = app
        .try_state::<SessionState>()
        .ok_or_else(|| "superbot: session service is not ready".to_string())?;
    let catalog_database = session.catalog_database().to_path_buf();
    let superbot = state.coordinator();
    let now = anvil_session::clock::unix_millis();
    let at = anvil_catalog::clock::rfc3339(now / 1000);
    superbot.submit_credential(&request, now, |name, payload| {
        store_credential_payload(&catalog_database, name, payload, &at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_and_offset_helpers_are_stable() {
        assert_eq!(CHANGED_EVENT, "anvil://superbot-changed");
        let offset = local_offset_minutes();
        assert!((-840..=840).contains(&offset));
    }

    #[test]
    fn in_app_blur_is_ignored_while_main_window_stays_active() {
        let hide = json!({ "type": "visible", "visible": false });
        // Focus moved into the embedded browser pane: OS window still active.
        assert!(visibility_false_is_spurious(&hide, true, true, false));
        // Real app switch / minimize / hide must still reach the coordinator.
        assert!(!visibility_false_is_spurious(&hide, false, true, false));
        assert!(!visibility_false_is_spurious(&hide, true, false, false));
        assert!(!visibility_false_is_spurious(&hide, true, true, true));
        // Only visible=false is filtered; everything else passes through.
        assert!(!visibility_false_is_spurious(
            &json!({ "type": "visible", "visible": true }),
            true,
            true,
            false
        ));
        assert!(!visibility_false_is_spurious(
            &json!({ "type": "stop" }),
            true,
            true,
            false
        ));
    }
}
