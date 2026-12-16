//! Provider accounts for the models page.
//!
//! Pi authenticates per provider, so "add a model" is really two questions: what
//! can this machine call, and which account pays for it. This module answers the
//! second one:
//!
//! * the catalogue and stored credentials come from [`providers`], which owns
//!   `auth.json` / `models.json` writes;
//! * an API key is written directly — same shape as `pi auth login --api-key`;
//! * a browser sign-in runs through pi's own OAuth flows (`pi_auth.mjs`, which
//!   imports the module pi's CLI uses) and streams its prompts back to the page.
//!
//! The helper exists because `pi auth login` refuses to run without a terminal
//! and because re-implementing nine OAuth flows here would drift from pi on its
//! next release. The script never writes a file; every credential lands in
//! `auth.json` through one code path in this crate.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anvil_catalog::providers::{self, CustomProviderDraft, ProviderSnapshot};
use anvil_catalog::runtime::process::hide_console;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, State};

use crate::catalog::CatalogState;
use crate::state::HostState;

/// Streamed while a provider sign-in is running.
pub const PI_LOGIN_EVENT: &str = "anvil://pi-login";

/// The helper script, compiled in so the app never has to find a resource path.
const HELPER: &str = include_str!("pi_auth.mjs");

/// Name of the helper under the data directory.
const HELPER_NAME: &str = "pi-auth.mjs";

/// The model-catalogue helper: asks pi which models a provider ships.
const MODEL_HELPER: &str = include_str!("pi_models.mjs");
const MODEL_HELPER_NAME: &str = "pi-models.mjs";

/// A sign-in that never resolves must not hold a session for ever.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// One extra credential value the form collected (Cloudflare account id, …).
#[derive(Debug, Clone, Deserialize)]
pub struct ExtraValue {
    pub name: String,
    pub value: String,
}

/// One selectable answer in a provider's sign-in menu.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
}

/// One event of a running sign-in, as the page receives it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginEvent {
    pub session_id: String,
    pub provider_id: String,
    /// `auth_url`, `device_code`, `info`, `progress`, `prompt`, `done`, `error`.
    pub kind: String,
    pub message: Option<String>,
    pub url: Option<String>,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub instructions: Option<String>,
    /// Present on `prompt`: the id the answer has to be submitted with.
    pub prompt_id: Option<String>,
    /// Present on `prompt`: `secret`, `text`, `select`, or `manual_code`.
    pub prompt_kind: Option<String>,
    pub placeholder: Option<String>,
    pub options: Vec<LoginOption>,
    pub interval_seconds: Option<u64>,
    pub expires_in_seconds: Option<u64>,
}

impl LoginEvent {
    fn new(session_id: &str, provider_id: &str, kind: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            provider_id: provider_id.to_string(),
            kind: kind.to_string(),
            message: None,
            url: None,
            user_code: None,
            verification_uri: None,
            instructions: None,
            prompt_id: None,
            prompt_kind: None,
            placeholder: None,
            options: Vec::new(),
            interval_seconds: None,
            expires_in_seconds: None,
        }
    }
}

/// A live sign-in process.
struct LoginSession {
    child: Arc<Mutex<Option<Child>>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    cancelled: Arc<AtomicBool>,
}

/// Sign-in sessions, keyed by the id handed to the page.
#[derive(Default)]
pub struct PiLoginState {
    sessions: Mutex<HashMap<String, LoginSession>>,
}

impl PiLoginState {
    fn insert(&self, id: String, session: LoginSession) -> Result<(), String> {
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| "pi login: state lock poisoned".to_string())?;
        sessions.insert(id, session);
        Ok(())
    }

    fn take(&self, id: &str) -> Option<LoginSession> {
        self.sessions.lock().ok()?.remove(id)
    }

    /// Stop every running sign-in. Called on window close so a cancelled app
    /// does not leave a helper waiting on a browser that will never come back.
    pub fn cancel_all(&self) {
        let Ok(mut sessions) = self.sessions.lock() else {
            return;
        };
        for (_, session) in sessions.drain() {
            session.cancelled.store(true, Ordering::SeqCst);
            if let Ok(mut slot) = session.child.lock() {
                if let Some(child) = slot.as_mut() {
                    let _ = child.kill();
                }
            }
        }
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or_default()
}

/// The pi this install runs.
///
/// ADR 0009: the app carries its own runtime, so sign-in uses the bundled Node
/// and pi-ai module. Reading the catalogue's row instead would let an external
/// install on PATH become the sign-in path, and the credential would land in a
/// directory the bundled runtime never reads.
fn bundled_pi(
    host: &HostState,
) -> Result<std::sync::Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
    host.pi()
        .map_err(|error| format!("browser sign-in is unavailable because {error}"))
}

/// Write the helper next to the catalogue database and return its path.
///
/// Rewritten only when the bytes differ, so an unchanged app does not touch the
/// file on every login.
fn helper_path(state: &CatalogState) -> Result<PathBuf, String> {
    write_helper(state, HELPER_NAME, HELPER)
}

