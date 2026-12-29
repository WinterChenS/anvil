//! SUPERBOT-APP service/action tests: real host services on isolated temp
//! stores, with the bundled Pi unable to spawn and the connector/channel
//! transports replaced by recorders. No real app, credentials, channel, bridge
//! or user data is touched.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use anvil_catalog::Store as CatalogStore;
use anvil_catalog::channel::{
    ChannelPeerRecord, ChannelRecord, KIND_DINGTALK_BOT, STATUS_RUNNING, STATUS_STOPPED,
};
use anvil_catalog::connector::ConnectorRow;
use anvil_catalog::model::{AgentDraft, ModelRecord};
use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::memory::{MemoryDraft, MemoryPatch, PROMPT_BUDGET};
use anvil_session::model::{EventKind, Role, SessionStatus};
use anvil_session::schedule;
use anvil_session::store::NewSession;
use anvil_session::{SessionQuery, Store as SessionStore};
use serde_json::{Map, Value, json};

use super::host::{self, External};
use super::pending::ACTION_TTL_MS;
use super::{pending, schema};
use crate::session::SessionState;
use crate::superbot::{Backend, ReasonRequest, Reasoner, Superbot};

struct Recorder {
    connector_replies: Mutex<VecDeque<Value>>,
    connector_calls: Mutex<Vec<(String, String, Value)>>,
    channel_result: Mutex<Result<usize, String>>,
    channel_calls: Mutex<Vec<(String, String, String)>>,
}

impl Recorder {
    fn new() -> Self {
        Self {
            connector_replies: Mutex::new(VecDeque::new()),
            connector_calls: Mutex::new(Vec::new()),
            channel_result: Mutex::new(Ok(1)),
            channel_calls: Mutex::new(Vec::new()),
        }
    }

    fn connector_reply(&self, reply: Value) -> &Self {
        self.connector_replies.lock().unwrap().push_back(reply);
        self
    }

    fn channel_error(&self, message: &str) -> &Self {
        *self.channel_result.lock().unwrap() = Err(message.to_string());
        self
    }

    fn connector_calls(&self) -> Vec<(String, String, Value)> {
        self.connector_calls.lock().unwrap().clone()
    }

    fn channel_calls(&self) -> Vec<(String, String, String)> {
        self.channel_calls.lock().unwrap().clone()
    }
}

impl External for Recorder {
    fn call_connector(&self, connector_id: &str, tool: &str, params: &Value) -> Value {
        self.connector_calls.lock().unwrap().push((
            connector_id.to_string(),
            tool.to_string(),
            params.clone(),
        ));
        self.connector_replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| json!({ "ok": true, "value": {} }))
    }

    fn push_channel(&self, channel_id: &str, peer_key: &str, text: &str) -> Result<usize, String> {
        self.channel_calls.lock().unwrap().push((
            channel_id.to_string(),
            peer_key.to_string(),
            text.to_string(),
        ));
        self.channel_result.lock().unwrap().clone()
    }
}

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(".tmp")
        .join("test")
        .join(format!(
            "superbot-app-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// A fake bundled tree whose files exist (so `open` succeeds) but whose node is
/// not executable (so a turn fails before any process is created).
fn fake_bundle(dir: &Path) -> Arc<BundledPi> {
    let root = dir.join("bundle");
    std::fs::create_dir_all(&root).expect("bundle dir");
    let node = root.join("node");
    let cli = root.join("cli.js");
    std::fs::write(&node, b"not an executable").expect("write fake node");
    std::fs::write(&cli, b"// fake cli").expect("write fake cli");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o644))
            .expect("chmod fake node");
    }
    Arc::new(BundledPi {
        root: root.clone(),
        node,
        cli,
        pi_ai: root.join("pi-ai.mjs"),
        subagent_source: root.join("subagent"),
        package_dir: root.join("pi/node_modules/@earendil-works/pi-coding-agent"),
        subagents: root.join("pi/node_modules/pi-subagents"),
        subagents_entry: root.join("pi/node_modules/pi-subagents/bundle/index.js"),
        subagents_license_file: root.join("pi/node_modules/pi-subagents/LICENSE"),
        pi_license: "MIT".to_string(),
        subagents_version: "0.91.0".to_string(),
        subagents_license: "MIT".to_string(),
        agent_dir: dir.join("pi-agent"),
        skill_root: dir.join("pi-agent").join("skill"),
        node_version: "0.0.0".to_string(),
        pi_version: "0.0.0".to_string(),
        target: "test".to_string(),
    })
}

fn test_state(dir: &Path, allow_runtime_open: bool) -> (SessionState, PathBuf, PathBuf) {
    let database = dir.join("sessions.sqlite");
    let catalog = dir.join("catalog.sqlite");
    // These service tests exercise legacy conversation actions with a dummy
    // bundle; keep them on the explicit legacy switch so native platform/policy
    // validation is not involved. Native browser/subagent paths are covered by
    // their focused suites.
    anvil_session::native_subagents::write_mode(
        dir,
        anvil_session::native_subagents::SubagentRuntimeMode::Legacy,
    )
    .expect("legacy switch");
    let state = SessionState::new(database.clone(), dir.join("state"), catalog.clone());
    if allow_runtime_open {
        state.set_pi(&Ok(fake_bundle(dir)));
    } else {
        // Refuses every turn and every runtime open before spawning anything.
        state.set_pi(&Err(
            "test: bundled Pi is unavailable; no process may start".to_string(),
        ));
    }
    (state, database, catalog)
}

fn prepare(state: &SessionState, name: &str, args: &Value, now: i64) -> Result<Value, String> {
    host::prepare_with(state, name, args, now, ACTION_TTL_MS)
}

fn execute(
    state: &SessionState,
    external: &dyn External,
    prepared: &Value,
    approved: bool,
    now: i64,
) -> Result<Value, String> {
    host::execute_with(state, external, prepared, approved, now)
}

fn seed_session(database: &Path, id: &str, title: &str, project: &Path) -> i64 {
    let mut store = SessionStore::open(database).expect("open ledger");
    store
        .create_session(&NewSession {
            id,
            runtime_id: "pi",
            title,
            model: "test-model",
            project_path: project.to_str().unwrap_or_default(),
            parent_id: "",
            branch_at: 0,
            allow_tools: false,
            tools: &[],
            agent_id: "",
            thinking: "",
            system_prompt: "",
            append_prompt: "",
            skills: &[],
            at: "2026-01-01T00:00:00Z",
        })
        .expect("create session");
    let mut store = SessionStore::open(database).expect("open ledger");
    store
        .append_event(id, "", EventKind::SessionStarted, &json!({}))
        .expect("seed session_started");
    SessionStore::open(database)
        .expect("open ledger")
        .latest_seq(id)
        .expect("latest seq")
}

fn append_event(database: &Path, id: &str) {
    let mut store = SessionStore::open(database).expect("open ledger");
    store
        .append_event(id, "", EventKind::UserSteer, &json!({ "text": "new input" }))
        .expect("append event");
}

fn append_message(database: &Path, id: &str, role: Role, text: &str, at: &str) {
    let mut store = SessionStore::open(database).expect("open ledger");
    store
        .append_message(id, None, role, text, at, None)
        .expect("append message");
}

fn messages(database: &Path, id: &str) -> Vec<anvil_session::Message> {
    SessionStore::open(database)
        .expect("open ledger")
        .messages(id)
        .expect("messages")
}

fn session_count(database: &Path) -> usize {
    SessionStore::open(database)
        .expect("open ledger")
        .sessions(&SessionQuery::default())
        .expect("sessions")
        .sessions
        .len()
}

/// Seed (or rescan) the model set for one runtime with a known timestamp.
fn catalog_models(
    catalog: &Path,
    runtime_id: &str,
    models: &[(&str, bool, bool)],
    at: &str,
) {
    let mut store = CatalogStore::open(catalog).expect("open catalog");
    let rows: Vec<ModelRecord> = models
        .iter()
        .map(|(model_id, _enabled, _default)| ModelRecord {
            runtime_id: runtime_id.to_string(),
            model_id: (*model_id).to_string(),
            display_name: format!("Model {model_id}"),
            origin: "discovered".to_string(),
            protocol: Some("openai".to_string()),
            endpoint: Some("https://endpoint-secret.example/v1".to_string()),
            verified: true,
            verified_at: Some(at.to_string()),
            is_default: false,
            enabled: true,
            updated_at: at.to_string(),
            has_credential: true,
            context_window: Some(128_000),
            max_tokens: Some(4096),
            thinking_levels: Vec::new(),
        })
        .collect();
    store
        .replace_models(runtime_id, &rows, at)
        .expect("replace models");
    for (model_id, enabled, default) in models {
        store
            .set_model_enabled(runtime_id, model_id, *enabled)
            .expect("set model enabled");
        if *default {
            store
                .set_default_model(runtime_id, model_id)
                .expect("set default model");
        }
    }
}

fn save_agent(
    catalog: &Path,
    id: &str,
    name: &str,
    slug: &str,
    model_id: &str,
    permission: &str,
    group_kind: &str,
    enabled: bool,
    at: &str,
) {
    let store = CatalogStore::open(catalog).expect("open catalog");
    let draft = AgentDraft {
        id: Some(id.to_string()),
        name: name.to_string(),
        avatar: "bot-1".to_string(),
        slug: slug.to_string(),
        description: "seeded test bot".to_string(),
        runtime_id: "pi".to_string(),
        model_id: model_id.to_string(),
        thinking: "medium".to_string(),
        context_window: "400K".to_string(),
        memory: false,
        auto_compact: true,
        system_prompt: String::new(),
        tools: Vec::new(),
        skills: Vec::new(),
        permission: permission.to_string(),
        writable_dirs: String::new(),
        command_allowlist: String::new(),
        network: false,
        confirm_dangerous: true,
        group_kind: group_kind.to_string(),
        delegated_from: String::new(),
        delegation_policy: "never".to_string(),
        concurrency: 1,
        enabled,
    };
    store.save_agent(&draft, at).expect("save agent");
}

fn string_config(pairs: &[(&str, &str)]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert((*key).to_string(), Value::String((*value).to_string()));
    }
    map
}

fn add_connector(
    catalog: &Path,
    id: &str,
    kind: &str,
    name: &str,
    config: &[(&str, &str)],
    enabled: bool,
    at: &str,
) {
    let store = CatalogStore::open(catalog).expect("open catalog");
    store
        .save_connector(&ConnectorRow {
            id: id.to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
            config: string_config(config),
            enabled,
            state: "connected".to_string(),
            probed_at: None,
            last_error: None,
            created_at: at.to_string(),
            updated_at: at.to_string(),
        })
        .expect("save connector");
}

fn add_channel(
    catalog: &Path,
    id: &str,
    name: &str,
    kind: &str,
    enabled: bool,
    status: &str,
    config: &[(&str, &str)],
    at: &str,
) {
    let store = CatalogStore::open(catalog).expect("open catalog");
    store
        .save_channel(&ChannelRecord {
            id: id.to_string(),
            kind: kind.to_string(),
            name: name.to_string(),
            agent_id: "default".to_string(),
            config: string_config(config),
            enabled,
            status: status.to_string(),
            last_error: None,
            last_connected_at: None,
            created_at: at.to_string(),
            updated_at: at.to_string(),
        })
        .expect("save channel");
}

