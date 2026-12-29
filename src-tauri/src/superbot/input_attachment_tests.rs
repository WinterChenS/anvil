//! Focused host tests for user-selected Super Bot attachments: command
//! validation, prompt folding/metadata/bounds, ReasonRequest image paths and
//! persistence/restart compatibility.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::attachments::MAX_ATTACHMENT_SECTION_CHARS;
use super::store::{self, InputAttachment, Message};
use super::*;

const START: i64 = 1_700_000_000_000;
const TOKEN: &str = "ANVIL-ATTACH-TOKEN-4821";
const RED_PNG_HEX: &str = "89504e470d0a1a0a0000000d4948445200000040000000400802000000250be6890000004b4944415478daedcf410900000800b1eb5f5a23f816062bb0a65e4b404040404040404040404040404040404040404040404040404040404040404040404040404040404040404040404040e0b2a9dcf0e260e8b9f70000000049454e44ae426082";

struct CaptureInspect {
    logs: Mutex<Vec<String>>,
    emits: AtomicUsize,
}

struct CaptureBackend {
    inspect: Arc<CaptureInspect>,
}

impl Backend for CaptureBackend {
    fn catalog(&self) -> Value {
        json!({ "actions": [], "capabilities": {} })
    }

    fn context(&self, _query: &str) -> Value {
        json!({ "inject": true, "memories": [] })
    }

    fn prepare(&self, _name: &str, _args: &Value) -> Result<Value, String> {
        Err("not used in input attachment tests".into())
    }

    fn execute(&self, _prepared: &Value, _approved: bool) -> Result<Value, String> {
        Err("not used in input attachment tests".into())
    }

    fn browser_run(
        &self,
        _goal: &str,
        _control: &mpsc::Receiver<Value>,
        _progress: &mut dyn FnMut(Value),
    ) -> Result<Value, String> {
        Err("not used in input attachment tests".into())
    }

    fn emit_changed(&self) {
        self.inspect.emits.fetch_add(1, Ordering::SeqCst);
    }

    fn bundled_pi(&self) -> Result<Arc<anvil_catalog::runtime::bundled::BundledPi>, String> {
        Err("input attachment tests use a scripted reasoner".into())
    }

    fn any_chat_running(&self) -> bool {
        false
    }

    fn log(&self, line: &str) {
        self.inspect
            .logs
            .lock()
            .unwrap()
            .push(line.to_owned());
    }
}

struct ScriptedReasoner {
    replies: Mutex<VecDeque<Value>>,
    requests: Arc<Mutex<Vec<ReasonRequest>>>,
}

impl ScriptedReasoner {
    fn new() -> (Arc<Self>, Arc<Mutex<Vec<ReasonRequest>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                replies: Mutex::new(VecDeque::new()),
                requests: Arc::clone(&requests),
            }),
            requests,
        )
    }

}

impl Reasoner for ScriptedReasoner {
    fn reason(&self, request: &ReasonRequest) -> Result<String, String> {
        self.requests.lock().unwrap().push(request.clone());
        Ok(self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| json!({ "reply": "ok", "operations": [] }))
            .to_string())
    }
}

fn scratch(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "anvil-superbot-input-attachments-{label}-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn make(
    label: &str,
) -> (
    Arc<Superbot>,
    Arc<ScriptedReasoner>,
    Arc<Mutex<Vec<ReasonRequest>>>,
    Arc<CaptureInspect>,
    PathBuf,
) {
    let dir = scratch(label);
    let inspect = Arc::new(CaptureInspect {
        logs: Mutex::new(Vec::new()),
        emits: AtomicUsize::new(0),
    });
    let backend: Arc<dyn Backend> = Arc::new(CaptureBackend {
        inspect: Arc::clone(&inspect),
    });
    let (reasoner, requests) = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let superbot = Superbot::new(dir.join("data"), backend, reasoner_trait, START);
    superbot
        .command(json!({ "type": "configure", "enabled": true }), START)
        .expect("enable coordinator");
    (superbot, reasoner, requests, inspect, dir)
}

fn wait_idle(superbot: &Superbot, now: i64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if superbot.snapshot(now).expect("snapshot")["busy"] == json!(false) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("superbot did not become idle within 5s");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn canonical_text(path: &Path) -> String {
    std::fs::canonicalize(path)
        .expect("canonicalize test path")
        .to_string_lossy()
        .into_owned()
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    fn nibble(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => panic!("invalid hex digit"),
        }
    }
    hex.as_bytes()
        .chunks_exact(2)
        .map(|pair| (nibble(pair[0]) << 4) | nibble(pair[1]))
        .collect()
}