/// Same contract, for a second helper script.
fn write_helper(state: &CatalogState, name: &str, script: &str) -> Result<PathBuf, String> {
    let dir = state
        .database()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir).map_err(|error| format!("pi login: create {}: {error}", dir.display()))?;
    let path = dir.join(name);
    let unchanged = std::fs::read_to_string(&path)
        .map(|existing| existing == script)
        .unwrap_or(false);
    if !unchanged {
        std::fs::write(&path, script)
            .map_err(|error| format!("pi login: write {}: {error}", path.display()))?;
    }
    Ok(path)
}

fn emit(app: &AppHandle, event: &LoginEvent) {
    let _ = app.emit(PI_LOGIN_EVENT, event);
}

/// The prompt id of a method picker that offers pi's browser sign-in.
///
/// Anthropic, OpenAI Codex and the gateway providers all open with the same
/// question — browser, or a headless code/device flow — and all of them call the
/// browser answer `browser`. A desktop install always has a browser, and the
/// alternative exists for machines that do not, so the menu is answered here and
/// the click goes straight to the authorization page. Anything else is left for
/// the reader to choose.
fn browser_method(value: &Value) -> Option<&str> {
    if value.get("kind").and_then(Value::as_str) != Some("select") {
        return None;
    }
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?;
    let options = value.get("options").and_then(Value::as_array)?;
    let browser = options
        .iter()
        .any(|option| option.get("id").and_then(Value::as_str) == Some("browser"));
    browser.then_some(id)
}

/// Write one answer into the helper's stdin. `false` means the pipe is gone.
fn answer(stdin: &Arc<Mutex<Option<ChildStdin>>>, id: &str, value: &str) -> bool {
    let Ok(mut slot) = stdin.lock() else {
        return false;
    };
    let Some(handle) = slot.as_mut() else {
        return false;
    };
    let line = serde_json::json!({ "id": id, "value": value }).to_string();
    handle
        .write_all(format!("{line}\n").as_bytes())
        .and_then(|_| handle.flush())
        .is_ok()
}


/// Turn one helper message into the event the page understands.
fn notify_event(session_id: &str, provider_id: &str, value: &Value) -> Option<LoginEvent> {
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("info");
    let mut event = LoginEvent::new(session_id, provider_id, kind);
    let text = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    match kind {
        "auth_url" => {
            event.url = text("url");
            event.instructions = text("instructions");
        }
        "device_code" => {
            event.user_code = text("userCode");
            event.verification_uri = text("verificationUri");
            event.interval_seconds = value.get("intervalSeconds").and_then(Value::as_u64);
            event.expires_in_seconds = value.get("expiresInSeconds").and_then(Value::as_u64);
        }
        _ => {
            event.message = text("message");
        }
    }
    Some(event)
}

fn prompt_event(session_id: &str, provider_id: &str, value: &Value) -> LoginEvent {
    let mut event = LoginEvent::new(session_id, provider_id, "prompt");
    event.prompt_id = value.get("id").and_then(Value::as_str).map(str::to_string);
    event.prompt_kind = value
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_string);
    event.message = value
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string);
    event.placeholder = value
        .get("placeholder")
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(options) = value.get("options").and_then(Value::as_array) {
        for option in options {
            let Some(id) = option.get("id").and_then(Value::as_str) else {
                continue;
            };
            event.options.push(LoginOption {
                id: id.to_string(),
                label: option
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_string(),
                description: option
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            });
        }
    }
    event
}

/// The provider catalogue plus the credentials stored on this machine.
#[tauri::command]
pub async fn pi_providers(state: State<'_, CatalogState>) -> Result<ProviderSnapshot, String> {
    let home = state.home().to_path_buf();
    Ok(providers::snapshot(&home))
}

/// Save an API key (and any provider-scoped extras) for one provider.
#[tauri::command]
pub async fn pi_provider_set_key(
    state: State<'_, CatalogState>,
    provider_id: String,
    key: String,
    env: Option<Vec<ExtraValue>>,
) -> Result<ProviderSnapshot, String> {
    let pairs: Vec<(String, String)> = env
        .unwrap_or_default()
        .into_iter()
        .map(|item| (item.name, item.value))
        .collect();
    let home = state.home().to_path_buf();
    providers::set_key(&home, &provider_id, &key, &pairs).map_err(|error| error.to_wire())?;
    // A credential is what separates "未认证" from usable, so the runtime status
    // is refreshed in the same call: making the reader press 刷新 to see their
    // own key take effect was a gap worth closing.
    let _ = state.with_service(|service| {
        let _ = service.probe_runtime("pi");
        Ok(())
    });
    Ok(providers::snapshot(&home))
}

/// Forget the credential pi stored for one provider.
#[tauri::command]
pub async fn pi_provider_logout(
    state: State<'_, CatalogState>,
    provider_id: String,
) -> Result<ProviderSnapshot, String> {
    let home = state.home().to_path_buf();
    providers::logout(&home, &provider_id).map_err(|error| error.to_wire())?;
    let _ = state.with_service(|service| {
        let _ = service.probe_runtime("pi");
        Ok(())
    });
    Ok(providers::snapshot(&home))
}