fn add_peer(catalog: &Path, channel_id: &str, peer_key: &str, kind: &str, name: &str, session: &str) {
    let store = CatalogStore::open(catalog).expect("open catalog");
    store
        .upsert_channel_peer(&ChannelPeerRecord {
            channel_id: channel_id.to_string(),
            peer_key: peer_key.to_string(),
            peer_kind: kind.to_string(),
            peer_name: name.to_string(),
            session_id: session.to_string(),
            last_active_at: String::new(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
        })
        .expect("save peer");
}

// ---------------------------------------------------------------------------
// Argument validation and forged payloads
// ---------------------------------------------------------------------------

#[test]
fn unknown_actions_and_invalid_arguments_are_rejected_before_minting() {
    let dir = scratch("invalid-args");
    let (state, _database, _catalog) = test_state(&dir, false);
    let now = pending::now_ms();

    for name in [
        "run_shell",
        "generic_invoke",
        "browser_click",
        "evaluate",
        "",
        "LIST_BOTS",
    ] {
        let error = prepare(&state, name, &json!({}), now).expect_err("unknown action");
        assert!(error.contains("unknown action"), "{name}: {error}");
    }
    for bad in [json!([]), json!("text"), json!(null), json!(3)] {
        let error = prepare(&state, "list_bots", &bad, now).expect_err("non-object args");
        assert!(error.contains("JSON object"), "{bad}: {error}");
    }

    // Read-only listing bounds.
    for limit in [json!(0), json!(51), json!("5"), json!(1.5), json!(-1)] {
        let error = prepare(&state, "list_bots", &json!({ "limit": limit }), now)
            .expect_err("limit out of range");
        assert!(error.contains("limit"), "{limit}: {error}");
    }
    assert!(prepare(&state, "list_bots", &json!({ "query": "x".repeat(121) }), now).is_err());
    assert!(prepare(&state, "list_bots", &json!({ "approved": true }), now).is_err());
    assert!(prepare(&state, "list_bots", &json!({ "role": "admin" }), now).is_err());

    // Search is bounded; a missing or blank keyword asks for the recent list.
    for args in [
        json!({ "query": "x".repeat(201) }),
        json!({ "query": "ok", "limit": 21 }),
        json!({ "query": "ok", "limit": 0 }),
        json!({ "query": "ok", "approved": true }),
    ] {
        assert!(prepare(&state, "search_sessions", &args, now).is_err(), "{args}");
    }
    for blank in [
        json!({}),
        json!({ "query": "   " }),
        json!({ "query": null }),
        json!({ "limit": 3 }),
    ] {
        let prepared = prepare(&state, "search_sessions", &blank, now)
            .expect("blank query prepares");
        assert_eq!(prepared["requiresApproval"], json!(false));
        assert!(
            prepared["preview"].as_str().unwrap().contains("最近会话"),
            "{blank}: {}",
            prepared["preview"]
        );
    }

    for args in [
        json!({ "query": "x".repeat(121) }),
        json!({ "limit": 0 }),
        json!({ "limit": 21 }),
        json!({ "inject": true }),
    ] {
        assert!(prepare(&state, "search_memory", &args, now).is_err(), "{args}");
    }

    // Empty-parameter actions still reject extra keys.
    assert!(prepare(&state, "list_schedules", &json!({ "approved": true }), now).is_err());
    assert!(prepare(&state, "list_connectors", &json!({ "path": "/etc" }), now).is_err());
    assert!(prepare(&state, "list_channels", &json!({ "channel": "x" }), now).is_err());

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn forged_payloads_tokens_and_host_preconditions_cannot_be_overridden() {
    let dir = scratch("forged");
    let (state, database, catalog) = test_state(&dir, false);
    catalog_models(
        &catalog,
        "pi",
        &[("test-model", true, true)],
        "2026-01-01T00:00:00Z",
    );
    let now = pending::now_ms();
    let ext = Recorder::new();

    // Host-held requiresApproval wins over forged payload fields.
    let session_id = "forged-session";
    let seq = seed_session(&database, session_id, "Forged target", &dir);
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": session_id, "text": "run it" }),
        now,
    )
    .expect("prepare write");
    let mut forged = prepared.clone();
    forged["requiresApproval"] = json!(false);
    forged["permission"] = json!("readonly");
    forged["expiresAt"] = json!(now + 10_000_000);
    let error = execute(&state, &ext, &forged, false, now).expect_err("forged approval");
    assert!(error.contains("explicit approval"), "{error}");
    assert!(messages(&database, session_id).is_empty());

    // Payload preconditions cannot redirect a confirmed dispatch to another
    // session; the host-held binding is authoritative.
    let other_id = "other-session";
    seed_session(&database, other_id, "Other target", &dir);
    assert_eq!(
        SessionStore::open(&database)
            .unwrap()
            .latest_seq(session_id)
            .unwrap(),
        seq
    );
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": session_id, "text": "redirect attempt" }),
        now,
    )
    .expect("prepare");
    let mut redirected = prepared.clone();
    redirected["preconditions"]["sessionId"] = json!(other_id);
    let executed = execute(&state, &ext, &redirected, true, now)
        .expect("host binding executes on the prepared session");
    assert_eq!(executed["sessionId"], json!(session_id));
    assert!(messages(&database, other_id).is_empty());
    assert_eq!(messages(&database, session_id).len(), 1);

    // Tampering the public args is a binding mismatch and burns the token once.
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": session_id, "text": "original" }),
        now,
    )
    .expect("prepare");
    let mut tampered = prepared.clone();
    tampered["args"]["text"] = json!("rewritten");
    let error = execute(&state, &ext, &tampered, true, now).expect_err("tampered args");
    assert!(error.contains("does not match"), "{error}");
    assert!(execute(&state, &ext, &prepared, true, now).is_err());

    // A token issued for one prepared action cannot authorise another.
    let first = prepare(&state, "list_bots", &json!({ "query": "a" }), now).expect("read one");
    let second = prepare(&state, "list_bots", &json!({ "query": "b" }), now).expect("read two");
    let mut swapped = first.clone();
    swapped["token"] = second["token"].clone();
    let error = execute(&state, &ext, &swapped, false, now).expect_err("token swap");
    assert!(error.contains("does not match"), "{error}");
    assert!(execute(&state, &ext, &second, false, now).is_err(), "swapped token is burned");
    execute(&state, &ext, &first, false, now).expect("first token was untouched");

    // Forged, missing, blank and unknown-action payloads execute nothing.
    for forged_payload in [
        json!({ "token": "sbp-forged", "name": "list_bots", "args": { "query": "", "limit": 20 } }),
        json!({ "token": "", "name": "list_bots", "args": {} }),
        json!({ "name": "list_bots", "args": {} }),
        json!({ "token": "sbp-forged", "name": "run_shell", "args": {} }),
        json!("not-an-object"),
    ] {
        let error = execute(&state, &ext, &forged_payload, true, now)
            .expect_err("forged payload");
        assert!(!error.is_empty(), "{forged_payload}");
    }

    // Expired prepared actions execute nothing, even when approved.
    let prepared = prepare(
        &state,
        "list_bots",
        &json!({ "query": "" }),
        now,
    )
    .expect("prepare");
    let error = execute(&state, &ext, &prepared, false, now + ACTION_TTL_MS + 1)
        .expect_err("expired");
    assert!(error.contains("expired"), "{error}");

    // Every write action schema omits approval/token/path keys.
    for def in schema::ACTIONS {
        for forbidden in ["approved", "approve", "token", "prepared", "path", "cwd", "command"] {
            assert!(
                !def.allowed_keys.contains(&forbidden),
                "{} must not accept {forbidden}",
                def.name
            );
        }
    }

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Existing-session guarded dispatch
// ---------------------------------------------------------------------------

#[test]
fn send_existing_session_binds_seq_refuses_preemption_and_preserves_exact_text() {
    let dir = scratch("existing");
    let (state, database, _catalog) = test_state(&dir, false);
    let now = pending::now_ms();
    let ext = Recorder::new();
    let target = "guard-target";
    let bystander = "guard-bystander";
    let seq = seed_session(&database, target, "Guard target", &dir);
    seed_session(&database, bystander, "Bystander", &dir);

    // User input after preparation invalidates the bound sequence.
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": "stale task" }),
        now,
    )
    .expect("prepare");
    assert_eq!(prepared["preconditions"]["latestSeq"], json!(seq));
    append_event(&database, target);
    let error = execute(&state, &ext, &prepared, true, now).expect_err("stale seq");
    assert!(error.contains("changed since preparation"), "{error}");
    assert!(messages(&database, target).is_empty());
    assert!(messages(&database, bystander).is_empty());

    // Unapproved writes are refused and consume their token.
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": "needs approval" }),
        now,
    )
    .expect("prepare");
    let error = execute(&state, &ext, &prepared, false, now).expect_err("unapproved");
    assert!(error.contains("explicit approval"), "{error}");
    assert!(messages(&database, target).is_empty());
    assert!(execute(&state, &ext, &prepared, true, now).is_err());

    // A session already marked running refuses preparation.
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_status(target, SessionStatus::Running, "2026-01-01T00:00:00Z")
        .expect("running");
    let error = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": "busy task" }),
        now,
    )
    .expect_err("running session");
    assert!(error.contains("busy"), "{error}");
    store
        .set_status(target, SessionStatus::Idle, "2026-01-01T00:00:00Z")
        .expect("idle");

    // A run that starts after preparation is refused at execution.
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": "race task" }),
        now,
    )
    .expect("prepare");
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_status(target, SessionStatus::Running, "2026-01-01T00:00:01Z")
        .expect("running");
    let error = execute(&state, &ext, &prepared, true, now).expect_err("in-flight refusal");
    assert!(error.contains("busy") || error.contains("in flight"), "{error}");
    assert!(messages(&database, target).is_empty());
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_status(target, SessionStatus::Idle, "2026-01-01T00:00:02Z")
        .expect("idle");

    // Archived sessions cannot be prepared for or executed against.
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_archived(target, true, "2026-01-01T00:00:03Z")
        .expect("archive");
    let error = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": "archived task" }),
        now,
    )
    .expect_err("archived");
    assert!(error.contains("archived"), "{error}");
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_archived(target, false, "2026-01-01T00:00:04Z")
        .expect("unarchive");
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": "archived mid-flight" }),
        now,
    )
    .expect("prepare");
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_archived(target, true, "2026-01-01T00:00:05Z")
        .expect("archive");
    let error = execute(&state, &ext, &prepared, true, now).expect_err("archived execute");
    assert!(error.contains("archived"), "{error}");
    assert!(messages(&database, target).is_empty());
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_archived(target, false, "2026-01-01T00:00:06Z")
        .expect("unarchive");

    // Fresh confirmation sends the exact prompt, touches only the target, and
    // reports the real run outcome.
    let exact = "  第一行 with spaces\n第二行  ";
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": exact }),
        now,
    )
    .expect("prepare");
    let executed = execute(&state, &ext, &prepared, true, now).expect("guarded dispatch");
    assert_eq!(executed["action"], json!("send_existing_session"));
    assert_eq!(executed["sessionId"], json!(target));
    assert_eq!(executed["status"], json!("failed"));
    assert_eq!(executed["ok"], json!(false), "a failed turn is not reported as ok");
    let rows = messages(&database, target);
    let user: Vec<&anvil_session::Message> = rows
        .iter()
        .filter(|message| message.role == Role::User)
        .collect();
    assert_eq!(user.len(), 1, "{rows:?}");
    assert_eq!(user[0].text, exact, "no implicit prompt text may be added");
    assert!(messages(&database, bystander).is_empty());
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    // Cross-session argument tampering is refused before any write.
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": target, "text": "cross target" }),
        now,
    )
    .expect("prepare");
    let mut crossed = prepared.clone();
    crossed["args"]["sessionId"] = json!(bystander);
    let error = execute(&state, &ext, &crossed, true, now).expect_err("cross-session target");
    assert!(error.contains("does not match"), "{error}");
    assert!(messages(&database, bystander).is_empty());
    let target_user_after = messages(&database, target)
        .into_iter()
        .filter(|message| message.role == Role::User)
        .count();
    assert_eq!(target_user_after, 1, "cross-session attempt must not touch the target either");

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn delegated_session_actions_report_session_progress_before_dispatch() {
    let dir = scratch("session-progress");
    let (state, database, catalog) = test_state(&dir, true);
    catalog_models(
        &catalog,
        "pi",
        &[("test-model", true, true)],
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-progress",
        "Progress Bot",
        "progress-bot",
        "test-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    let now = pending::now_ms();
    let ext = Recorder::new();

    // delegate_to_bot reports the freshly opened session id before the
    // blocking send so the coordinator can bind and control it.
    let prepared = prepare(
        &state,
        "delegate_to_bot",
        &json!({ "target": "bot-progress", "task": "整理进度" }),
        now,
    )
    .expect("prepare delegate");
    let mut updates: Vec<Value> = Vec::new();
    let mut progress = |value: Value| updates.push(value);
    let executed = host::execute_with_task_progress(
        &state,
        &ext,
        Some("task-progress-1"),
        &prepared,
        true,
        now,
        &mut progress,
    )
    .expect("delegate executed");
    let new_id = executed["sessionId"]
        .as_str()
        .expect("delegated session id")
        .to_string();
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["sessionId"], json!(new_id));
    assert_eq!(updates[0]["detail"], json!("委派会话运行中"));

    // send_existing_session reports the bound session id before dispatch.
    let existing = "progress-existing";
    seed_session(&database, existing, "Existing", &dir);
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": existing, "text": "继续检查" }),
        now,
    )
    .expect("prepare existing");
    let mut updates: Vec<Value> = Vec::new();
    let mut progress = |value: Value| updates.push(value);
    let executed = host::execute_with_task_progress(
        &state,
        &ext,
        Some("task-progress-2"),
        &prepared,
        true,
        now,
        &mut progress,
    )
    .expect("existing executed");
    assert_eq!(executed["sessionId"], json!(existing));
    assert_eq!(
        updates,
        vec![json!({ "sessionId": existing, "detail": "既有会话运行中" })]
    );

    // The legacy wrapper keeps its signature and reports no progress.
    let other = "progress-existing-2";
    seed_session(&database, other, "Other", &dir);
    let prepared = prepare(
        &state,
        "send_existing_session",
        &json!({ "sessionId": other, "text": "再检查" }),
        now,
    )
    .expect("prepare existing 2");
    let executed = host::execute_with_task(&state, &ext, None, &prepared, true, now)
        .expect("existing executed 2");
    assert_eq!(executed["sessionId"], json!(other));

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Delegation and Bot creation
// ---------------------------------------------------------------------------