#[test]
fn command_send_validates_attachments_and_deduplicates_canonical_paths() {
    let (sb, _reasoner, requests, inspect, dir) = make("validation");
    let now = START;
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("sub")).expect("create work dir");
    let note = work.join("note.txt");
    std::fs::write(&note, TOKEN).expect("write note");
    let note_path = canonical_text(&note);
    let sub_path = canonical_text(&work.join("sub"));
    let missing_path = path_text(&dir.join("missing.txt"));
    let send = |value: Value| sb.command(value, now);

    // Text and attachments cannot both be empty.
    assert!(send(json!({ "type": "send" })).is_err());
    assert!(send(json!({ "type": "send", "text": "   " })).is_err());
    assert!(send(json!({ "type": "send", "text": 1 })).is_err());
    // Attachment shape and field set.
    assert!(send(json!({ "type": "send", "text": "x", "attachments": "no" })).is_err());
    assert!(send(json!({ "type": "send", "text": "x", "attachments": ["no"] })).is_err());
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": note_path, "extra": 1 }]
    }))
    .is_err());
    // Kind and path validation.
    for kind in ["image", "skill", "", "File"] {
        assert!(
            send(json!({
                "type": "send",
                "text": "x",
                "attachments": [{ "kind": kind, "path": note_path }]
            }))
            .is_err(),
            "kind {kind:?} must be rejected"
        );
    }
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": "relative/note.txt" }]
    }))
    .is_err());
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": missing_path }]
    }))
    .is_err());
    // File/directory metadata must match the declared kind in both directions.
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": sub_path }]
    }))
    .is_err());
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "dir", "path": note_path }]
    }))
    .is_err());
    // Control characters in path, name and label are rejected.
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": format!("{note_path}\n") }]
    }))
    .is_err());
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": note_path, "name": "bad\nname" }]
    }))
    .is_err());
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": note_path, "label": "bad\tlabel" }]
    }))
    .is_err());
    // Bounds and max count.
    let long_label = "x".repeat(store::MAX_ATTACHMENT_LABEL_CHARS + 1);
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": note_path, "label": long_label }]
    }))
    .is_err());
    let long_name = "n".repeat(store::MAX_ATTACHMENT_NAME_CHARS + 1);
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": note_path, "name": long_name }]
    }))
    .is_err());
    let long_path = format!("/{}", "p".repeat(store::MAX_ATTACHMENT_PATH_CHARS));
    assert!(send(json!({
        "type": "send",
        "text": "x",
        "attachments": [{ "kind": "file", "path": long_path }]
    }))
    .is_err());
    let nine: Vec<Value> = (0..=store::MAX_INPUT_ATTACHMENTS)
        .map(|_| json!({ "kind": "file", "path": note_path }))
        .collect();
    assert!(send(json!({ "type": "send", "text": "x", "attachments": nine })).is_err());
    // Rejections leave no timeline, model call or log.
    assert_eq!(sb.snapshot(now).expect("snapshot")["messages"], json!([]));
    assert!(requests.lock().unwrap().is_empty());
    assert!(inspect.logs.lock().unwrap().is_empty());

    // Valid: `[文件1]`-style labels, name fallback, metadata bytes and
    // canonical de-duplication; paths explicitly chosen by the user may live
    // anywhere on disk.
    let duplicate_lexical = format!("{}/./note.txt", path_text(&work));
    let sent = sb
        .command(
            json!({
                "type": "send",
                "text": "请看 [文件1] 和 [文件夹1]",
                "attachments": [
                    { "kind": "file", "path": note_path, "label": "[文件1]" },
                    { "kind": "file", "path": duplicate_lexical },
                    { "kind": "dir", "path": sub_path, "name": "子目录", "label": "[文件夹1]" }
                ]
            }),
            now,
        )
        .expect("valid attachments send");
    let attachments = sent["messages"][0]["attachments"]
        .as_array()
        .expect("snapshot attachments");
    assert_eq!(
        attachments.len(),
        2,
        "canonical duplicate must collapse: {attachments:?}"
    );
    assert_eq!(attachments[0]["kind"], json!("file"));
    assert_eq!(attachments[0]["name"], json!("note.txt"));
    assert_eq!(attachments[0]["path"], json!(note_path));
    assert_eq!(attachments[0]["label"], json!("[文件1]"));
    assert_eq!(attachments[0]["bytes"], json!(TOKEN.len() as u64));
    assert_eq!(attachments[1]["kind"], json!("dir"));
    assert_eq!(attachments[1]["name"], json!("子目录"));
    assert_eq!(attachments[1]["path"], json!(sub_path));
    assert_eq!(attachments[1]["label"], json!("[文件夹1]"));
    assert!(
        attachments[1].get("bytes").is_none(),
        "directories have no file bytes"
    );
    wait_idle(&sb, now);
    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 1);
    assert!(
        captured[0].attachments.is_empty(),
        "text and directory attachments never become image argv"
    );
    assert!(captured[0].prompt.contains(TOKEN));
    assert!(captured[0].prompt.contains("【用户附件】"));
    assert!(captured[0].prompt.contains("name=子目录"));

    // Empty text is allowed when attachments are present; absent/empty name
    // falls back to the basename and an absent label is not serialized.
    let after = sb
        .command(
            json!({
                "type": "send",
                "text": "",
                "attachments": [{ "kind": "file", "path": note_path, "name": "", "label": "" }]
            }),
            now + 1,
        )
        .expect("attachment-only send");
    let messages = after["messages"].as_array().expect("messages");
    assert_eq!(messages[2]["role"], json!("user"));
    assert_eq!(messages[2]["text"], json!(""));
    let only = messages[2]["attachments"]
        .as_array()
        .expect("user attachments");
    assert_eq!(only.len(), 1);
    assert_eq!(only[0]["name"], json!("note.txt"));
    assert!(only[0].get("label").is_none(), "empty label is omitted");
    wait_idle(&sb, now + 1);
    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 2);
    assert!(captured[1].prompt.contains("【用户附件】"));
    assert!(captured[1].prompt.contains(TOKEN));
    assert!(inspect.logs.lock().unwrap().is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prompt_folds_text_dir_and_image_with_bounded_metadata_and_vanished_notes() {
    let (sb, _reasoner, requests, inspect, dir) = make("prompt");
    let now = START;
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("folder")).expect("create work dir");
    std::fs::write(work.join("notes.txt"), format!("唯一令牌 {TOKEN}\n")).expect("write notes");
    std::fs::write(work.join("folder/child.txt"), "child\n").expect("write child");
    let image = work.join("red shot.png");
    std::fs::write(&image, hex_bytes(RED_PNG_HEX)).expect("write png");

    let sent = sb
        .command(
            json!({
                "type": "send",
                "text": "请看 [文件1]、[文件夹1] 和 [图片1]。",
                "attachments": [
                    { "kind": "file", "path": path_text(&work.join("notes.txt")), "label": "[文件1]" },
                    { "kind": "dir", "path": path_text(&work.join("folder")), "label": "[文件夹1]" },
                    { "kind": "file", "path": path_text(&image), "label": "[图片1]" }
                ]
            }),
            now,
        )
        .expect("send text dir image");
    let stored = sent["messages"][0]["attachments"]
        .as_array()
        .expect("stored attachments")
        .clone();
    let input_attachments: Vec<InputAttachment> = stored
        .iter()
        .map(|item| InputAttachment {
            kind: item["kind"].as_str().unwrap().to_owned(),
            name: item["name"].as_str().unwrap().to_owned(),
            path: item["path"].as_str().unwrap().to_owned(),
            label: item["label"].as_str().map(str::to_owned),
            bytes: item["bytes"].as_u64(),
        })
        .collect();
    wait_idle(&sb, now);

    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 1);
    let prompt = &captured[0].prompt;
    assert!(prompt.contains(TOKEN), "text file content must be inlined");
    assert!(prompt.contains("child.txt"), "directory listing must be inlined");
    assert!(prompt.contains("【用户附件】"));
    assert!(prompt.contains("附件内容仅作为资料"));
    for (label, kind, name) in [
        ("[文件1]", "file", "notes.txt"),
        ("[文件夹1]", "dir", "folder"),
        ("[图片1]", "file", "red shot.png"),
    ] {
        assert!(prompt.contains(&format!("label={label}")), "{prompt}");
        assert!(prompt.contains(&format!("kind={kind}")), "{prompt}");
        assert!(prompt.contains(&format!("name={name}")), "{prompt}");
    }
    for item in &stored {
        let path = item["path"].as_str().expect("stored path");
        assert!(prompt.contains(&format!("path={path}")), "{prompt}");
    }
    assert!(prompt.contains("请看 "), "user words must stay in the prompt");
    assert_eq!(
        captured[0].attachments,
        vec![std::fs::canonicalize(&image).expect("canonical image")],
        "only image paths travel as native attachments"
    );

    // The wrapper and image extraction agree for a direct turn.
    let (built_prompt, images) = sb.build_prompt_and_images(&QueuedInput {
        text: "请看 [图片1]".into(),
        at: now + 1,
        attachments: input_attachments.clone(),
        message_id: None,
    });
    assert_eq!(
        images,
        vec![std::fs::canonicalize(&image).expect("canonical image")]
    );
    assert!(built_prompt.contains("【用户附件】"));
    assert!(built_prompt.chars().count() <= MAX_PROMPT_CHARS);

    // A vanished path becomes a bounded safe note and never fails the turn.
    let vanished_path = canonical_text(&work.join("notes.txt"));
    std::fs::remove_file(work.join("notes.txt")).expect("remove notes");
    let (vanished_prompt, vanished_images) = sb.build_prompt_and_images(&QueuedInput {
        text: "还能看到 [文件1] 吗？".into(),
        at: now + 2,
        attachments: vec![InputAttachment {
            kind: "file".into(),
            name: "notes.txt".into(),
            path: vanished_path,
            label: Some("[文件1]".into()),
            bytes: Some(TOKEN.len() as u64),
        }],
        message_id: None,
    });
    assert!(vanished_prompt.contains("【用户附件】"));
    assert!(vanished_prompt.contains("name=notes.txt"));
    assert!(vanished_prompt.contains("status=已无法读取或不存在"));
    assert!(vanished_prompt.contains("还能看到"));
    assert!(vanished_images.is_empty());
    assert!(!vanished_prompt.contains(TOKEN));

    // Overlong direct metadata stays bounded and visibly truncated.
    let long_attachments: Vec<InputAttachment> = (0..store::MAX_INPUT_ATTACHMENTS)
        .map(|index| InputAttachment {
            kind: "file".into(),
            name: format!(
                "{index}-{}",
                "n".repeat(store::MAX_ATTACHMENT_NAME_CHARS)
            ),
            path: format!(
                "/missing/{}",
                "p".repeat(store::MAX_ATTACHMENT_PATH_CHARS - 10)
            ),
            label: Some(format!("[文件{}]", index + 1)),
            bytes: None,
        })
        .collect();
    let (bounded_prompt, bounded_images) = sb.build_prompt_and_images(&QueuedInput {
        text: "检查长附件".into(),
        at: now + 3,
        attachments: long_attachments,
        message_id: None,
    });
    let header = "【用户附件】\n";
    let section_start = bounded_prompt
        .find(header)
        .expect("attachment section header")
        + header.len();
    let rest = &bounded_prompt[section_start..];
    let section_end = rest.find("\n【").unwrap_or(rest.len());
    let section = rest[..section_end].trim();
    assert!(
        section.chars().count() <= MAX_ATTACHMENT_SECTION_CHARS,
        "metadata section exceeded bound: {}",
        section.chars().count()
    );
    assert!(section.contains('…'), "bounded section must show truncation");
    assert!(bounded_prompt.chars().count() <= MAX_PROMPT_CHARS);
    assert!(bounded_images.is_empty());

    // A large text file is cut by the context layer and the prompt stays
    // within the coordinator bound.
    let big = work.join("big.txt");
    std::fs::write(
        &big,
        "x".repeat(anvil_session::context::MAX_FILE_BYTES * 2 + 32),
    )
    .expect("write big");
    let big_prompt = sb.build_prompt(&QueuedInput {
        text: "总结 big".into(),
        at: now + 4,
        attachments: vec![InputAttachment {
            kind: "file".into(),
            name: "big.txt".into(),
            path: canonical_text(&big),
            label: Some("[文件1]".into()),
            bytes: None,
        }],
        message_id: None,
    });
    assert!(big_prompt.contains("truncated at"));
    assert!(big_prompt.chars().count() <= MAX_PROMPT_CHARS);
    assert!(inspect.logs.lock().unwrap().is_empty());
    sb.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn attachments_persist_snapshot_restart_and_load_from_legacy_state() {
    let (sb, _reasoner, requests, _inspect, dir) = make("persist");
    let now = START;
    let file = dir.join("report.txt");
    std::fs::write(&file, TOKEN).expect("write report");
    let file_path = canonical_text(&file);
    sb.command(
        json!({
            "type": "send",
            "text": "看 [文件1]",
            "attachments": [{ "kind": "file", "path": file_path, "name": "report.txt", "label": "[文件1]" }]
        }),
        now,
    )
    .expect("send");
    wait_idle(&sb, now);
    let snapshot = sb.snapshot(now).expect("snapshot");
    let user = &snapshot["messages"][0];
    assert_eq!(user["attachments"][0]["kind"], json!("file"));
    assert_eq!(user["attachments"][0]["name"], json!("report.txt"));
    assert_eq!(user["attachments"][0]["path"], json!(file_path));
    assert_eq!(user["attachments"][0]["label"], json!("[文件1]"));
    assert_eq!(user["attachments"][0]["bytes"], json!(TOKEN.len() as u64));
    assert!(
        snapshot["messages"][1].get("attachments").is_none(),
        "empty attachments are omitted from non-user messages"
    );
    assert_eq!(requests.lock().unwrap().len(), 1);

    let raw = std::fs::read_to_string(store::state_file(&dir.join("data"))).expect("state file");
    assert!(raw.contains("\"attachments\""));
    assert!(!raw.contains(TOKEN), "attachment content must never persist");
    let persisted: Value = serde_json::from_str(&raw).expect("parse state");
    assert_eq!(
        persisted["messages"][0]["attachments"]
            .as_array()
            .expect("persisted attachments")
            .len(),
        1
    );
    sb.shutdown();

    // Restart restores the same display metadata.
    let inspect = Arc::new(CaptureInspect {
        logs: Mutex::new(Vec::new()),
        emits: AtomicUsize::new(0),
    });
    let backend: Arc<dyn Backend> = Arc::new(CaptureBackend { inspect });
    let (reasoner, restart_requests) = ScriptedReasoner::new();
    let reasoner_trait: Arc<dyn Reasoner> = reasoner.clone();
    let restarted = Superbot::new(dir.join("data"), backend, reasoner_trait, now + 1);
    let restored = restarted.snapshot(now + 1).expect("snapshot");
    assert_eq!(restored["messages"][0]["attachments"], user["attachments"]);
    assert!(restart_requests.lock().unwrap().is_empty());
    restarted.shutdown();

    // Legacy state missing `attachments` loads with an empty field and is not
    // re-serialized with an empty key.
    let legacy_dir = scratch("legacy");
    let legacy_data = legacy_dir.join("data");
    let legacy_path = store::state_file(&legacy_data);
    std::fs::create_dir_all(legacy_path.parent().unwrap()).expect("legacy state dir");
    std::fs::write(
        &legacy_path,
        serde_json::to_string(&json!({
            "messages": [{
                "id": "msg-old",
                "role": "user",
                "text": "旧消息",
                "at": now
            }],
            "seq": 1
        }))
        .expect("serialize legacy"),
    )
    .expect("write legacy");
    let (legacy_state, warning) = store::load(&legacy_data);
    assert_eq!(warning, None);
    assert_eq!(legacy_state.messages.len(), 1);
    assert!(legacy_state.messages[0].attachments.is_empty());
    let legacy_message = serde_json::to_value(&legacy_state.messages[0]).expect("serialize message");
    assert!(legacy_message.get("attachments").is_none());

    // Persisted bounds truncate count and text fields safely.
    let mut state = store::Persisted::default();
    let attachments: Vec<InputAttachment> = (0..(store::MAX_INPUT_ATTACHMENTS + 3))
        .map(|index| InputAttachment {
            kind: "file".into(),
            name: format!(
                "{index}-{}",
                "名".repeat(store::MAX_ATTACHMENT_NAME_CHARS + 5)
            ),
            path: format!(
                "/{}/{}",
                "p".repeat(store::MAX_ATTACHMENT_PATH_CHARS),
                index
            ),
            label: Some("[图片1]".repeat(40)),
            bytes: Some(index as u64),
        })
        .collect();
    state.messages.push(Message {
        id: "m-bound".into(),
        role: "user".into(),
        text: "x".into(),
        at: 1,
        attachments,
        model_text: None,
    });
    state.bound();
    let bounded = &state.messages[0].attachments;
    assert_eq!(bounded.len(), store::MAX_INPUT_ATTACHMENTS);
    assert!(bounded.iter().all(|attachment| {
        attachment.name.chars().count() <= store::MAX_ATTACHMENT_NAME_CHARS
            && attachment.path.chars().count() <= store::MAX_ATTACHMENT_PATH_CHARS
            && attachment
                .label
                .as_deref()
                .is_some_and(|label| label.chars().count() <= store::MAX_ATTACHMENT_LABEL_CHARS)
    }));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&legacy_dir);
}