/// Create a custom provider, or point a built-in one at another endpoint.
#[tauri::command]
pub async fn pi_provider_custom_save(
    state: State<'_, CatalogState>,
    draft: CustomProviderDraft,
) -> Result<ProviderSnapshot, String> {
    let home = state.home().to_path_buf();
    providers::save_custom_provider(&home, &draft).map_err(|error| error.to_wire())?;
    // The provider's models are new rows in the catalogue, so the model list is
    // re-read in the same call; otherwise the page would show an account whose
    // models never appear.
    let _ = state.with_service(|service| {
        let _ = service.probe_runtime("pi");
        let _ = service.sync_models("pi");
        Ok(())
    });
    Ok(providers::snapshot(&home))
}

/// What the limits editor submits for one model.
///
/// The window, the output budget and the reasoning ladder land in `models.json`;
/// the compaction budget lands in `settings.json`. One dialog, both files, so the
/// editor shows one answer about what the model will really run with.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelLimitsDraft {
    pub provider_id: String,
    pub model_id: String,
    #[serde(default)]
    pub context_window: Option<i64>,
    #[serde(default)]
    pub max_tokens: Option<i64>,
    /// `false` as well as "nothing said": the store only writes it when the
    /// model already declares something about reasoning.
    #[serde(default)]
    pub reasoning: bool,
    /// Ladder the model should offer, in pi's order.
    #[serde(default)]
    pub thinking_levels: Vec<String>,
    #[serde(default)]
    pub reserve_tokens: Option<i64>,
    #[serde(default)]
    pub keep_recent_tokens: Option<i64>,
}

/// Write what one model runs under: window, output budget, thinking ladder and
/// compaction budget.
///
/// pi reads all of it at start-up, from two files: the window, the budget and
/// the reasoning keys come from `models.json` overrides, while
/// `reserveTokens`/`keepRecentTokens` are `settings.json`'s
/// `compaction.modelOverrides["<provider>/<model>"]`. Its own auto-compaction
/// uses `contextWindow - reserve` and the page's gauge divides by the same
/// window, so a window declared far above the real route makes a context read
/// five percent full while the provider is about to cut the stream. Correcting
/// it here is the fix, not a cosmetic field.
#[tauri::command]
pub async fn pi_provider_model_limits(
    state: State<'_, CatalogState>,
    draft: ModelLimitsDraft,
) -> Result<ProviderSnapshot, String> {
    let home = state.home().to_path_buf();
    providers::set_model_limits(
        &home,
        &draft.provider_id,
        &draft.model_id,
        &providers::ModelLimits {
            context_window: draft.context_window,
            max_tokens: draft.max_tokens,
            reasoning: draft.reasoning,
            thinking_levels: draft.thinking_levels,
            reserve_tokens: draft.reserve_tokens,
            keep_recent_tokens: draft.keep_recent_tokens,
        },
    )
    .map_err(|error| error.to_wire())?;
    // The numbers are read by the runtime, not by this page: re-probe and
    // re-sync so the model list reflects what pi will now run.
    let _ = state.with_service(|service| {
        let _ = service.probe_runtime("pi");
        let _ = service.sync_models("pi");
        Ok(())
    });
    Ok(providers::snapshot(&home))
}

/// What the model-sync button sends: enough to ask, no more.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProbeDraft {
    pub base_url: String,
    #[serde(default)]
    pub api: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
}

/// Ask a provider for its model list, for the custom-provider form.
///
/// The draft is the form's state, not a saved provider: the reader may sync
/// before saving, and a failed sync must not write anything.
#[tauri::command]
pub async fn pi_provider_models_fetch(
    draft: ProviderProbeDraft,
) -> Result<anvil_catalog::runtime::verify::ModelProbeReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        anvil_catalog::runtime::verify::list_models(
            &draft.base_url,
            draft.api.as_deref().unwrap_or_default(),
            draft.api_key.as_deref(),
            Duration::from_secs(6),
        )
        .map_err(|error| error.to_wire())
    })
    .await
    .map_err(|error| format!("model list: the probe ended unexpectedly: {error}"))?
}

/// One model a provider's catalogue offers, as the sync dialog sees it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelOption {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    /// What the model runs under, when the source knows.
    ///
    /// A synced model without these two numbers is a model the reader still has
    /// to guess at, and pi's fallback (128k / 16k) is wrong for most routes.
    #[serde(default)]
    pub context_window: Option<i64>,
    #[serde(default)]
    pub max_tokens: Option<i64>,
    /// Reasoning levels the model's own catalogue entry supports, in pi's order.
    ///
    /// Empty when the source does not say — a custom gateway is asked over HTTP
    /// and lists ids only, so it never gets this. Borrowing pi's answer for the
    /// same id would offer `xhigh` on a route that rejects it.
    #[serde(default)]
    pub thinking_levels: Vec<String>,
}