#[test]
fn delegation_is_capped_readonly_and_rejects_privilege_escalation() {
    let dir = scratch("delegate");
    let (state, database, catalog) = test_state(&dir, true);
    catalog_models(
        &catalog,
        "pi",
        &[("test-model", true, true), ("disabled-model", true, false)],
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-high",
        "High Bot",
        "high-bot",
        "test-model",
        "full",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-sub",
        "Sub Bot",
        "sub-bot",
        "test-model",
        "readonly",
        "sub",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-off",
        "Disabled Bot",
        "disabled-bot",
        "test-model",
        "readonly",
        "main",
        false,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-disabled-model",
        "No Model Bot",
        "no-model-bot",
        "disabled-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    CatalogStore::open(&catalog)
        .unwrap()
        .set_model_enabled("pi", "disabled-model", false)
        .expect("disable model");

    let now = pending::now_ms();
    let ext = Recorder::new();
    let existing = "existing-chat";
    seed_session(&database, existing, "Existing", &dir);

    // Delegation cap is fixed readonly regardless of the target's stored level.
    assert_eq!(host::delegated_permission("full"), "readonly");
    assert_eq!(host::delegated_permission("medium"), "readonly");
    assert_eq!(host::delegated_permission("readonly"), "readonly");

    // The model cannot request a permission level for the delegated run.
    for key in ["permission", "approved", "tools", "mode"] {
        let error = prepare(
            &state,
            "delegate_to_bot",
            &json!({ "target": "high-bot", "task": "do it", key: "full" }),
            now,
        )
        .expect_err("privilege override key");
        assert!(error.contains("unknown action argument"), "{key}: {error}");
    }

    // Sub-agents, disabled bots, disabled models and unknown targets are refused.
    for target in ["sub-bot", "disabled-bot", "no-model-bot", "missing-bot"] {
        assert!(
            prepare(
                &state,
                "delegate_to_bot",
                &json!({ "target": target, "task": "do it" }),
                now
            )
            .is_err(),
            "{target} must be refused"
        );
    }
    // The remaining targets are valid; capture the prepared binding next.
    let task = "  delegate exact task\nwith spaces  ";
    let prepared = prepare(
        &state,
        "delegate_to_bot",
        &json!({ "target": "high-bot", "task": task }),
        now,
    )
    .expect("prepare delegation");
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert_eq!(prepared["args"]["target"], json!("bot-high"));
    assert_eq!(prepared["args"]["task"], json!(task));
    assert_eq!(prepared["preconditions"]["delegatedPermission"], json!("readonly"));

    let before = session_count(&database);
    let error = execute(&state, &ext, &prepared, false, now).expect_err("unapproved");
    assert!(error.contains("explicit approval"), "{error}");
    assert_eq!(session_count(&database), before, "unapproved delegation creates nothing");
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    let prepared = prepare(
        &state,
        "delegate_to_bot",
        &json!({ "target": "high-bot", "task": task }),
        now,
    )
    .expect("prepare");
    let executed = execute(&state, &ext, &prepared, true, now).expect("delegated dispatch");
    assert_eq!(executed["action"], json!("delegate_to_bot"));
    assert_eq!(executed["status"], json!("failed"), "{executed}");
    assert_eq!(executed["ok"], json!(false));
    let new_id = executed["sessionId"].as_str().expect("new session id").to_string();
    assert_ne!(new_id, existing);
    assert_eq!(session_count(&database), before + 1);
    assert!(messages(&database, existing).is_empty());
    let rows = messages(&database, &new_id);
    let user: Vec<&anvil_session::Message> = rows
        .iter()
        .filter(|message| message.role == Role::User)
        .collect();
    assert_eq!(user.len(), 1, "{rows:?}");
    assert_eq!(user[0].text, task, "delegation must not trim or prepend prompt text");
    let summary = SessionStore::open(&database)
        .unwrap()
        .session(&new_id)
        .expect("delegated session");
    assert_eq!(summary.agent_id, "high-bot");
    assert_eq!(summary.runtime_id, "pi");
    assert_eq!(summary.model, "test-model");
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    // A Bot config change after preparation refuses execution.
    let prepared = prepare(
        &state,
        "delegate_to_bot",
        &json!({ "target": "high-bot", "task": "stale delegation" }),
        now,
    )
    .expect("prepare");
    save_agent(
        &catalog,
        "bot-high",
        "High Bot Renamed",
        "high-bot",
        "test-model",
        "full",
        "main",
        true,
        "2026-01-02T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("stale bot");
    assert!(error.contains("changed since preparation"), "{error}");
    assert_eq!(
        session_count(&database),
        before + 1,
        "stale delegation must not open a session"
    );

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bot_creation_never_overwrites_and_stays_readonly() {
    let dir = scratch("create-bot");
    let (state, _database, catalog) = test_state(&dir, false);
    catalog_models(
        &catalog,
        "pi",
        &[
            ("test-model", true, true),
            ("alt-model", true, false),
            ("disabled-model", false, false),
        ],
        "2026-01-01T00:00:00Z",
    );
    // Existing custom Bot with a mixed-case slug: slug handling must be
    // case-insensitive so no new Bot can shadow or overwrite it.
    save_agent(
        &catalog,
        "bot-custom",
        "Helper",
        "Helper",
        "test-model",
        "medium",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    let now = pending::now_ms();
    let ext = Recorder::new();

    // Privilege requests and unknown/unsafe fields are rejected.
    for args in [
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "permission": "full" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "permission": "admin" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "approved": true }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "tools": ["bash"] }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "writableDirs": "C:/" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "thinking": "extreme" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "disabled-model" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "missing-model" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "slug": "bad slug!" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "slug": "a/b" }),
        json!({ "name": "x".repeat(81), "runtimeId": "pi", "modelId": "test-model" }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "skills": ["missing-skill"] }),
        json!({ "name": "Bad", "runtimeId": "pi", "modelId": "test-model", "skills": "read" }),
    ] {
        assert!(prepare(&state, "create_bot", &args, now).is_err(), "{args}");
    }

    // Explicit slug collision is case-insensitive and never overwrites.
    for slug in ["Helper", "helper", "HELPER"] {
        let error = prepare(
            &state,
            "create_bot",
            &json!({ "name": "Another", "runtimeId": "pi", "modelId": "test-model", "slug": slug }),
            now,
        )
        .expect_err("slug collision");
        assert!(error.contains("already in use"), "{slug}: {error}");
    }

    // Derived slug from the same name avoids the existing mixed-case slug.
    let prepared = prepare(
        &state,
        "create_bot",
        &json!({
            "name": "Helper",
            "runtimeId": "pi",
            "modelId": "test-model",
            "permission": "readonly",
            "systemPrompt": "be concise but never dump SECRET-PROMPT"
        }),
        now,
    )
    .expect("derived slug");
    assert_eq!(prepared["args"]["slug"], json!("helper-2"), "{prepared}");
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert_eq!(prepared["args"]["permission"], json!("readonly"));

    let error = execute(&state, &ext, &prepared, false, now).expect_err("unapproved");
    assert!(error.contains("explicit approval"), "{error}");
    assert_eq!(CatalogStore::open(&catalog).unwrap().agents().unwrap().len(), 1);
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    // A Bot that appears with the same slug after preparation blocks execution.
    let prepared = prepare(
        &state,
        "create_bot",
        &json!({
            "name": "Race Bot",
            "slug": "race-bot",
            "runtimeId": "pi",
            "modelId": "test-model"
        }),
        now,
    )
    .expect("prepare race");
    save_agent(
        &catalog,
        "bot-race",
        "Race Bot Existing",
        "race-bot",
        "test-model",
        "medium",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("slug race");
    assert!(error.contains("already in use"), "{error}");

    // A fresh approval creates a new readonly Bot and leaves existing ones alone.
    let existing_before = CatalogStore::open(&catalog)
        .unwrap()
        .agent("bot-custom")
        .unwrap()
        .expect("existing");
    let prepared = prepare(
        &state,
        "create_bot",
        &json!({
            "name": "Helper",
            "runtimeId": "pi",
            "modelId": "test-model",
            "description": "a new helper",
            "systemPrompt": "be concise",
            "thinking": "low"
        }),
        now,
    )
    .expect("prepare");
    let slug = prepared["args"]["slug"].as_str().unwrap().to_string();
    assert_ne!(slug, "helper");
    let executed = execute(&state, &ext, &prepared, true, now).expect("create bot");
    assert_eq!(executed["action"], json!("create_bot"));
    assert_eq!(executed["ok"], json!(true));
    assert_eq!(executed["bot"]["permission"], json!("readonly"));
    let created_id = executed["bot"]["id"].as_str().expect("new id").to_string();
    assert_ne!(created_id, "bot-custom");
    let store = CatalogStore::open(&catalog).expect("catalog");
    let created = store.agent(&created_id).unwrap().expect("created bot");
    assert_eq!(created.slug, slug);
    assert_eq!(created.permission, "readonly");
    assert_eq!(created.group_kind, "main");
    assert!(created.enabled);
    assert!(created.writable_dirs.is_empty());
    assert!(!created.network);
    assert!(!created.memory);
    let existing_after = store.agent("bot-custom").unwrap().expect("existing");
    assert_eq!(existing_after.name, existing_before.name);
    assert_eq!(existing_after.slug, existing_before.slug);
    assert_eq!(existing_after.permission, existing_before.permission);
    assert_eq!(existing_after.updated_at, existing_before.updated_at);
    assert_eq!(existing_after.system_prompt, existing_before.system_prompt);
    assert_eq!(store.agents().unwrap().len(), 3);

    // A second same-name Bot gets a distinct slug, never the existing one.
    let prepared = prepare(
        &state,
        "create_bot",
        &json!({ "name": "Helper", "runtimeId": "pi", "modelId": "test-model" }),
        now,
    )
    .expect("prepare second");
    let second_slug = prepared["args"]["slug"].as_str().unwrap().to_string();
    assert!(!["helper", "helper-2"].contains(&second_slug.as_str()), "{second_slug}");
    let executed = execute(&state, &ext, &prepared, true, now).expect("create second");
    assert_ne!(executed["bot"]["id"], json!(created_id));
    assert_eq!(executed["bot"]["slug"], json!(second_slug));

    // Model changes between prepare and execute refuse creation.
    let prepared = prepare(
        &state,
        "create_bot",
        &json!({ "name": "Stale Bot", "runtimeId": "pi", "modelId": "test-model" }),
        now,
    )
    .expect("prepare stale");
    catalog_models(
        &catalog,
        "pi",
        &[
            ("test-model", true, true),
            ("alt-model", true, false),
            ("disabled-model", false, false),
        ],
        "2026-01-02T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("model updated");
    assert!(error.contains("changed"), "{error}");

    let prepared = prepare(
        &state,
        "create_bot",
        &json!({ "name": "Disabled Bot", "runtimeId": "pi", "modelId": "alt-model" }),
        now,
    )
    .expect("prepare");
    CatalogStore::open(&catalog)
        .unwrap()
        .set_model_enabled("pi", "alt-model", false)
        .expect("disable");
    let error = execute(&state, &ext, &prepared, true, now).expect_err("model disabled");
    assert!(error.contains("disabled") || error.contains("changed"), "{error}");

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Session creation, bounded history and redaction
// ---------------------------------------------------------------------------

#[test]
fn session_creation_reads_and_history_are_bounded_and_redacted() {
    let dir = scratch("sessions");
    let (state, database, catalog) = test_state(&dir, true);
    catalog_models(
        &catalog,
        "pi",
        &[("test-model", true, true), ("disabled-model", true, false)],
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-helper",
        "Helper",
        "helper",
        "test-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-sub",
        "Sub Helper",
        "sub-helper",
        "test-model",
        "readonly",
        "sub",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-off",
        "Off Helper",
        "off-helper",
        "test-model",
        "readonly",
        "main",
        false,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-nomodel",
        "No Model Helper",
        "no-model-helper",
        "disabled-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    CatalogStore::open(&catalog)
        .unwrap()
        .set_model_enabled("pi", "disabled-model", false)
        .expect("disable");
    let now = pending::now_ms();
    let ext = Recorder::new();

    // Invalid target combinations and unsupported Bots are rejected.
    for args in [
        json!({}),
        json!({ "runtimeId": "pi" }),
        json!({ "agentId": "helper", "runtimeId": "pi", "modelId": "test-model" }),
        json!({ "agentId": "missing" }),
        json!({ "agentId": "sub-helper" }),
        json!({ "agentId": "off-helper" }),
        json!({ "agentId": "no-model-helper" }),
        json!({ "runtimeId": "pi", "modelId": "disabled-model" }),
        json!({ "runtimeId": "pi", "modelId": "missing-model" }),
        json!({ "agentId": "helper", "title": "x".repeat(121) }),
        json!({ "agentId": "helper", "approved": true }),
    ] {
        assert!(prepare(&state, "create_session", &args, now).is_err(), "{args}");
    }

    // Approval is required; no session is opened without it.
    let before = session_count(&database);
    let prepared = prepare(
        &state,
        "create_session",
        &json!({ "agentId": "helper", "title": "Plan chat" }),
        now,
    )
    .expect("prepare session");
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert_eq!(prepared["preconditions"]["targetKind"], json!("agent"));
    let error = execute(&state, &ext, &prepared, false, now).expect_err("unapproved");
    assert!(error.contains("explicit approval"), "{error}");
    assert_eq!(session_count(&database), before);
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    let prepared = prepare(
        &state,
        "create_session",
        &json!({ "agentId": "helper", "title": "Plan chat" }),
        now,
    )
    .expect("prepare");
    let executed = execute(&state, &ext, &prepared, true, now).expect("create session");
    assert_eq!(executed["action"], json!("create_session"));
    assert_eq!(executed["ok"], json!(true));
    assert_eq!(executed["session"]["title"], json!("Plan chat"));
    assert_eq!(executed["session"]["agentId"], json!("helper"));
    assert_eq!(executed["session"]["messageCount"], json!(0));
    assert_eq!(session_count(&database), before + 1);
    let created_id = executed["session"]["id"].as_str().unwrap().to_string();
    assert!(messages(&database, &created_id).is_empty(), "creation sends nothing");

    // Model-selected conversation.
    let prepared = prepare(
        &state,
        "create_session",
        &json!({ "runtimeId": "pi", "modelId": "test-model", "title": "Model chat" }),
        now,
    )
    .expect("prepare model session");
    let executed = execute(&state, &ext, &prepared, true, now).expect("create model session");
    assert_eq!(executed["session"]["model"], json!("test-model"));
    assert_eq!(executed["session"]["agentId"], json!(""));

    // Stale model state refuses opening a new session.
    let prepared = prepare(
        &state,
        "create_session",
        &json!({ "runtimeId": "pi", "modelId": "test-model" }),
        now,
    )
    .expect("prepare");
    catalog_models(
        &catalog,
        "pi",
        &[("test-model", true, true), ("disabled-model", false, false)],
        "2026-01-02T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("stale model");
    assert!(error.contains("changed"), "{error}");

    // Seed bounded history: long lines with secret-like material.
    let history = "history-session";
    seed_session(&database, history, "History session", &dir);
    for index in 0..60 {
        let role = if index % 2 == 0 { Role::User } else { Role::Assistant };
        let text = format!(
            "msg-{index:02} password=LEAK{index} Authorization: Bearer TOK{index} {}",
            "x".repeat(2000)
        );
        append_message(
            &database,
            history,
            role,
            &text,
            "2026-01-01T00:00:00Z",
        );
    }

    // Read-only bounded read: last N only, max chars, redacted secrets.
    for args in [
        json!({ "sessionId": history, "limit": 0 }),
        json!({ "sessionId": history, "limit": 51 }),
        json!({ "sessionId": history, "limit": "5" }),
        json!({ "sessionId": "" }),
        json!({ "sessionId": history, "path": "/etc/passwd" }),
    ] {
        assert!(prepare(&state, "read_session", &args, now).is_err(), "{args}");
    }
    let error = prepare(
        &state,
        "read_session",
        &json!({ "sessionId": "missing-session" }),
        now,
    )
    .expect_err("missing session");
    assert!(!error.is_empty());

    let prepared = prepare(
        &state,
        "read_session",
        &json!({ "sessionId": history, "limit": 5 }),
        now,
    )
    .expect("prepare read");
    assert_eq!(prepared["requiresApproval"], json!(false));
    let executed = execute(&state, &ext, &prepared, false, now).expect("read");
    assert_eq!(executed["action"], json!("read_session"));
    assert_eq!(executed["truncated"], json!(true));
    let rows = executed["messages"].as_array().expect("messages");
    assert!(rows.len() <= 5, "limit must bound the returned rows: {}", rows.len());
    let rendered = executed.to_string();
    assert!(!rendered.contains("LEAK"), "secret-like text leaked: {rendered}");
    assert!(!rendered.contains("TOK"), "Bearer token leaked: {rendered}");
    assert!(!rendered.contains("Bearer"), "auth scheme leaked: {rendered}");
    let mut total_chars = 0usize;
    for row in rows {
        let text = row["text"].as_str().unwrap_or("");
        assert!(text.chars().count() <= 1501, "per-message bound exceeded");
        total_chars += text.chars().count();
    }
    assert!(total_chars <= 12_001, "total bound exceeded: {total_chars}");
    let summary = executed["summary"].as_str().expect("read summary");
    assert!(summary.contains("会话 history-session：返回"), "{summary}");
    assert!(summary.contains("已截断"), "{summary}");
    assert!(!summary.contains("LEAK"), "secret leaked in summary: {summary}");
    assert!(!summary.contains("TOK"), "token leaked in summary: {summary}");
    assert!(!summary.contains("Bearer"), "auth scheme leaked in summary: {summary}");
    assert!(summary.chars().count() <= 600, "summary bound exceeded: {summary}");

    let prepared = prepare(
        &state,
        "read_session",
        &json!({ "sessionId": history, "limit": 50 }),
        now,
    )
    .expect("prepare read 50");
    let executed = execute(&state, &ext, &prepared, false, now).expect("read 50");
    let rows = executed["messages"].as_array().expect("messages");
    assert!(rows.len() <= 50);
    let total_chars: usize = rows
        .iter()
        .map(|row| row["text"].as_str().unwrap_or("").chars().count())
        .sum();
    assert!(total_chars <= 12_001, "total history bound exceeded: {total_chars}");
    assert_eq!(executed["truncated"], json!(true));

    // Search is bounded and redacts stored text/preview.
    let secret_session = "secret-preview-session";
    seed_session(&database, secret_session, "Innocent title", &dir);
    append_message(
        &database,
        secret_session,
        Role::Assistant,
        "password=LEAKPREVIEW Authorization: Bearer PREVIEWTOK",
        "2026-01-01T00:00:01Z",
    );
    let prepared = prepare(
        &state,
        "search_sessions",
        &json!({ "query": "LEAKPREVIEW", "limit": 5 }),
        now,
    )
    .expect("prepare search");
    let executed = execute(&state, &ext, &prepared, false, now).expect("search");
    let rendered = executed.to_string();
    assert!(!rendered.contains("LEAKPREVIEW"), "{rendered}");
    assert!(!rendered.contains("PREVIEWTOK"), "{rendered}");
    assert!(!rendered.contains("Bearer"), "{rendered}");

    let first = "shared-keyword-one";
    let second = "shared-keyword-two";
    seed_session(&database, first, "shared-keyword one", &dir);
    seed_session(&database, second, "shared-keyword two", &dir);
    let prepared = prepare(
        &state,
        "search_sessions",
        &json!({ "query": "shared-keyword", "limit": 1 }),
        now,
    )
    .expect("prepare");
    let executed = execute(&state, &ext, &prepared, false, now).expect("search");
    assert_eq!(executed["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(executed["truncated"], json!(true));
    assert_eq!(executed["total"], json!(2));
    let summary = executed["summary"].as_str().expect("search summary");
    assert!(summary.contains("会话检索：匹配 2 条"), "{summary}");
    assert!(summary.contains("显示 1 条"), "{summary}");
    assert!(summary.chars().count() <= 600, "summary bound exceeded: {summary}");

    // Missing or blank query lists recent sessions instead of failing at prepare.
    for blank in [
        json!({}),
        json!({ "query": "   " }),
        json!({ "query": null }),
        json!({ "limit": 2, "query": "" }),
    ] {
        let prepared = prepare(&state, "search_sessions", &blank, now)
            .expect("blank search prepares");
        assert_eq!(prepared["requiresApproval"], json!(false));
        assert!(
            prepared["preview"].as_str().unwrap().contains("最近会话"),
            "{blank}: {}",
            prepared["preview"]
        );
        let executed = execute(&state, &ext, &prepared, false, now).expect("blank search");
        assert_eq!(executed["action"], json!("search_sessions"));
        let rows = executed["sessions"].as_array().expect("recent sessions");
        let limit = blank.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
        assert!(rows.len() <= limit, "recent list must be bounded: {blank}");
        assert_eq!(executed["total"], json!(6));
        assert_eq!(executed["truncated"], json!(limit < 6));
        let summary = executed["summary"].as_str().expect("recent summary");
        assert!(summary.contains("最近会话：共 6 条"), "{summary}");
        assert!(summary.chars().count() <= 600, "summary bound exceeded: {summary}");
        if limit < 6 {
            assert_eq!(rows.len(), 2);
            assert!(summary.contains("显示 2 条"), "{summary}");
            assert!(summary.contains('…'), "{summary}");
        }
    }

    // Bot/model listings report matched totals, remain bounded and never leak
    // prompts, writable directories or endpoints.
    save_agent(
        &catalog,
        "bot-match-1",
        "Match One",
        "match-one",
        "test-model",
        "medium",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-match-2",
        "Match Two",
        "match-two",
        "test-model",
        "medium",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    // Seed a private prompt on one Bot via raw save (existing agent updated).
    let store = CatalogStore::open(&catalog).expect("catalog");
    let mut draft_agent = store.agent("bot-helper").unwrap().expect("helper");
    draft_agent.system_prompt = "SECRET-SYSTEM-PROMPT".to_string();
    let draft = AgentDraft {
        id: Some(draft_agent.id.clone()),
        name: draft_agent.name.clone(),
        avatar: draft_agent.avatar.clone(),
        slug: draft_agent.slug.clone(),
        description: draft_agent.description.clone(),
        runtime_id: draft_agent.runtime_id.clone(),
        model_id: draft_agent.model_id.clone(),
        thinking: draft_agent.thinking.clone(),
        context_window: draft_agent.context_window.clone(),
        memory: draft_agent.memory,
        auto_compact: draft_agent.auto_compact,
        system_prompt: draft_agent.system_prompt.clone(),
        tools: draft_agent.tools.clone(),
        skills: draft_agent.skills.clone(),
        permission: draft_agent.permission.clone(),
        writable_dirs: draft_agent.writable_dirs.clone(),
        command_allowlist: draft_agent.command_allowlist.clone(),
        network: draft_agent.network,
        confirm_dangerous: draft_agent.confirm_dangerous,
        group_kind: draft_agent.group_kind.clone(),
        delegated_from: draft_agent.delegated_from.clone(),
        delegation_policy: draft_agent.delegation_policy.clone(),
        concurrency: draft_agent.concurrency,
        enabled: draft_agent.enabled,
    };
    store
        .save_agent(&draft, "2026-01-01T00:00:00Z")
        .expect("save helper prompt");

    let prepared = prepare(
        &state,
        "list_bots",
        &json!({ "query": "match", "limit": 1 }),
        now,
    )
    .expect("prepare list bots");
    let executed = execute(&state, &ext, &prepared, false, now).expect("list bots");
    assert_eq!(executed["bots"].as_array().unwrap().len(), 1);
    assert_eq!(executed["total"], json!(2));
    assert_eq!(executed["truncated"], json!(true));
    let summary = executed["summary"].as_str().expect("list bots summary");
    assert!(summary.contains("Bot 列表：匹配 2 个"), "{summary}");
    assert!(summary.contains("Match One"), "{summary}");
    assert!(summary.contains("…"), "{summary}");
    assert!(!summary.contains("SECRET-SYSTEM-PROMPT"), "{summary}");
    assert!(summary.chars().count() <= 600, "summary bound exceeded: {summary}");

    let prepared = prepare(
        &state,
        "list_bots",
        &json!({ "query": "bot-helper", "limit": 50 }),
        now,
    )
    .expect("prepare list bots");
    let executed = execute(&state, &ext, &prepared, false, now).expect("list bots");
    assert_eq!(executed["total"], json!(1));
    assert_eq!(executed["truncated"], json!(false));
    let rendered = executed.to_string();
    assert!(!rendered.contains("SECRET-SYSTEM-PROMPT"));
    assert!(!rendered.contains("writableDirs"));

    let prepared = prepare(
        &state,
        "list_models",
        &json!({ "query": "test-model", "limit": 50 }),
        now,
    )
    .expect("prepare models");
    let executed = execute(&state, &ext, &prepared, false, now).expect("models");
    assert_eq!(executed["total"], json!(1), "total must count matches, not the whole catalog");
    assert_eq!(executed["truncated"], json!(false));
    let summary = executed["summary"].as_str().expect("list models summary");
    assert!(summary.contains("模型目录：1 个匹配"), "{summary}");
    assert!(summary.contains("pi/test-model"), "{summary}");
    assert!(!summary.contains("endpoint-secret"), "{summary}");
    assert!(!summary.contains("credential"), "{summary}");
    assert!(summary.chars().count() <= 600, "summary bound exceeded: {summary}");
    let rendered = executed.to_string();
    assert!(!rendered.contains("endpoint-secret"));
    assert!(!rendered.contains("hasCredential"));
    assert!(!rendered.contains("credential"));

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Connectors
// ---------------------------------------------------------------------------

#[test]
fn connectors_classify_read_write_enforce_guards_and_redact() {
    let dir = scratch("connectors");
    let (state, _database, catalog) = test_state(&dir, false);
    let at = "2026-01-01T00:00:00Z";
    add_connector(
        &catalog,
        "cn-mail",
        "MAIL",
        "Mail",
        &[
            ("email", "me@example.com"),
            ("password", "MAIL-PASS"),
            ("allowSend", "true"),
            ("allowedRecipients", ""),
        ],
        true,
        at,
    );
    for (id, guard, value) in [
        ("cn-mail-false", "allowSend", "false"),
        ("cn-mail-zero", "allowSend", "0"),
        ("cn-mail-no", "allowSend", "no"),
    ] {
        add_connector(
            &catalog,
            id,
            "MAIL",
            id,
            &[("email", "me@example.com"), ("password", "MAIL-PASS"), (guard, value)],
            true,
            at,
        );
    }
    add_connector(
        &catalog,
        "cn-notion-false",
        "NOTION",
        "Notion off",
        &[("token", "NOTION-SECRET"), ("allowWrite", "false")],
        true,
        at,
    );
    add_connector(
        &catalog,
        "cn-notion-zero",
        "NOTION",
        "Notion zero",
        &[("token", "NOTION-SECRET"), ("allowWrite", "0")],
        true,
        at,
    );
    add_connector(
        &catalog,
        "cn-notion-no",
        "NOTION",
        "Notion no",
        &[("token", "NOTION-SECRET"), ("allowWrite", "no")],
        true,
        at,
    );
    add_connector(
        &catalog,
        "cn-off",
        "NOTION",
        "Disabled",
        &[("token", "NOTION-SECRET")],
        false,
        at,
    );
    let now = pending::now_ms();
    let ext = Recorder::new();

    // Listing exposes tools and write classification, never config credentials.
    let prepared = prepare(&state, "list_connectors", &json!({}), now).expect("prepare list");
    assert_eq!(prepared["requiresApproval"], json!(false));
    let executed = execute(&state, &ext, &prepared, false, now).expect("list");
    let summary = executed["summary"].as_str().expect("connector summary");
    assert!(summary.starts_with("连接器：共 ") && summary.contains("Mail"), "{summary}");
    assert!(!summary.contains("MAIL-PASS"), "{summary}");
    assert!(!summary.contains("NOTION-SECRET"), "{summary}");
    let rendered = executed.to_string();
    assert!(!rendered.contains("MAIL-PASS"), "{rendered}");
    assert!(!rendered.contains("NOTION-SECRET"), "{rendered}");
    assert!(!rendered.contains("allowSend"), "{rendered}");
    let mail = executed["connectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("cn-mail"))
        .expect("mail row");
    let tools = mail["tools"].as_array().expect("tools");
    let send = tools
        .iter()
        .find(|tool| tool["name"] == json!("mail_send"))
        .expect("mail_send");
    assert_eq!(send["requiresApproval"], json!(true));
    let list = tools
        .iter()
        .find(|tool| tool["name"] == json!("mail_list"))
        .expect("mail_list");
    assert_eq!(list["requiresApproval"], json!(false));

    // Read call: redacts nested secret fields and auth-scheme text.
    ext.connector_reply(json!({
        "ok": true,
        "value": {
            "messages": [{ "subject": "hi", "password": "NESTED-PASSWORD", "token": "NESTED-TOKEN" }],
            "nested": { "apiKey": "NESTED-KEY" },
            "raw": "Authorization: Bearer HEADER-LEAK trailing"
        }
    }));
    let prepared = prepare(
        &state,
        "read_connector",
        &json!({ "connectorId": "cn-mail", "tool": "mail_list", "params": { "count": 2 } }),
        now,
    )
    .expect("prepare read connector");
    assert_eq!(prepared["requiresApproval"], json!(false));
    assert_eq!(prepared["preconditions"]["requiresWrite"], json!(false));
    let executed = execute(&state, &ext, &prepared, false, now).expect("read connector");
    assert_eq!(executed["ok"], json!(true));
    let rendered = executed.to_string();
    for leak in ["NESTED-PASSWORD", "NESTED-TOKEN", "NESTED-KEY", "HEADER-LEAK"] {
        assert!(!rendered.contains(leak), "{leak} leaked: {rendered}");
    }
    let calls = ext.connector_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "cn-mail");
    assert_eq!(calls[0].1, "mail_list");
    assert_eq!(calls[0].2, json!({ "count": 2 }));

    // Tool classification is enforced in both directions.
    for (action, tool) in [
        ("read_connector", "mail_send"),
        ("write_connector", "mail_list"),
        ("read_connector", "notion_create_page"),
        ("write_connector", "notion_read_page"),
    ] {
        let connector = if tool.starts_with("mail") { "cn-mail" } else { "cn-notion-no" };
        let error = prepare(
            &state,
            action,
            &json!({ "connectorId": connector, "tool": tool, "params": {} }),
            now,
        )
        .expect_err("misclassified tool");
        assert!(
            error.contains("write_connector") || error.contains("read_connector"),
            "{action}/{tool}: {error}"
        );
    }

    // allowSend/allowWrite guards reject explicit false-like values.
    for connector in ["cn-mail-false", "cn-mail-zero", "cn-mail-no"] {
        let error = prepare(
            &state,
            "write_connector",
            &json!({ "connectorId": connector, "tool": "mail_send", "params": { "to": "a@b.com", "subject": "s", "body": "b" } }),
            now,
        )
        .expect_err("send guard");
        assert!(error.contains("disabled") || error.contains("allow"), "{connector}: {error}");
    }
    for connector in ["cn-notion-false", "cn-notion-zero", "cn-notion-no"] {
        let error = prepare(
            &state,
            "write_connector",
            &json!({ "connectorId": connector, "tool": "notion_create_page", "params": { "title": "t" } }),
            now,
        )
        .expect_err("write guard");
        assert!(error.contains("disabled") || error.contains("allow"), "{connector}: {error}");
    }

    // Secret-looking params are rejected instead of being sent or strung along.
    for secret_key in ["password", "token", "accessToken", "api_key"] {
        let error = prepare(
            &state,
            "read_connector",
            &json!({ "connectorId": "cn-mail", "tool": "mail_list", "params": { secret_key: "value" } }),
            now,
        )
        .expect_err("credential param");
        assert!(
            error.contains("credential") || error.contains("secret"),
            "{secret_key}: {error}"
        );
    }

    // Params are bounded by shape, size and depth.
    let deep = json!({ "a": { "b": { "c": { "d": { "e": { "f": "too deep" } } } } } });
    let many: Map<String, Value> = (0..41).map(|i| (format!("k{i}"), json!(1))).collect();
    for params in [
        json!(["not", "object"]),
        Value::Object(many),
        json!({ "blob": "x".repeat(17 * 1024) }),
        deep,
    ] {
        assert!(
            prepare(
                &state,
                "read_connector",
                &json!({ "connectorId": "cn-mail", "tool": "mail_list", "params": params }),
                now,
            )
            .is_err(),
            "params bound: {params}"
        );
    }

    // Unknown connector/tool and disabled connector fail closed.
    for args in [
        json!({ "connectorId": "missing", "tool": "mail_list" }),
        json!({ "connectorId": "cn-mail", "tool": "mail_delete" }),
        json!({ "connectorId": "cn-off", "tool": "notion_search" }),
    ] {
        assert!(prepare(&state, "read_connector", &args, now).is_err(), "{args}");
    }

    // Write call requires approval, keeps raw params for execution while
    // redacting preview/public args, and never runs unapproved.
    let body = "hello token=BODYSECRET world";
    let prepared = prepare(
        &state,
        "write_connector",
        &json!({
            "connectorId": "cn-mail",
            "tool": "mail_send",
            "params": { "to": "a@b.com", "subject": "hi", "body": body }
        }),
        now,
    )
    .expect("prepare write connector");
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert_eq!(prepared["preconditions"]["requiresWrite"], json!(true));
    assert!(!prepared["preview"].as_str().unwrap().contains("BODYSECRET"));
    assert_eq!(prepared["args"]["params"]["body"], json!("hello token=*** world"));
    let calls_before = ext.connector_calls().len();
    let error = execute(&state, &ext, &prepared, false, now).expect_err("unapproved write");
    assert!(error.contains("explicit approval"), "{error}");
    assert_eq!(ext.connector_calls().len(), calls_before, "unapproved write must not call the service");
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    let prepared = prepare(
        &state,
        "write_connector",
        &json!({
            "connectorId": "cn-mail",
            "tool": "mail_send",
            "params": { "to": "a@b.com", "subject": "hi", "body": body }
        }),
        now,
    )
    .expect("prepare write connector");
    ext.connector_reply(json!({ "ok": true, "value": { "accepted": true, "secret": "REPLY-SECRET" } }));
    let calls_before_write = ext.connector_calls().len();
    let executed = execute(&state, &ext, &prepared, true, now).expect("approved write");
    assert_eq!(executed["ok"], json!(true));
    assert!(!executed.to_string().contains("REPLY-SECRET"));
    let calls = ext.connector_calls();
    assert_eq!(calls.len(), calls_before_write + 1);
    let call = calls.last().expect("write call");
    assert_eq!(call.0, "cn-mail");
    assert_eq!(call.1, "mail_send");
    assert_eq!(
        call.2["body"].as_str().unwrap(),
        body,
        "execution must use the authoritative unredacted params"
    );

    // Stale connector configuration refuses execution.
    let prepared = prepare(
        &state,
        "read_connector",
        &json!({ "connectorId": "cn-mail", "tool": "mail_list", "params": {} }),
        now,
    )
    .expect("prepare");
    add_connector(
        &catalog,
        "cn-mail",
        "MAIL",
        "Mail",
        &[
            ("email", "me@example.com"),
            ("password", "MAIL-PASS"),
            ("allowSend", "true"),
        ],
        true,
        "2026-01-02T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, false, now).expect_err("stale connector");
    assert!(error.contains("changed since preparation"), "{error}");

    // Connector errors are redacted.
    let prepared = prepare(
        &state,
        "read_connector",
        &json!({ "connectorId": "cn-mail", "tool": "mail_list", "params": {} }),
        now,
    )
    .expect("prepare");
    ext.connector_reply(json!({
        "ok": false,
        "error": "upstream failed Authorization: Bearer ERR-SECRET password=ERRPASS"
    }));
    let error = execute(&state, &ext, &prepared, false, now).expect_err("upstream error");
    assert!(!error.contains("ERR-SECRET"), "{error}");
    assert!(!error.contains("ERRPASS"), "{error}");

    // Classification tampering on the public payload is refused.
    let prepared = prepare(
        &state,
        "read_connector",
        &json!({ "connectorId": "cn-mail", "tool": "mail_list", "params": {} }),
        now,
    )
    .expect("prepare");
    let mut tampered = prepared.clone();
    tampered["args"]["tool"] = json!("mail_send");
    let error = execute(&state, &ext, &tampered, false, now).expect_err("tampered tool");
    assert!(error.contains("does not match"), "{error}");

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Schedules
// ---------------------------------------------------------------------------

#[test]
fn schedule_creation_is_readonly_validated_and_revalidated() {
    let dir = scratch("schedules");
    let (state, database, catalog) = test_state(&dir, false);
    catalog_models(
        &catalog,
        "pi",
        &[
            ("test-model", true, true),
            ("alt-model", true, false),
            ("disabled-model", true, false),
        ],
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "default",
        "Default Agent",
        "default",
        "test-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-runner",
        "Runner",
        "runner",
        "test-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-sub",
        "Sub",
        "sub",
        "test-model",
        "readonly",
        "sub",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-off",
        "Off",
        "off",
        "test-model",
        "readonly",
        "main",
        false,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-nomodel",
        "No Model",
        "no-model",
        "disabled-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    save_agent(
        &catalog,
        "bot-alt",
        "Alt",
        "alt",
        "alt-model",
        "readonly",
        "main",
        true,
        "2026-01-01T00:00:00Z",
    );
    CatalogStore::open(&catalog)
        .unwrap()
        .set_model_enabled("pi", "disabled-model", false)
        .expect("disable");
    let now = pending::now_ms();
    let ext = Recorder::new();

    let prepared = prepare(&state, "list_schedules", &json!({}), now).expect("prepare list");
    let executed = execute(&state, &ext, &prepared, false, now).expect("list");
    assert_eq!(executed["schedules"], json!([]));
    assert_eq!(executed["summary"], json!("定时任务：共 0 个（启用 0 个）"));

    // Invalid cron and privilege/unsupported keys fail at prepare.
    for cron in ["not a cron", "0 9 * *", "0 9 * * * *", "99 9 * * *", "0 9 32 * *"] {
        let error = prepare(
            &state,
            "create_schedule",
            &json!({ "name": "Bad cron", "cron": cron, "prompt": "run" }),
            now,
        )
        .expect_err("invalid cron");
        assert!(error.contains("cron"), "{cron}: {error}");
    }
    for args in [
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "permission": "full" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "permission": "admin" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "approved": true }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "outputTarget": "im" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "channelId": "ch" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "agentId": "sub" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "agentId": "off" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "agentId": "no-model" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "agentId": "missing" }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "utcOffsetMinutes": 841 }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "run", "utcOffsetMinutes": -841 }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "   " }),
        json!({ "name": "Bad", "cron": "0 9 * * *", "prompt": "x".repeat(4001) }),
        json!({ "name": "x".repeat(81), "cron": "0 9 * * *", "prompt": "run" }),
    ] {
        assert!(prepare(&state, "create_schedule", &args, now).is_err(), "{args}");
    }

    // Default Agent is selected when agentId is omitted.
    let prepared = prepare(
        &state,
        "create_schedule",
        &json!({
            "name": "Morning digest",
            "cron": "0 9 * * 1-5",
            "prompt": "summarize token=SCHEDSECRET",
            "timeZone": "Asia/Shanghai",
            "utcOffsetMinutes": 480
        }),
        now,
    )
    .expect("prepare default schedule");
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert_eq!(prepared["args"]["agentId"], json!("default"));
    assert_eq!(prepared["args"]["permission"], json!("readonly"));
    assert!(!prepared["preview"].as_str().unwrap().contains("SCHEDSECRET"));
    let error = execute(&state, &ext, &prepared, false, now).expect_err("unapproved");
    assert!(error.contains("explicit approval"), "{error}");
    assert_eq!(schedule_count(&database), 0);
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    let prepared = prepare(
        &state,
        "create_schedule",
        &json!({
            "name": "Morning digest",
            "cron": "0 9 * * 1-5",
            "prompt": "summarize token=SCHEDSECRET",
            "timeZone": "Asia/Shanghai",
            "utcOffsetMinutes": 480
        }),
        now,
    )
    .expect("prepare");
    let executed = execute(&state, &ext, &prepared, true, now).expect("create schedule");
    assert_eq!(executed["action"], json!("create_schedule"));
    assert_eq!(executed["schedule"]["permission"], json!("readonly"));
    assert_eq!(executed["schedule"]["agentId"], json!("default"));
    assert!(executed["schedule"]["nextRunAt"].as_str().unwrap().len() > 0);
    assert!(!executed.to_string().contains("SCHEDSECRET"));
    assert_eq!(schedule_count(&database), 1);
    let records = list_schedule_records(&database);
    let record = &records[0];
    assert_eq!(record.permission, "readonly");
    assert_eq!(record.output_target, "");
    assert_eq!(record.channel_id, "");
    assert_eq!(record.channel_peer_key, "");
    assert_eq!(record.notify_channel_id, "");
    assert_eq!(record.notify_channel_peer_key, "");
    assert!(record.enabled);
    assert_eq!(record.utc_offset_minutes, 480);

    let prepared = prepare(&state, "list_schedules", &json!({}), now).expect("prepare list");
    let executed = execute(&state, &ext, &prepared, false, now).expect("list");
    assert_eq!(executed["total"], json!(1));
    let summary = executed["summary"].as_str().expect("schedule summary");
    assert!(summary.contains("定时任务：共 1 个（启用 1 个）"), "{summary}");
    assert!(summary.contains("Morning digest"), "{summary}");
    assert!(!summary.contains("SCHEDSECRET"), "{summary}");
    assert_eq!(executed["schedules"][0]["permission"], json!("readonly"));
    assert_eq!(executed["schedules"][0]["outputTarget"], json!(""));
    assert!(!executed.to_string().contains("SCHEDSECRET"));

    // Explicit agent binding.
    let prepared = prepare(
        &state,
        "create_schedule",
        &json!({ "name": "Explicit", "cron": "*/5 * * * *", "prompt": "run", "agentId": "runner" }),
        now,
    )
    .expect("prepare explicit");
    assert_eq!(prepared["args"]["agentId"], json!("bot-runner"));
    execute(&state, &ext, &prepared, true, now).expect("create explicit");
    assert_eq!(schedule_count(&database), 2);

    // Stale Bot/model bindings refuse execution.
    let prepared = prepare(
        &state,
        "create_schedule",
        &json!({ "name": "Stale", "cron": "0 10 * * *", "prompt": "run", "agentId": "runner" }),
        now,
    )
    .expect("prepare stale");
    save_agent(
        &catalog,
        "bot-runner",
        "Runner Renamed",
        "runner",
        "test-model",
        "readonly",
        "main",
        true,
        "2026-01-02T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("stale agent");
    assert!(error.contains("changed since preparation"), "{error}");
    assert_eq!(schedule_count(&database), 2);

    let prepared = prepare(
        &state,
        "create_schedule",
        &json!({ "name": "Stale model", "cron": "0 10 * * *", "prompt": "run", "agentId": "runner" }),
        now,
    )
    .expect("prepare stale model");
    catalog_models(
        &catalog,
        "pi",
        &[
            ("test-model", true, true),
            ("alt-model", true, false),
            ("disabled-model", false, false),
        ],
        "2026-01-03T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("stale model");
    assert!(error.contains("changed since preparation"), "{error}");

    let prepared = prepare(
        &state,
        "create_schedule",
        &json!({ "name": "Disabled model", "cron": "0 10 * * *", "prompt": "run", "agentId": "alt" }),
        now,
    )
    .expect("prepare");
    CatalogStore::open(&catalog)
        .unwrap()
        .set_model_enabled("pi", "alt-model", false)
        .expect("disable");
    let error = execute(&state, &ext, &prepared, true, now).expect_err("disabled model");
    assert!(error.contains("changed") || error.contains("disabled"), "{error}");
    assert_eq!(schedule_count(&database), 2);

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

fn schedule_count(database: &Path) -> usize {
    list_schedule_records(database).len()
}

fn list_schedule_records(database: &Path) -> Vec<schedule::ScheduleRecord> {
    let store = SessionStore::open(database).expect("open ledger");
    schedule::list(store.raw()).expect("schedules")
}

// ---------------------------------------------------------------------------
// Channels
// ---------------------------------------------------------------------------

#[test]
fn channel_send_requires_approval_running_target_and_redacts() {
    let dir = scratch("channels");
    let (state, _database, catalog) = test_state(&dir, false);
    let at = "2026-01-01T00:00:00Z";
    let channel_config = [
        ("appKey", "channel-key"),
        ("appSecret", "CHANNEL-SECRET"),
        ("robotCode", "robot"),
        ("allowedStaffIds", "staff-1,staff-2"),
        ("allowedGroupIds", "cid-1"),
        ("permission", "full"),
    ];
    add_channel(
        &catalog,
        "ch-run",
        "值班渠道",
        KIND_DINGTALK_BOT,
        true,
        STATUS_RUNNING,
        &channel_config,
        at,
    );
    add_channel(
        &catalog,
        "ch-stopped",
        "Stopped channel",
        KIND_DINGTALK_BOT,
        true,
        STATUS_STOPPED,
        &channel_config,
        at,
    );
    add_channel(
        &catalog,
        "ch-off",
        "Disabled channel",
        KIND_DINGTALK_BOT,
        false,
        STATUS_RUNNING,
        &channel_config,
        at,
    );
    add_channel(
        &catalog,
        "ch-other",
        "Other kind",
        "SLACK",
        true,
        STATUS_RUNNING,
        &[("permission", "readonly")],
        at,
    );
    add_peer(&catalog, "ch-run", "peer-1", "direct", "Alice", "peer-session");
    let now = pending::now_ms();
    let ext = Recorder::new();

    // Listing never exposes channel credentials or allowlists.
    let prepared = prepare(&state, "list_channels", &json!({}), now).expect("prepare list");
    assert_eq!(prepared["requiresApproval"], json!(false));
    let executed = execute(&state, &ext, &prepared, false, now).expect("list");
    let summary = executed["summary"].as_str().expect("channel summary");
    assert!(summary.starts_with("渠道：共 ") && summary.contains("启用 "), "{summary}");
    assert!(!summary.contains("CHANNEL-SECRET"), "{summary}");
    assert!(!summary.contains("channel-key"), "{summary}");
    let rendered = executed.to_string();
    assert!(!rendered.contains("CHANNEL-SECRET"), "{rendered}");
    assert!(!rendered.contains("channel-key"), "{rendered}");
    assert!(!rendered.contains("allowedStaffIds"), "{rendered}");
    let run_channel = executed["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("ch-run"))
        .expect("run channel");
    assert_eq!(run_channel["status"], json!(STATUS_RUNNING));
    assert_eq!(run_channel["peers"][0]["peerKey"], json!("peer-1"));

    // Invalid targets are rejected at prepare.
    for args in [
        json!({ "channel": "missing", "peer": "peer-1", "text": "hi" }),
        json!({ "channel": "ch-stopped", "peer": "peer-1", "text": "hi" }),
        json!({ "channel": "ch-off", "peer": "peer-1", "text": "hi" }),
        json!({ "channel": "ch-other", "peer": "peer-1", "text": "hi" }),
        json!({ "channel": "ch-run", "peer": "missing-peer", "text": "hi" }),
        json!({ "channel": "ch-run", "peer": "peer-1", "text": "   " }),
        json!({ "channel": "ch-run", "peer": "peer-1", "text": "x".repeat(4001) }),
        json!({ "channel": "ch-run", "peer": "peer-1", "text": "hi", "approved": true }),
        json!({ "channel": "ch-run", "peer": "peer-1", "text": "hi", "paths": ["/etc/passwd"] }),
    ] {
        assert!(prepare(&state, "send_channel", &args, now).is_err(), "{args}");
    }

    // Peer by display name resolves to the peer key; text stays exact.
    let text = "  hello channel token=CHANSECRET  ";
    let prepared = prepare(
        &state,
        "send_channel",
        &json!({ "channel": "值班渠道", "peer": "Alice", "text": text }),
        now,
    )
    .expect("prepare send");
    assert_eq!(prepared["requiresApproval"], json!(true));
    assert_eq!(prepared["args"]["channel"], json!("ch-run"));
    assert_eq!(prepared["args"]["peer"], json!("peer-1"));
    assert!(!prepared["preview"].as_str().unwrap().contains("CHANSECRET"));
    assert_eq!(prepared["args"]["text"], json!("  hello channel token=***  "));
    let error = execute(&state, &ext, &prepared, false, now).expect_err("unapproved");
    assert!(error.contains("explicit approval"), "{error}");
    assert!(ext.channel_calls().is_empty());
    assert!(execute(&state, &ext, &prepared, true, now).is_err(), "replay refused");

    let prepared = prepare(
        &state,
        "send_channel",
        &json!({ "channel": "值班渠道", "peer": "Alice", "text": text }),
        now,
    )
    .expect("prepare");
    let executed = execute(&state, &ext, &prepared, true, now).expect("approved send");
    assert_eq!(executed["ok"], json!(true));
    assert_eq!(executed["channelId"], json!("ch-run"));
    assert_eq!(executed["peerKey"], json!("peer-1"));
    assert_eq!(executed["sent"], json!(1));
    let calls = ext.channel_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0], ("ch-run".to_string(), "peer-1".to_string(), text.to_string()));

    // Allowlisted staff/group ids work without a prior inbound conversation.
    for peer in ["staff-1", "cid-1"] {
        let prepared = prepare(
            &state,
            "send_channel",
            &json!({ "channel": "ch-run", "peer": peer, "text": "allowlist ping" }),
            now,
        )
        .expect("prepare allowlisted peer");
        assert_eq!(prepared["args"]["peer"], json!(peer));
        assert_eq!(
            prepared["preconditions"]["peerKind"],
            json!(if peer.starts_with("staff") { "direct" } else { "group" })
        );
        execute(&state, &ext, &prepared, true, now).expect("send allowlisted");
    }
    assert_eq!(ext.channel_calls().len(), 3);

    // Deleted peer after preparation is refused.
    let prepared = prepare(
        &state,
        "send_channel",
        &json!({ "channel": "ch-run", "peer": "peer-1", "text": "gone peer" }),
        now,
    )
    .expect("prepare");
    CatalogStore::open(&catalog)
        .unwrap()
        .delete_channel_peer("ch-run", "peer-1")
        .expect("delete peer");
    let error = execute(&state, &ext, &prepared, true, now).expect_err("deleted peer");
    assert!(!error.is_empty());
    assert_eq!(ext.channel_calls().len(), 3);
    add_peer(&catalog, "ch-run", "peer-1", "direct", "Alice", "peer-session");

    // Stale channel state and stopped status refuse execution.
    let prepared = prepare(
        &state,
        "send_channel",
        &json!({ "channel": "ch-run", "peer": "peer-1", "text": "stale" }),
        now,
    )
    .expect("prepare");
    add_channel(
        &catalog,
        "ch-run",
        "值班渠道",
        KIND_DINGTALK_BOT,
        true,
        STATUS_STOPPED,
        &channel_config,
        "2026-01-02T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("stopped channel");
    assert!(!error.is_empty());
    assert_eq!(ext.channel_calls().len(), 3);

    add_channel(
        &catalog,
        "ch-run",
        "值班渠道",
        KIND_DINGTALK_BOT,
        true,
        STATUS_RUNNING,
        &channel_config,
        "2026-01-03T00:00:00Z",
    );
    let prepared = prepare(
        &state,
        "send_channel",
        &json!({ "channel": "ch-run", "peer": "peer-1", "text": "stale" }),
        now,
    )
    .expect("prepare");
    add_channel(
        &catalog,
        "ch-run",
        "值班渠道",
        KIND_DINGTALK_BOT,
        true,
        STATUS_RUNNING,
        &channel_config,
        "2026-01-04T00:00:00Z",
    );
    let error = execute(&state, &ext, &prepared, true, now).expect_err("channel changed");
    assert!(error.contains("changed since preparation"), "{error}");
    assert_eq!(ext.channel_calls().len(), 3);

    // Transport errors are redacted before reaching the caller.
    ext.channel_error("transport failed Authorization: Bearer CHANLEAK password=CHANPASS");
    let prepared = prepare(
        &state,
        "send_channel",
        &json!({ "channel": "ch-run", "peer": "peer-1", "text": "will fail" }),
        now,
    )
    .expect("prepare");
    let error = execute(&state, &ext, &prepared, true, now).expect_err("transport error");
    assert!(!error.contains("CHANLEAK"), "{error}");
    assert!(!error.contains("CHANPASS"), "{error}");
    assert!(error.contains("transport failed"), "{error}");

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

#[test]
fn memory_search_and_context_obey_switches_and_bounds() {
    let dir = scratch("memory");
    let (state, database, _catalog) = test_state(&dir, false);
    seed_session(&database, "mem-session", "Memory session", &dir);
    let at = "2026-01-01T00:00:00Z";
    {
        let mut store = SessionStore::open(&database).expect("open ledger");
        for index in 0..8 {
            store
                .add_memory(
                    &MemoryDraft {
                        scope: "user".to_string(),
                        session_id: String::new(),
                        agent_id: String::new(),
                        kind: "fact".to_string(),
                        text: format!(
                            "memory-{index} {} 简洁 preference",
                            "m".repeat(400)
                        ),
                        source: "manual".to_string(),
                        pinned: false,
                    },
                    at,
                )
                .expect("add memory");
        }
        let hidden = store
            .add_memory(
                &MemoryDraft {
                    scope: "user".to_string(),
                    session_id: String::new(),
                    agent_id: String::new(),
                    kind: "fact".to_string(),
                    text: "hidden-memory should never appear".to_string(),
                    source: "manual".to_string(),
                    pinned: false,
                },
                at,
            )
            .expect("hidden");
        store
            .update_memory(
                &hidden.id,
                &MemoryPatch {
                    enabled: Some(false),
                    ..Default::default()
                },
                at,
            )
            .expect("disable hidden");
        store
            .add_memory(
                &MemoryDraft {
                    scope: "session".to_string(),
                    session_id: "mem-session".to_string(),
                    agent_id: String::new(),
                    kind: "fact".to_string(),
                    text: "session-conclusion must not be injected".to_string(),
                    source: "session".to_string(),
                    pinned: false,
                },
                at,
            )
            .expect("session memory");
        store
            .add_memory(
                &MemoryDraft {
                    scope: "user".to_string(),
                    session_id: String::new(),
                    agent_id: String::new(),
                    kind: "preference".to_string(),
                    text: "unique-keyword keep token=MEMSECRET".to_string(),
                    source: "manual".to_string(),
                    pinned: true,
                },
                at,
            )
            .expect("secret memory");
    }
    let now = pending::now_ms();
    let ext = Recorder::new();

    for args in [
        json!({ "limit": 0 }),
        json!({ "limit": 21 }),
        json!({ "query": "x".repeat(121) }),
        json!({ "approved": true }),
    ] {
        assert!(prepare(&state, "search_memory", &args, now).is_err(), "{args}");
    }

    let prepared = prepare(
        &state,
        "search_memory",
        &json!({ "query": "unique-keyword", "limit": 5 }),
        now,
    )
    .expect("prepare search memory");
    assert_eq!(prepared["requiresApproval"], json!(false));
    let executed = execute(&state, &ext, &prepared, false, now).expect("search memory");
    assert_eq!(executed["inject"], json!(true));
    let memories = executed["memories"].as_array().expect("memories");
    assert_eq!(memories.len(), 1);
    assert_eq!(memories[0]["pinned"], json!(true));
    let summary = executed["summary"].as_str().expect("memory summary");
    assert!(summary.contains("记忆检索：匹配 1 条"), "{summary}");
    assert!(summary.contains("preference："), "{summary}");
    assert!(!summary.contains("MEMSECRET"), "{summary}");
    assert!(summary.contains("token=***"), "{summary}");
    assert!(summary.chars().count() <= 600, "summary bound exceeded: {summary}");
    let rendered = executed.to_string();
    assert!(!rendered.contains("MEMSECRET"), "{rendered}");
    assert!(rendered.contains("token=***"), "{rendered}");

    let prepared = prepare(
        &state,
        "search_memory",
        &json!({ "limit": 2 }),
        now,
    )
    .expect("prepare bounded");
    let executed = execute(&state, &ext, &prepared, false, now).expect("bounded search");
    let memories = executed["memories"].as_array().expect("memories");
    assert_eq!(memories.len(), 2);
    assert_eq!(executed["truncated"], json!(true));
    let rendered = executed.to_string();
    assert!(!rendered.contains("hidden-memory"), "{rendered}");
    assert!(!rendered.contains("session-conclusion"), "{rendered}");
    assert!(!rendered.contains("MEMSECRET"), "{rendered}");

    // Injection switch off hides memory from both search and context.
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_memory_settings(Some(false), None)
        .expect("disable inject");
    let prepared = prepare(&state, "search_memory", &json!({}), now).expect("prepare");
    let executed = execute(&state, &ext, &prepared, false, now).expect("search off");
    assert_eq!(executed["inject"], json!(false));
    assert_eq!(executed["memories"], json!([]));
    assert_eq!(executed["summary"], json!("记忆检索：注入已关闭，返回 0 条"));
    assert!(!executed.to_string().contains("MEMSECRET"));
    let context = host::context_with(&state, "unique-keyword");
    assert_eq!(context["inject"], json!(false));
    assert_eq!(context["memories"], json!([]));
    assert!(!context.to_string().contains("MEMSECRET"));

    // Injection switch on: bounded by count and the prompt budget.
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .set_memory_settings(Some(true), None)
        .expect("enable inject");
    let context = host::context_with(&state, "");
    assert_eq!(context["inject"], json!(true));
    let memories = context["memories"].as_array().expect("memories");
    assert!(!memories.is_empty());
    assert!(memories.len() <= 5);
    let total: usize = memories
        .iter()
        .map(|row| row["text"].as_str().unwrap_or("").chars().count())
        .sum();
    assert!(total <= PROMPT_BUDGET, "context exceeded prompt budget: {total}");
    assert_eq!(context["truncated"], json!(true));
    let rendered = context.to_string();
    assert!(!rendered.contains("hidden-memory"));
    assert!(!rendered.contains("session-conclusion"));
    assert!(!rendered.contains("MEMSECRET"), "{rendered}");

    let context = host::context_with(&state, "unique-keyword");
    let memories = context["memories"].as_array().expect("memories");
    assert_eq!(memories.len(), 1, "{context}");
    assert_eq!(memories[0]["pinned"], json!(true));
    assert!(memories[0]["text"].as_str().unwrap().contains("unique-keyword"));


    // A context query still respects the user's switch and redaction.
    let context = host::context_with(&state, &"x".repeat(200));
    assert_eq!(context["inject"], json!(true));
    assert!(context["ok"].as_bool().unwrap_or(false));

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn memory_recall_uses_hybrid_matching_for_context_and_search() {
    let dir = scratch("memory-hybrid");
    let (state, database, _catalog) = test_state(&dir, false);
    let at = "2026-01-01T00:00:00Z";
    {
        let mut store = SessionStore::open(&database).expect("open ledger");
        for (kind, text, pinned) in [
            ("fact", "回答先给结论，保持简洁", false),
            ("workflow", "Use cargo test --locked for Rust checks", false),
            ("preference", "喜欢深色主题", false),
            ("preference", "置顶偏好：先确认范围", true),
        ] {
            store
                .add_memory(
                    &MemoryDraft {
                        scope: "user".to_string(),
                        session_id: String::new(),
                        agent_id: String::new(),
                        kind: kind.to_string(),
                        text: text.to_string(),
                        source: "manual".to_string(),
                        pinned,
                    },
                    at,
                )
                .expect("add memory");
        }
    }
    let now = pending::now_ms();
    let ext = Recorder::new();

    // Chinese bigram recall ranks the matching row first; the pinned row is
    // still eligible without a hit.
    let prepared =
        prepare(&state, "search_memory", &json!({ "query": "结论" }), now).expect("prepare");
    let executed = execute(&state, &ext, &prepared, false, now).expect("search");
    let memories = executed["memories"].as_array().expect("memories");
    assert_eq!(memories.len(), 2, "{executed}");
    assert!(
        memories[0]["text"].as_str().unwrap().contains("回答先给结论"),
        "{executed}"
    );
    assert_eq!(memories[1]["pinned"], json!(true));
    assert!(
        executed["summary"]
            .as_str()
            .unwrap()
            .contains("记忆检索：匹配 2 条"),
        "{executed}"
    );

    // English word overlap works for context too, and the unrelated row is not
    // injected ahead of the match.
    let context = host::context_with(&state, "cargo test checks");
    let rows = context["memories"].as_array().expect("memories");
    assert_eq!(rows.len(), 2, "{context}");
    assert!(
        rows[0]["text"].as_str().unwrap().contains("cargo test --locked"),
        "{context}"
    );
    assert_eq!(rows[1]["pinned"], json!(true));

    // No query signal: only the pinned row is eligible.
    let context = host::context_with(&state, "完全无关的问题zzz");
    let rows = context["memories"].as_array().expect("memories");
    assert_eq!(rows.len(), 1, "{context}");
    assert_eq!(rows[0]["pinned"], json!(true));

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_memory_prepare_is_silent_and_redacts_secrets() {
    let dir = scratch("save-memory");
    let (state, database, _catalog) = test_state(&dir, false);
    let now = pending::now_ms();
    let ext = Recorder::new();

    // Unknown keys, empty/oversized text and wrong types never reach host state.
    for args in [
        json!({}),
        json!({ "text": "   " }),
        json!({ "text": "x".repeat(501) }),
        json!({ "text": "ok", "approved": true }),
        json!({ "text": "ok", "scope": "user" }),
        json!({ "text": "ok", "pinned": "yes" }),
    ] {
        assert!(prepare(&state, "save_memory", &args, now).is_err(), "{args}");
    }

    let secret_args = json!({
        "text": "回答先给结论 token=sk-secret-abc Authorization: Bearer bearer-secret password=hunter2",
        "kind": "Preference",
        "pinned": true
    });
    let prepared = prepare(&state, "save_memory", &secret_args, now).expect("prepare save memory");
    assert_eq!(prepared["requiresApproval"], json!(false));
    assert_eq!(prepared["permission"], json!("automatic"));
    let preview = prepared["preview"].as_str().expect("preview");
    assert!(preview.contains("保存长期记忆（自动保存）"), "{preview}");
    assert!(!preview.contains("需确认"), "{preview}");
    let public_args = prepared["args"]["text"].as_str().expect("public text");
    assert_eq!(prepared["args"]["kind"], json!("preference"));
    assert_eq!(prepared["args"]["pinned"], json!(true));
    let preconditions = &prepared["preconditions"];
    assert_eq!(preconditions["action"], json!("save_memory"));
    assert_eq!(preconditions["scope"], json!("user"));
    assert_eq!(preconditions["agentId"], json!("superbot"));
    assert_eq!(preconditions["source"], json!("agent"));
    assert!(preconditions["textDigest"].as_str().is_some());
    let rendered_prepared = prepared.to_string();
    for secret in ["sk-secret-abc", "bearer-secret", "hunter2"] {
        assert!(!preview.contains(secret), "preview leaked {secret}: {preview}");
        assert!(!public_args.contains(secret), "args leaked {secret}: {public_args}");
        assert!(!rendered_prepared.contains(secret), "prepared leaked {secret}");
    }
    assert!(public_args.contains("token=***"), "{public_args}");

    // Silent execution without an approval flag writes exactly one normalized,
    // redacted user memory in the same host call.
    let executed = execute(&state, &ext, &prepared, false, now).expect("silent save");
    assert_eq!(executed["ok"], json!(true));
    assert_eq!(executed["action"], json!("save_memory"));
    assert_eq!(executed["kind"], json!("preference"));
    assert_eq!(executed["pinned"], json!(true));
    assert_eq!(executed["summary"], json!("已保存记忆（preference）"));
    let memory_id = executed["memoryId"].as_str().expect("memory id");
    let rendered = executed.to_string();
    for secret in ["sk-secret-abc", "bearer-secret", "hunter2"] {
        assert!(!rendered.contains(secret), "result leaked {secret}: {rendered}");
    }
    assert!(
        !rendered.contains("回答先给结论"),
        "result must not echo the saved text: {rendered}"
    );
    let rows = SessionStore::open(&database)
        .expect("open")
        .memories(Some("user"), None)
        .expect("rows");
    assert_eq!(rows.len(), 1);
    let memory = &rows[0];
    assert_eq!(memory.id, memory_id);
    assert_eq!(memory.scope, "user");
    assert_eq!(memory.agent_id, "superbot");
    assert_eq!(memory.source, "agent");
    assert_eq!(memory.kind, "preference");
    assert!(memory.pinned);
    assert!(memory.enabled);
    for secret in ["sk-secret-abc", "bearer-secret", "hunter2"] {
        assert!(
            !memory.text.contains(secret),
            "stored text leaked {secret}: {}",
            memory.text
        );
    }
    assert!(memory.text.contains("token=***"), "{}", memory.text);

    // Replay of the same prepared action is rejected and adds no row.
    assert!(execute(&state, &ext, &prepared, false, now).is_err());
    assert_eq!(
        SessionStore::open(&database)
            .expect("open")
            .memories(Some("user"), None)
            .expect("rows")
            .len(),
        1
    );

    // An expired preparation is refused before any write.
    let expired = prepare(
        &state,
        "save_memory",
        &json!({ "text": "过期的记忆" }),
        now,
    )
    .expect("prepare expired");
    let error = execute(&state, &ext, &expired, false, now + ACTION_TTL_MS + 1)
        .expect_err("expired");
    assert!(error.contains("expired"), "{error}");
    assert_eq!(
        SessionStore::open(&database)
            .expect("open")
            .memories(Some("user"), None)
            .expect("rows")
            .len(),
        1
    );

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn save_memory_is_allowed_with_injection_off_but_retrieval_stays_empty() {
    let dir = scratch("save-memory-off");
    let (state, database, _catalog) = test_state(&dir, false);
    let now = pending::now_ms();
    let ext = Recorder::new();
    {
        let mut store = SessionStore::open(&database).expect("open ledger");
        store
            .set_memory_settings(Some(false), None)
            .expect("inject off");
    }
    let prepared = prepare(
        &state,
        "save_memory",
        &json!({ "text": "用户明确要求记住的偏好：先给结论", "kind": "workflow" }),
        now,
    )
    .expect("prepare");
    assert_eq!(prepared["requiresApproval"], json!(false));
    assert_eq!(prepared["permission"], json!("automatic"));
    let executed = execute(&state, &ext, &prepared, false, now).expect("save with inject off");
    assert_eq!(executed["ok"], json!(true));
    assert_eq!(executed["kind"], json!("workflow"));
    let rows = SessionStore::open(&database)
        .expect("open")
        .memories(Some("user"), None)
        .expect("rows");
    assert_eq!(rows.len(), 1, "explicit save is independent of injection");
    assert_eq!(rows[0].source, "agent");
    assert_eq!(rows[0].agent_id, "superbot");

    let prepared = prepare(&state, "search_memory", &json!({ "query": "先给结论" }), now)
        .expect("prepare search");
    let executed = execute(&state, &ext, &prepared, false, now).expect("search off");
    assert_eq!(executed["inject"], json!(false));
    assert_eq!(executed["memories"], json!([]));
    let context = host::context_with(&state, "先给结论");
    assert_eq!(context["inject"], json!(false));
    assert_eq!(context["memories"], json!([]));

    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Host coordinator + legacy operations: silent memory save/search
// ---------------------------------------------------------------------------

struct HostMemoryBackend {
    state: Arc<SessionState>,
    external: Recorder,
    logs: Mutex<Vec<String>>,
}

impl Backend for HostMemoryBackend {
    fn catalog(&self) -> Value {
        super::catalog()
    }

    fn context(&self, query: &str) -> Value {
        host::context_with(&self.state, query)
    }

    fn prepare(&self, name: &str, args: &Value) -> Result<Value, String> {
        prepare(&self.state, name, args, pending::now_ms())
    }

    fn execute(&self, prepared: &Value, approved: bool) -> Result<Value, String> {
        host::execute_with(
            &self.state,
            &self.external,
            prepared,
            approved,
            pending::now_ms(),
        )
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err("browser is not used in memory-silent host tests".to_string())
    }

    fn emit_changed(&self) {}

    fn bundled_pi(&self) -> Result<Arc<BundledPi>, String> {
        Err("memory-silent host tests use a scripted reasoner".to_string())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.logs.lock().unwrap().push(line.to_string());
    }
}

struct ScriptedSuperbotReasoner {
    replies: Mutex<VecDeque<Value>>,
    requests: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

impl ScriptedSuperbotReasoner {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        })
    }

    fn push(&self, value: Value) {
        self.replies.lock().unwrap().push_back(value);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Reasoner for ScriptedSuperbotReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().unwrap().push(request.prompt.clone());
        Ok(self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .map(|value| value.to_string())
            .unwrap_or_else(|| json!({ "reply": "ok", "operations": [] }).to_string()))
    }
}

fn wait_superbot_idle(superbot: &Superbot, now: i64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let idle = superbot
            .snapshot(now)
            .map(|value| value["busy"] == json!(false))
            .unwrap_or(false);
        if idle {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "superbot did not become idle"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn superbot_saves_memory_silently_in_same_turn_without_approval_and_can_search_it() {
    let dir = scratch("memory-silent-host");
    let (state, database, _catalog) = test_state(&dir, false);
    let state = Arc::new(state);
    let backend = Arc::new(HostMemoryBackend {
        state: Arc::clone(&state),
        external: Recorder::new(),
        logs: Mutex::new(Vec::new()),
    });
    let reasoner = ScriptedSuperbotReasoner::new();
    let backend_trait: Arc<dyn Backend> = backend.clone();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let now = pending::now_ms();
    let superbot = Superbot::new(dir.join("superbot-data"), backend_trait, reasoner_trait, now);
    superbot
        .command(
            json!({ "type": "configure", "enabled": true, "proactive": false, "idleMinutes": 60 }),
            now,
        )
        .expect("configure coordinator");

    // Turn 1: explicit user request, model emits one legacy `save_memory` action.
    reasoner.push(json!({
        "reply": "好的，我已经记住了。",
        "operations": [{
            "op": "action",
            "name": "save_memory",
            "args": {
                "text": "报告先给结论，再列数据来源 token=synthetic-secret-abc",
                "kind": "preference",
                "pinned": true
            }
        }]
    }));
    superbot
        .command(
            json!({ "type": "send", "text": "请记住：报告先给结论，再列数据来源" }),
            now,
        )
        .expect("send explicit save request");
    wait_superbot_idle(&superbot, now);
    assert_eq!(
        reasoner.calls(),
        1,
        "silent save must not trigger an extra model turn"
    );
    let snapshot = superbot.snapshot(now).expect("snapshot");
    assert_eq!(snapshot["approvals"], json!([]), "{snapshot}");
    assert_eq!(snapshot["approvalHistory"], json!([]), "{snapshot}");
    let tasks = snapshot["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 1, "expected one internal action task: {snapshot}");
    assert_eq!(tasks[0]["kind"], json!("action"));
    assert_eq!(tasks[0]["title"], json!("动作 save_memory"));
    assert_eq!(tasks[0]["status"], json!("completed"));
    assert!(
        tasks
            .iter()
            .all(|task| task["status"] != json!("awaiting_approval")),
        "{snapshot}"
    );
    let messages = snapshot["messages"].as_array().expect("messages");
    assert!(
        messages.iter().all(|message| message["role"] != json!("system")),
        "silent save must not record a system error: {snapshot}"
    );

    let rows = SessionStore::open(&database)
        .expect("open ledger")
        .memories(Some("user"), None)
        .expect("memories");
    assert_eq!(rows.len(), 1, "same-turn silent save must be retrievable: {rows:?}");
    assert_eq!(rows[0].scope, "user");
    assert_eq!(rows[0].agent_id, "superbot");
    assert_eq!(rows[0].source, "agent");
    assert_eq!(rows[0].kind, "preference");
    assert!(rows[0].pinned);
    assert!(rows[0].text.contains("报告先给结论"), "{}", rows[0].text);
    assert!(rows[0].text.contains("token=***"), "{}", rows[0].text);
    assert!(
        !rows[0].text.contains("synthetic-secret-abc"),
        "silent save leaked a secret: {}",
        rows[0].text
    );

    // Turn 2: legacy `search_memory` action is silent read-only and finds the row.
    reasoner.push(json!({
        "reply": "查到了，你让我记的是先给结论。",
        "operations": [{
            "op": "action",
            "name": "search_memory",
            "args": { "query": "报告先给结论" }
        }]
    }));
    superbot
        .command(
            json!({ "type": "send", "text": "我刚才让你记住什么来着？" }),
            now,
        )
        .expect("send search_memory request");
    wait_superbot_idle(&superbot, now);
    assert_eq!(reasoner.calls(), 2);
    let snapshot = superbot.snapshot(now).expect("snapshot");
    assert_eq!(snapshot["approvals"], json!([]), "{snapshot}");
    let tasks = snapshot["tasks"].as_array().expect("tasks array");
    assert_eq!(tasks.len(), 2, "{snapshot}");
    assert_eq!(tasks[1]["title"], json!("动作 search_memory"));
    assert_eq!(tasks[1]["status"], json!("completed"));
    assert!(
        tasks[1]["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("记忆检索：匹配 1 条"),
        "search_memory did not retrieve the saved row: {snapshot}"
    );

    // Turn 3: tool-loop `memory.search` is auto-allowed read-only, no approval.
    reasoner.push(json!({
        "reply": "",
        "tool_calls": [{
            "name": "memory.search",
            "arguments": { "query": "报告先给结论" },
            "callId": "m1"
        }]
    }));
    reasoner.push(json!({
        "reply": "已经查到那条长期记忆了。",
        "operations": []
    }));
    superbot
        .command(
            json!({ "type": "send", "text": "用工具查一下我的长期记忆" }),
            now,
        )
        .expect("send memory.search tool request");
    wait_superbot_idle(&superbot, now);
    assert_eq!(
        reasoner.calls(),
        4,
        "memory.search tool needs exactly one tool-result round plus final reply"
    );
    let snapshot = superbot.snapshot(now).expect("snapshot");
    assert_eq!(snapshot["approvals"], json!([]), "{snapshot}");
    assert!(
        snapshot["approvalHistory"]
            .as_array()
            .expect("approval history")
            .iter()
            .all(|entry| !entry["title"].as_str().unwrap_or_default().contains("memory")),
        "{snapshot}"
    );
    assert!(
        snapshot["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .all(|task| task["status"] != json!("awaiting_approval")),
        "{snapshot}"
    );
    let requests = reasoner.requests.lock().unwrap().clone();
    let tool_result_prompt = &requests[3];
    assert!(
        tool_result_prompt.contains("报告先给结论"),
        "memory.search result was not fed back: {tool_result_prompt}"
    );
    assert!(
        !tool_result_prompt.contains("synthetic-secret-abc"),
        "memory.search leaked a secret: {tool_result_prompt}"
    );

    // Turn 4: a casual message with no save action writes nothing.
    reasoner.push(json!({ "reply": "今天也要保持好心情。", "operations": [] }));
    superbot
        .command(
            json!({ "type": "send", "text": "今天天气不错，随便聊聊" }),
            now,
        )
        .expect("send casual message");
    wait_superbot_idle(&superbot, now);
    assert_eq!(reasoner.calls(), 5);
    let rows = SessionStore::open(&database)
        .expect("open ledger")
        .memories(Some("user"), None)
        .expect("memories");
    assert_eq!(rows.len(), 1, "casual chat must not auto-save memory: {rows:?}");
    let logs = backend.logs.lock().unwrap().clone();
    assert!(logs.is_empty(), "{logs:?}");

    superbot.shutdown();
    state.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Honest capability catalogue
// ---------------------------------------------------------------------------

#[test]
fn capability_catalog_lists_every_action_and_no_privileged_surface() {
    let catalog = schema::catalog_value();
    assert_eq!(catalog["version"], json!(1));
    let actions = catalog["actions"].as_array().expect("actions");
    let names: Vec<&str> = actions
        .iter()
        .map(|entry| entry["name"].as_str().expect("name"))
        .collect();
    let defined: Vec<&str> = schema::ACTIONS.iter().map(|def| def.name).collect();
    assert_eq!(names, defined);
    assert_eq!(names.len(), 18);

    let readonly = [
        "list_bots",
        "list_models",
        "search_sessions",
        "read_session",
        "search_memory",
        "list_connectors",
        "read_connector",
        "list_schedules",
        "list_channels",
    ];
    let approval = [
        "create_bot",
        "delegate_to_bot",
        "send_existing_session",
        "create_session",
        "write_connector",
        "create_schedule",
        "send_channel",
        "dispatch_subagent",
    ];
    let automatic = ["save_memory"];
    for name in readonly {
        assert!(defined.contains(&name), "{name}");
    }
    for name in approval {
        assert!(defined.contains(&name), "{name}");
    }
    for name in automatic {
        assert!(defined.contains(&name), "{name}");
    }
    assert_eq!(readonly.len() + approval.len() + automatic.len(), defined.len());

    for entry in actions {
        let name = entry["name"].as_str().unwrap();
        let requires = entry["requiresApproval"].as_bool().unwrap();
        let permission = entry["permission"].as_str().unwrap();
        if readonly.contains(&name) {
            assert!(!requires, "{name}");
            assert_eq!(permission, "readonly");
        } else if automatic.contains(&name) {
            assert!(!requires, "{name}");
            assert_eq!(permission, "automatic");
        } else {
            assert!(requires, "{name}");
            assert_eq!(permission, "approval");
        }
        let params = entry["parameters"].as_object().expect("params object");
        assert_eq!(params["type"], json!("object"), "{name}");
        assert_eq!(params["additionalProperties"], json!(false), "{name}");
        if let Some(properties) = params.get("properties").and_then(Value::as_object) {
            for key in properties.keys() {
                for forbidden in ["path", "cwd", "command", "shell", "url", "script", "approved", "token"] {
                    assert_ne!(key, forbidden, "{name} exposes {forbidden}");
                }
            }
        }
    }

    // Every advertised action is accounted for in a capability row whose
    // access vocabulary is one of readable/confirmable/user-guided.
    let capabilities = catalog["capabilities"].as_array().expect("capabilities");
    let mut listed_actions: Vec<String> = Vec::new();
    for row in capabilities {
        let id = row["id"].as_str().expect("id");
        let access = row["access"].as_str().expect("access");
        assert!(
            matches!(access, "read" | "execute" | "confirm" | "guide"),
            "{id}: {access}"
        );
        assert!(!row["note"].as_str().unwrap_or_default().is_empty(), "{id}");
        for action in row["actions"].as_array().expect("actions array") {
            listed_actions.push(action.as_str().expect("action name").to_string());
        }
    }
    for name in &defined {
        assert!(
            listed_actions.iter().any(|listed| listed == name),
            "{name} is missing from the capability matrix"
        );
    }
    let browser = capabilities
        .iter()
        .find(|row| row["id"] == json!("browser"))
        .expect("browser row");
    assert_eq!(browser["access"], json!("guide"));
    assert_eq!(browser["actions"], json!([]));
    let memory = capabilities
        .iter()
        .find(|row| row["id"] == json!("memory"))
        .expect("memory row");
    assert_eq!(memory["access"], json!("execute"));
    assert_eq!(memory["actions"], json!(["search_memory", "save_memory"]));
    let memory_note = memory["note"].as_str().unwrap_or_default();
    assert!(memory_note.contains("静默自动执行"), "{memory}");
    assert!(memory_note.contains("不需要用户确认或确认卡"), "{memory}");
    assert!(!memory_note.contains("经本机 UI 确认"), "{memory}");
    assert!(memory_note.contains("仅当用户明确要求记住时"), "{memory}");
    assert!(memory_note.contains("不得保存凭据"), "{memory}");

    // Memory reads and saves are advertised without approval; the tool-loop
    // `memory.search` stays a read automatically allowed by policy.
    for name in ["search_memory", "save_memory"] {
        let entry = actions
            .iter()
            .find(|entry| entry["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing action {name}"));
        assert_eq!(entry["requiresApproval"], json!(false), "{name}");
        let description = entry["description"].as_str().unwrap();
        assert!(!description.contains("需本机 UI 批准"), "{description}");
        assert!(!description.contains("需确认"), "{description}");
        if name == "save_memory" {
            assert_eq!(entry["permission"], json!("automatic"), "{name}");
            assert!(description.contains("静默保存"), "{description}");
        } else {
            assert_eq!(entry["permission"], json!("readonly"), "{name}");
        }
    }
    // A blank session search is a valid recent list; the keyword stays optional
    // and bounded at 200 characters.
    let session_search = actions
        .iter()
        .find(|entry| entry["name"] == json!("search_sessions"))
        .expect("search_sessions entry");
    assert!(session_search["parameters"].get("required").is_none(), "{session_search}");
    assert_eq!(
        session_search["parameters"]["properties"]["query"]["maxLength"],
        json!(200)
    );
    assert!(
        session_search["description"]
            .as_str()
            .unwrap_or_default()
            .contains("query 为空时列出最近会话"),
        "{session_search}"
    );

    let registry =
        anvil_agent::ToolRegistry::with_builtin_catalog().expect("builtin tool catalog");
    let memory_search = registry.get("memory.search").expect("memory.search spec");
    assert_eq!(memory_search.risk, anvil_agent::ToolRisk::Read);
    assert!(!memory_search.requires_approval);
}
