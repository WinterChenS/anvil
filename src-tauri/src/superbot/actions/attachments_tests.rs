//! Real session artifacts -> bounded `read_session` attachment cards.
//!
//! Uses an isolated SQLite ledger and synthetic workspace files only.

use std::path::{Path, PathBuf};

use anvil_session::model::EventKind;
use anvil_session::store::NewSession;
use anvil_session::Store as SessionStore;
use serde_json::{Value, json};

use super::host::{self, External};
use super::pending::{self, ACTION_TTL_MS};
use crate::session::SessionState;

struct NoExternal;

impl External for NoExternal {
    fn call_connector(&self, _connector_id: &str, _tool: &str, _params: &Value) -> Value {
        json!({ "ok": false, "error": "test: no external calls" })
    }

    fn push_channel(
        &self,
        _channel_id: &str,
        _peer_key: &str,
        _text: &str,
    ) -> Result<usize, String> {
        Err("test: no external calls".to_string())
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
            "superbot-attachments-{label}-{}-{stamp}",
            std::process::id()
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn session_state(dir: &Path) -> SessionState {
    let database = dir.join("sessions.sqlite");
    let catalog = dir.join("catalog.sqlite");
    let state = SessionState::new(database, dir.join("state"), catalog);
    state.set_pi(&Err("test: no runtime".to_string()));
    state
}

fn seed_session(database: &Path, id: &str, project: &str) -> i64 {
    let mut store = SessionStore::open(database).expect("open ledger");
    store
        .create_session(&NewSession {
            id,
            runtime_id: "pi",
            title: "artifact session",
            model: "test-model",
            project_path: project,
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
        .expect("session_started");
    SessionStore::open(database)
        .expect("open ledger")
        .latest_seq(id)
        .expect("latest seq")
}

fn append_write(database: &Path, id: &str, run_id: &str, path: &str) {
    let mut store = SessionStore::open(database).expect("open ledger");
    store
        .append_event(
            id,
            run_id,
            EventKind::ToolCall,
            &json!({ "tool": "write", "args": { "path": path } }),
        )
        .expect("tool call");
}

fn call(state: &SessionState, name: &str, args: &Value, now: i64) -> Result<Value, String> {
    let prepared = host::prepare_with(state, name, args, now, ACTION_TTL_MS)?;
    host::execute_with(state, &NoExternal, &prepared, false, now)
}

#[test]
fn read_session_attachments_are_host_derived_confined_bounded_and_typed() {
    let dir = scratch("read-session");
    let state = session_state(&dir);
    let database = dir.join("sessions.sqlite");
    let project = dir.join("project");
    std::fs::create_dir_all(project.join("node_modules/cache")).expect("dirs");
    let outside_dir = dir.join("outside");
    std::fs::create_dir_all(&outside_dir).expect("outside dir");

    let mut written: Vec<(String, Vec<u8>)> = Vec::new();
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("docs/notes-0.md", b"early".to_vec()),
        ("docs/notes-1.md", b"early two".to_vec()),
        ("out/report.html", b"<html><body>report</body></html>".to_vec()),
        ("out/chart.png", vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4]),
        ("out/summary.pdf", b"%PDF-1.4 synthetic".to_vec()),
        ("out/bundle.zip", b"PK synthetic zip".to_vec()),
        ("docs/notes-7.md", b"seven".to_vec()),
        ("docs/notes-8.md", b"eight".to_vec()),
        ("docs/notes-9.md", b"nine".to_vec()),
        ("docs/notes-10.md", b"ten".to_vec()),
    ];
    for (relative, body) in &files {
        let path = project.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(&path, body).expect("write fixture");
        written.push((relative.to_string(), body.clone()));
    }
    let scratch_file = project.join("node_modules/cache/hidden.js");
    std::fs::write(&scratch_file, b"cache").expect("scratch file");
    let outside_file = outside_dir.join("secret.html");
    std::fs::write(&outside_file, b"<html>outside</html>").expect("outside file");

    let now = pending::now_ms();
    let _seq = seed_session(&database, "s-artifacts", project.to_str().unwrap());
    // Events in insertion order: two early notes are trimmed by the max-8 bound.
    for (relative, _) in &written {
        append_write(&database, "s-artifacts", "run-1", relative);
    }
    // Missing, scratch and outside files must never become attachments.
    append_write(&database, "s-artifacts", "run-1", "out/missing.pdf");
    append_write(&database, "s-artifacts", "run-1", "node_modules/cache/hidden.js");
    append_write(
        &database,
        "s-artifacts",
        "run-1",
        outside_file.to_str().unwrap(),
    );

    let result = call(
        &state,
        "read_session",
        &json!({ "sessionId": "s-artifacts", "limit": 5 }),
        now,
    )
    .expect("read_session");
    let attachments = result["attachments"].as_array().expect("attachments");
    assert_eq!(attachments.len(), 8, "{result}");
    let names: Vec<&str> = attachments
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert!(!names.contains(&"notes-0.md"), "{names:?}");
    assert!(!names.contains(&"notes-1.md"), "{names:?}");
    assert!(!names.contains(&"missing.pdf"), "{names:?}");
    assert!(!names.contains(&"hidden.js"), "{names:?}");
    assert!(!names.contains(&"secret.html"), "{names:?}");
    assert_eq!(names[0], "report.html");
    assert_eq!(names[1], "chart.png");
    assert_eq!(names[2], "summary.pdf");
    assert_eq!(names[3], "bundle.zip");

    let canonical_root = std::fs::canonicalize(&project).expect("canonical root");
    for item in attachments {
        let path = Path::new(item["path"].as_str().unwrap());
        assert!(path.is_absolute(), "{item}");
        assert!(path.starts_with(&canonical_root), "outside project: {item}");
        assert!(item["relative"].is_string(), "{item}");
        assert!(item["typeLabel"].is_string(), "{item}");
        assert!(item["bytes"].as_u64().is_some(), "{item}");
    }
    let html = &attachments[0];
    assert_eq!(html["kind"], json!("html"));
    assert_eq!(html["ext"], json!("html"));
    assert_eq!(html["typeLabel"], json!("HTML"));
    assert_eq!(html["relative"], json!("out/report.html"));
    assert_eq!(html["bytes"], json!(files[2].1.len() as u64));
    let image = &attachments[1];
    assert_eq!(image["kind"], json!("image"));
    assert_eq!(image["ext"], json!("png"));
    assert_eq!(image["typeLabel"], json!("PNG"));
    let pdf = &attachments[2];
    assert_eq!(pdf["kind"], json!("file"));
    assert_eq!(pdf["typeLabel"], json!("PDF"));
    let zip = &attachments[3];
    assert_eq!(zip["kind"], json!("file"));
    assert_eq!(zip["typeLabel"], json!("ZIP"));

    // A file deleted after the event is no longer a valid attachment.
    std::fs::remove_file(project.join("out/bundle.zip")).expect("remove fixture");
    let after_delete = call(
        &state,
        "read_session",
        &json!({ "sessionId": "s-artifacts", "limit": 5 }),
        now,
    )
    .expect("read_session after delete");
    let after_names: Vec<&str> = after_delete["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert!(!after_names.contains(&"bundle.zip"), "{after_names:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn detached_session_and_non_writer_events_yield_no_attachments() {
    let dir = scratch("detached");
    let state = session_state(&dir);
    let database = dir.join("sessions.sqlite");
    // A relative path in a detached session has no project root to confine it.
    std::fs::write(dir.join("ghost.html"), b"<html>ghost</html>").expect("ghost fixture");
    seed_session(&database, "s-detached", "");
    append_write(&database, "s-detached", "run-1", "ghost.html");
    let result = call(
        &state,
        "read_session",
        &json!({ "sessionId": "s-detached", "limit": 5 }),
        pending::now_ms(),
    )
    .expect("read_session detached");
    assert_eq!(result["attachments"], json!([]), "{result}");

    // A read-tool call is not an artifact producer.
    let project = dir.join("project");
    std::fs::create_dir_all(&project).expect("project");
    std::fs::write(project.join("read.txt"), b"read only").expect("read file");
    seed_session(&database, "s-read", project.to_str().unwrap());
    let mut store = SessionStore::open(&database).expect("open ledger");
    store
        .append_event(
            "s-read",
            "run-1",
            EventKind::ToolCall,
            &json!({ "tool": "read", "args": { "path": "read.txt" } }),
        )
        .expect("read call");
    let result = call(
        &state,
        "read_session",
        &json!({ "sessionId": "s-read", "limit": 5 }),
        pending::now_ms(),
    )
    .expect("read_session read-only session");
    assert_eq!(result["attachments"], json!([]), "{result}");

    let _ = std::fs::remove_dir_all(&dir);
}