/// What "sync models" found, and where it came from.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelList {
    pub provider_id: String,
    /// `catalogue` — pi's own list, read offline. `endpoint` — the provider was
    /// asked directly (a custom gateway, whose aliases only it knows).
    pub source: String,
    pub models: Vec<ProviderModelOption>,
}

/// What the model helper prints.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogueReply {
    #[serde(default)]
    models: Vec<CatalogueEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogueEntry {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    api: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    context_window: Option<i64>,
    #[serde(default)]
    max_tokens: Option<i64>,
    #[serde(default)]
    thinking_levels: Vec<String>,
}

/// List the models a provider offers.
///
/// A built-in provider's list lives in pi's code, not in `models.json`: without
/// this, connecting an account added nothing to the picker and the models page
/// had no way to ask. A custom provider is asked over HTTP instead, with the key
/// it stores — the secret stays on this side of the boundary.
#[tauri::command]
pub async fn pi_provider_models(
    host: State<'_, HostState>,
    state: State<'_, CatalogState>,
    provider_id: String,
) -> Result<ProviderModelList, String> {
    if providers::spec(&provider_id).is_some() {
        let bundle = bundled_pi(&host)?;
        if !bundle.pi_ai.is_file() {
            return Err(format!(
                "the bundled pi runtime is incomplete ({} is missing); reinstall Anvil",
                bundle.pi_ai.display()
            ));
        }
        let helper = write_helper(&state, MODEL_HELPER_NAME, MODEL_HELPER)?;
        let node = bundle.node.clone();
        let module = bundle.pi_ai.clone();
        let id = provider_id.clone();
        let models = tauri::async_runtime::spawn_blocking(move || {
            read_catalogue(&node, &helper, &module, &id)
        })
        .await
        .map_err(|error| format!("model catalogue: the helper ended unexpectedly: {error}"))??;
        // pi's catalogue is the default; a correction the reader saved in the
        // limits editor (`modelOverrides`) is what pi actually runs. Applying it
        // here is what makes a resync a refresh instead of a reset.
        let snapshot = providers::snapshot(state.home());
        let limits = snapshot
            .accounts
            .iter()
            .find(|account| account.id == provider_id)
            .map(|account| account.model_limits.as_slice())
            .unwrap_or_default();
        let models: Vec<ProviderModelOption> = models
            .into_iter()
            .map(|mut model| {
                if let Some(limit) = limits.iter().find(|limit| limit.id == model.id)
                    && (limit.overridden || !limit.thinking_levels.is_empty())
                {
                    model.context_window = limit.context_window.or(model.context_window);
                    model.max_tokens = limit.max_tokens.or(model.max_tokens);
                    if !limit.thinking_levels.is_empty() {
                        model.thinking_levels = limit.thinking_levels.clone();
                    }
                }
                model
            })
            .collect();
        return Ok(ProviderModelList {
            provider_id,
            source: "catalogue".to_string(),
            models,
        });
    }

    let target = providers::custom_target(state.home(), &provider_id).ok_or_else(|| {
        format!("pi does not ship a provider called {provider_id:?}, and models.json has no entry for it")
    })?;
    let api = target.api.clone();
    let endpoint = target.base_url.clone();
    let report = tauri::async_runtime::spawn_blocking(move || {
        anvil_catalog::runtime::verify::list_models(
            &target.base_url,
            &target.api,
            target.api_key.as_deref(),
            Duration::from_secs(6),
        )
    })
    .await
    .map_err(|error| format!("model list: the probe ended unexpectedly: {error}"))?
    .map_err(|error| error.to_wire())?;

    // A gateway rarely says what its windows are. pi ships curated numbers for
    // the public ids, so an id it knows borrows them instead of arriving bare.
    let mut borrowed: Option<std::collections::HashMap<String, ProviderModelOption>> = None;
    if report
        .models
        .iter()
        .any(|id| !report.limits.contains_key(id))
        && let Ok(bundle) = bundled_pi(&host)
        && bundle.pi_ai.is_file()
        && let Ok(helper) = write_helper(&state, MODEL_HELPER_NAME, MODEL_HELPER)
    {
        let node = bundle.node.clone();
        let module = bundle.pi_ai.clone();
        borrowed = tauri::async_runtime::spawn_blocking(move || {
            read_catalogue_index(&node, &helper, &module)
        })
        .await
        .ok()
        .flatten();
    }

    Ok(ProviderModelList {
        provider_id,
        source: "endpoint".to_string(),
        models: report
            .models
            .into_iter()
            .map(|id| {
                let advertised = report.limits.get(&id).cloned().unwrap_or_default();
                let known = borrowed.as_ref().and_then(|index| index.get(&id));
                // A gateway that publishes its ladder is authoritative for its
                // own route, so a resync can finally carry the levels that were
                // missing from the old catalog row. `false` is explicit and
                // narrows to `off`; silence stays empty (unknown) so a resync
                // does not erase a ladder the reader had configured.
                let thinking_levels = if advertised.reasoning == Some(false) {
                    vec!["off".to_string()]
                } else {
                    advertised.thinking_levels.clone()
                };
                ProviderModelOption {
                    context_window: advertised
                        .context_window
                        .or_else(|| known.and_then(|row| row.context_window)),
                    max_tokens: advertised
                        .max_tokens
                        .or_else(|| known.and_then(|row| row.max_tokens)),
                    // pi's curated ladder describes pi's own route, and a
                    // gateway answering under the same id need not accept it;
                    // only what the gateway itself advertises is used here.
                    thinking_levels,
                    name: known
                        .map(|row| row.name.clone())
                        .unwrap_or_else(|| id.clone()),
                    id,
                    protocol: Some(api.clone()),
                    endpoint: Some(endpoint.clone()),
                }
            })
            .collect(),
    })
}

/// Add the models the reader picked to the catalog.
///
/// A built-in provider's models go into the catalog, which is the only place a
/// row can live when pi already knows the model. A custom provider is listed
/// through `models.json`, so its new ids are appended there and the runtime
/// re-read.
#[tauri::command]
pub async fn pi_provider_models_import(
    state: State<'_, CatalogState>,
    provider_id: String,
    models: Vec<ProviderModelOption>,
) -> Result<anvil_catalog::model::CatalogSnapshot, String> {
    if providers::spec(&provider_id).is_some() {
        return state.with_service(|service| {
            let rows: Vec<anvil_catalog::store::ProviderModel<'_>> = models
                .iter()
                .map(|model| anvil_catalog::store::ProviderModel {
                    model_id: &model.id,
                    display_name: if model.name.trim().is_empty() {
                        &model.id
                    } else {
                        &model.name
                    },
                    protocol: model.protocol.as_deref(),
                    endpoint: model.endpoint.as_deref(),
                    thinking_levels: &model.thinking_levels,
                    // The catalogue's own numbers, so the row the picker offers
                    // is the row pi will run: without them the chat gauge falls
                    // back to 128k for every synced model.
                    context_window: model.context_window,
                    max_tokens: model.max_tokens,
                })
                .collect();
            service
                .import_provider_models("pi", &rows)
                .map_err(|error| error.to_wire())?;
            service.snapshot().map_err(|error| error.to_wire())
        });
    }

    let rows: Vec<providers::CustomModel> = models
        .iter()
        .map(|model| providers::CustomModel {
            id: model.id.trim().to_string(),
            name: Some(model.name.clone()),
            context_window: model.context_window,
            max_tokens: model.max_tokens,
            thinking_levels: model.thinking_levels.clone(),
        })
        .filter(|row| !row.id.is_empty())
        .collect();
    if providers::custom_target(state.home(), &provider_id).is_none() {
        return Err(format!("models.json has no provider called {provider_id:?}"));
    }
    let home = state.home().to_path_buf();
    providers::add_custom_provider_models(&home, &provider_id, &rows)
        .map_err(|error| error.to_wire())?;
    state.with_service(|service| {
        // Local read: the models are on disk now, and a sync that probes would
        // turn "add these" into a multi-second wait on the gateway.
        let _ = service.sync_models_local("pi");
        service.snapshot().map_err(|error| error.to_wire())
    })
}

/// Run the catalogue helper and parse its one line of JSON.
fn read_catalogue(
    node: &Path,
    helper: &Path,
    module: &Path,
    provider_id: &str,
) -> Result<Vec<ProviderModelOption>, String> {
    run_catalogue(node, helper, module, &["--provider", provider_id])
}

/// Every model pi ships with, across all providers, for looking up ids a custom
/// gateway answered with.
///
/// A gateway that reports nothing about its windows still serves models pi knows
/// by name (`gpt-5`, `claude-sonnet-4-5`), and borrowing the curated numbers is
/// better than leaving them out — but a lookup that fails is not a failed sync.
fn read_catalogue_index(
    node: &Path,
    helper: &Path,
    module: &Path,
) -> Option<std::collections::HashMap<String, ProviderModelOption>> {
    let rows = run_catalogue(node, helper, module, &["--all"]).ok()?;
    Some(rows.into_iter().map(|row| (row.id.clone(), row)).collect())
}

fn run_catalogue(
    node: &Path,
    helper: &Path,
    module: &Path,
    args: &[&str],
) -> Result<Vec<ProviderModelOption>, String> {
    let mut command = Command::new(node);
    command.arg(helper).arg("--module").arg(module);
    for arg in args {
        command.arg(arg);
    }
    command.env_remove("NODE_OPTIONS");
    let output = anvil_catalog::runtime::process::run_prepared(
        command,
        "pi model catalogue",
        Duration::from_secs(20),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    if !output.success() {
        let detail = output.stderr.trim();
        return Err(if detail.is_empty() {
            "pi could not list its models".to_string()
        } else {
            detail.to_string()
        });
    }
    let reply: CatalogueReply = serde_json::from_str(output.stdout.trim())
        .map_err(|error| format!("model catalogue: unreadable reply: {error}"))?;
    Ok(reply
        .models
        .into_iter()
        .map(|entry| ProviderModelOption {
            name: if entry.name.trim().is_empty() {
                entry.id.clone()
            } else {
                entry.name
            },
            protocol: Some(entry.api).filter(|value| !value.is_empty()),
            endpoint: Some(entry.base_url).filter(|value| !value.is_empty()),
            context_window: entry.context_window,
            max_tokens: entry.max_tokens,
            thinking_levels: entry.thinking_levels,
            id: entry.id,
        })
        .collect())
}

/// Remove a custom provider from `models.json`.
#[tauri::command]
pub async fn pi_provider_custom_remove(
    state: State<'_, CatalogState>,
    provider_id: String,
) -> Result<ProviderSnapshot, String> {
    let home = state.home().to_path_buf();
    providers::remove_custom_provider(&home, &provider_id).map_err(|error| error.to_wire())?;
    let _ = state.with_service(|service| {
        let _ = service.sync_models("pi");
        Ok(())
    });
    Ok(providers::snapshot(&home))
}

/// Start a browser sign-in. Returns the session id the events carry.
///
/// The call returns as soon as the helper is running: the flow's next step is a
/// browser visit that can take a minute, and the page follows it through
/// [`PI_LOGIN_EVENT`] rather than a command that blocks that long.
#[tauri::command]
pub async fn pi_provider_login(
    app: AppHandle,
    host: State<'_, HostState>,
    state: State<'_, CatalogState>,
    logins: State<'_, PiLoginState>,
    provider_id: String,
) -> Result<String, String> {
    let spec = providers::spec(&provider_id)
        .ok_or_else(|| format!("pi does not ship a provider called {provider_id:?}"))?;
    if spec.oauth_label.is_none() {
        return Err(format!(
            "{} has no browser sign-in; save an API key instead",
            spec.name
        ));
    }
    let bundle = bundled_pi(&host)?;
    let module = bundle.pi_ai.clone();
    if !module.is_file() {
        return Err(format!(
            "the bundled pi runtime is incomplete ({} is missing); reinstall Anvil",
            module.display()
        ));
    }
    let node = bundle.node.clone();
    let helper = helper_path(&state)?;
    // ChatGPT's sign-in requires `urn:uuid:<device id>` for this installation;
    // without it pi throws before it can even build the authorization URL.
    let device_id = anvil_catalog::runtime::bundled::ensure_device_id(&bundle)?;

    let mut command = Command::new(&node);
    command
        .arg(&helper)
        .arg("--module")
        .arg(&module)
        .arg("--provider")
        .arg(&provider_id)
        .arg("--device-id")
        .arg(&device_id)
        .arg("--agent-name")
        .arg("Anvil")
        .env("NO_COLOR", "1")
        // The helper writes nothing, but it imports pi-ai, which resolves its
        // package from the module path it is given; `PI_CODING_AGENT_DIR` keeps
        // any incidental pi read on the Anvil data root.
        .env("PI_CODING_AGENT_DIR", &bundle.agent_dir)
        .env_remove("NODE_PATH")
        .env_remove("NODE_OPTIONS");
    // A GUI process has no console; keep the helper from waiting on one — and
    // keep the reader from seeing a black node window cover the app while the
    // page says it is still starting.
    hide_console(&mut command);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("pi login: start {}: {error}", node.display()))?;

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let session_id = format!("{}-{}", now_millis(), provider_id);
    let child_slot = Arc::new(Mutex::new(Some(child)));
    let stdin_slot = Arc::new(Mutex::new(stdin));
    let cancelled = Arc::new(AtomicBool::new(false));

    logins.insert(
        session_id.clone(),
        LoginSession {
            child: Arc::clone(&child_slot),
            stdin: Arc::clone(&stdin_slot),
            cancelled: Arc::clone(&cancelled),
        },
    )?;

    let home = state.home().to_path_buf();
    let app_for_out = app.clone();
    let app_for_err = app.clone();
    let session_for_out = session_id.clone();
    let provider_for_out = provider_id.clone();
    let session_for_err = session_id.clone();
    let provider_for_err = provider_id.clone();
    let cancelled_for_out = Arc::clone(&cancelled);

    // stderr is the helper's own complaints (a module that would not import, a
    // flow that threw before it could notify). Surfaced as `info` so the page
    // has something to show instead of a spinner that never stops.
    if let Some(stream) = stderr {
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let mut event = LoginEvent::new(&session_for_err, &provider_for_err, "info");
                event.message = Some(line.to_string());
                emit(&app_for_err, &event);
            }
        });
    }

    if let Some(stream) = stdout {
        let stdin_for_out = Arc::clone(&stdin_slot);
        std::thread::spawn(move || {
            let mut credential: Option<Value> = None;
            let mut failure: Option<String> = None;
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_str::<Value>(line) else {
                    let mut event =
                        LoginEvent::new(&session_for_out, &provider_for_out, "info");
                    event.message = Some(line.to_string());
                    emit(&app_for_out, &event);
                    continue;
                };
                match value.get("type").and_then(Value::as_str) {
                    Some("credential") => {
                        credential = value.get("value").cloned();
                    }
                    Some("error") => {
                        failure = Some(
                            value
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("sign-in failed")
                                .to_string(),
                        );
                    }
                    Some("prompt") => {
                        // Method pickers default to the browser; answering here
                        // is what turns "sign in" into a browser visit instead
                        // of a menu the reader has to decode first.
                        if let Some(id) = browser_method(&value) {
                            if answer(&stdin_for_out, id, "browser") {
                                continue;
                            }
                        }
                        emit(
                            &app_for_out,
                            &prompt_event(&session_for_out, &provider_for_out, &value),
                        );
                    }
                    Some("notify") => {
                        if let Some(payload) = value.get("event") {
                            if let Some(event) =
                                notify_event(&session_for_out, &provider_for_out, payload)
                            {
                                emit(&app_for_out, &event);
                            }
                        }
                    }
                    _ => {}
                }
            }

            if cancelled_for_out.load(Ordering::SeqCst) {
                return;
            }
            let mut event = LoginEvent::new(&session_for_out, &provider_for_out, "done");
            match credential {
                Some(credential) => {
                    if let Err(error) = providers::store_credential(
                        &home,
                        &provider_for_out,
                        credential,
                    ) {
                        event.kind = "error".to_string();
                        event.message = Some(error.to_wire());
                    }
                }
                None => {
                    event.kind = "error".to_string();
                    event.message = Some(
                        failure.unwrap_or_else(|| {
                            "the sign-in ended without a credential".to_string()
                        }),
                    );
                }
            }
            emit(&app_for_out, &event);
        });
    }

    // A flow that never finishes must not keep a session (and its Node process)
    // for ever. Five minutes is comfortably past every provider's own expiry.
    let app_for_timer = app.clone();
    let session_for_timer = session_id.clone();
    let provider_for_timer = provider_id.clone();
    let child_for_timer = Arc::clone(&child_slot);
    let cancelled_for_timer = Arc::clone(&cancelled);
    std::thread::spawn(move || {
        std::thread::sleep(LOGIN_TIMEOUT);
        if cancelled_for_timer.load(Ordering::SeqCst) {
            return;
        }
        let still_running = child_for_timer
            .lock()
            .ok()
            .and_then(|mut slot| {
                slot.as_mut().and_then(|child| {
                    matches!(child.try_wait(), Ok(None)).then_some(())
                })
            })
            .is_some();
        if !still_running {
            return;
        }
        if let Ok(mut slot) = child_for_timer.lock() {
            if let Some(child) = slot.as_mut() {
                let _ = child.kill();
            }
        }
        let mut event = LoginEvent::new(&session_for_timer, &provider_for_timer, "error");
        event.message = Some("sign-in timed out; start it again".to_string());
        emit(&app_for_timer, &event);
    });

    Ok(session_id)
}

/// Answer the prompt a running sign-in is waiting on.
///
/// A `secret` answer is the API key of a provider that authenticates that way
/// (Bedrock, Cloudflare); a `manual_code` answer is the redirect URL a browser
/// on another machine produced.
#[tauri::command]
pub async fn pi_provider_login_submit(
    logins: State<'_, PiLoginState>,
    session_id: String,
    prompt_id: String,
    value: String,
) -> Result<(), String> {
    let sessions = logins
        .sessions
        .lock()
        .map_err(|_| "pi login: state lock poisoned".to_string())?;
    let session = sessions
        .get(&session_id)
        .ok_or_else(|| "that sign-in is no longer running".to_string())?;
    let mut slot = session
        .stdin
        .lock()
        .map_err(|_| "pi login: stdin lock poisoned".to_string())?;
    let stdin = slot
        .as_mut()
        .ok_or_else(|| "that sign-in already closed its input".to_string())?;
    let line = serde_json::json!({ "id": prompt_id, "value": value }).to_string();
    stdin
        .write_all(format!("{line}\n").as_bytes())
        .and_then(|_| stdin.flush())
        .map_err(|error| format!("pi login: answer: {error}"))
}

/// Stop a running sign-in.
#[tauri::command]
pub async fn pi_provider_login_cancel(
    logins: State<'_, PiLoginState>,
    session_id: String,
) -> Result<(), String> {
    if let Some(session) = logins.take(&session_id) {
        session.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut slot) = session.child.lock() {
            if let Some(child) = slot.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_is_compiled_in_and_looks_like_the_protocol_it_speaks() {
        assert!(HELPER.contains("builtinProviders"), "helper loads pi's catalogue");
        assert!(HELPER.contains("--provider"), "helper takes a provider id");
        assert!(
            HELPER.contains("--device-id"),
            "helper takes the installation's device id (ChatGPT refuses without one)"
        );
        assert!(
            HELPER.contains("getDeviceId"),
            "the device id must reach pi's login options"
        );
        assert!(
            HELPER.contains("type: 'credential'"),
            "the credential leaves the helper on stdout"
        );
    }

    /// Exactly one place may write the credential store, and it is this crate.
    ///
    /// This used to be `!HELPER.contains("auth.json")`, which failed the moment
    /// the script's header comment *named* the file it deliberately does not
    /// touch: the check was about a word, not about behaviour. What the helper
    /// may reach for is the invariant, so it is read off its imports — no file
    /// system, no other modules, nothing but stdio and URL parsing.
    #[test]
    fn the_helper_cannot_touch_the_credential_store_itself() {
        let imported: Vec<&str> = HELPER
            .split("from 'node:")
            .skip(1)
            .filter_map(|rest| rest.split('\'').next())
            .collect();
        assert!(!imported.is_empty(), "the helper imports pi's modules");
        for module in imported {
            assert!(
                module == "readline" || module == "url",
                "the helper talks over stdio only; it must not import node:{module}"
            );
        }
        for writer in ["writeFile", "appendFile", "createWriteStream", "mkdtemp"] {
            assert!(
                !HELPER.contains(writer),
                "the helper must not write files itself ({writer})"
            );
        }
    }

    /// The helper is run for real, against a stand-in provider bundle.
    ///
    /// `thinkingLevels` is what the composer's effort menu is built from, and
    /// the rule behind it (a model's own `reasoning` / `thinkingLevelMap`) is
    /// duplicated from pi's core: a check that only read the source text would
    /// stay green while emitting a ladder pi never offers.
    #[test]
    fn the_helper_reports_the_levels_each_model_accepts() {
        let node = anvil_catalog::runtime::process::preferred_node()
            .expect("these tests need Node; the product itself ships one");
        let dir = std::env::temp_dir().join(format!("anvil-pi-models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let module = dir.join("providers.mjs");
        std::fs::write(
            &module,
            r#"export function builtinProviders() {
  return [{
    id: 'demo',
    getModels() {
      return [
        { id: 'plain', name: 'Plain' },
        { id: 'thinker', name: 'Thinker', reasoning: true },
        { id: 'narrowed', name: 'Narrowed', reasoning: true, thinkingLevelMap: { high: null, max: 'max_tokens_64k' } },
        { id: 'everything', name: 'Everything', reasoning: true, thinkingLevelMap: { xhigh: 'x', max: 'y' } },
      ]
    },
  }]
}
"#,
        )
        .expect("write module");
        let helper = dir.join("pi-models.mjs");
        std::fs::write(&helper, MODEL_HELPER).expect("write helper");

        let models = run_catalogue(node, &helper, &module, &["--provider", "demo"])
            .expect("the helper answers");
        let levels = |id: &str| {
            models
                .iter()
                .find(|model| model.id == id)
                .unwrap_or_else(|| panic!("{id} is missing from the reply"))
                .thinking_levels
                .clone()
        };
        assert_eq!(levels("plain"), ["off"]);
        assert_eq!(
            levels("thinker"),
            ["off", "minimal", "low", "medium", "high"],
            "xhigh and max are opt-in"
        );
        assert_eq!(levels("narrowed"), ["off", "minimal", "low", "medium", "max"]);
        assert_eq!(
            levels("everything"),
            ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_login_event_carries_the_fields_the_page_needs() {
        let device = serde_json::json!({
            "type": "device_code",
            "userCode": "ABCD-1234",
            "verificationUri": "https://github.com/login/device",
            "intervalSeconds": 5,
            "expiresInSeconds": 900
        });
        let event = notify_event("s1", "github-copilot", &device).expect("event");
        assert_eq!(event.kind, "device_code");
        assert_eq!(event.user_code.as_deref(), Some("ABCD-1234"));
        assert_eq!(
            event.verification_uri.as_deref(),
            Some("https://github.com/login/device")
        );
        assert_eq!(event.interval_seconds, Some(5));

        let url = serde_json::json!({
            "type": "auth_url",
            "url": "https://auth.example.com/authorize?x=1",
            "instructions": "Approve in the browser"
        });
        let event = notify_event("s1", "anthropic", &url).expect("event");
        assert_eq!(event.kind, "auth_url");
        assert_eq!(
            event.url.as_deref(),
            Some("https://auth.example.com/authorize?x=1")
        );
        assert_eq!(event.instructions.as_deref(), Some("Approve in the browser"));
    }

    #[test]
    fn a_select_prompt_keeps_its_options() {
        let prompt = serde_json::json!({
            "type": "prompt",
            "id": "3",
            "kind": "select",
            "message": "Select Amazon Bedrock authentication method:",
            "options": [
                { "id": "bearer", "label": "Bearer token", "description": "Bedrock token" },
                { "id": "profile", "label": "AWS profile" }
            ]
        });
        let event = prompt_event("s1", "amazon-bedrock", &prompt);
        assert_eq!(event.kind, "prompt");
        assert_eq!(event.prompt_id.as_deref(), Some("3"));
        assert_eq!(event.prompt_kind.as_deref(), Some("select"));
        assert_eq!(event.options.len(), 2);
        assert_eq!(event.options[0].id, "bearer");
        assert_eq!(event.options[1].description, None);
    }

}
