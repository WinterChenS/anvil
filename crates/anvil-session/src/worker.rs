//! Background workers: a delegated job that outlives the turn that started it.
//!
//! `subagent` is synchronous — the parent turn cannot end until the child does,
//! so the conversation is frozen for as long as a long worker runs. The
//! `background_worker` extension inverts that: it writes a request file and
//! returns, the turn ends, and the host owns the child from there. When the
//! child exits, the host wakes the conversation with its report.
//!
//! This module is the contract between the two halves: the request the
//! extension writes, the command it implies, and the result the host records.
//! Nothing here spawns anything — the host decides where a process may run.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};

/// Prefix of a request file. The extension owns the naming inside this shape.
const REQUEST_PREFIX: &str = "request-";
/// Prefix of a request the host has taken over. It must not be read twice.
const STARTED_PREFIX: &str = "started-";

/// How to launch another pi of the same build.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Invocation {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// One job handed to the host.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRequest {
    /// Reserved for a future shape change; 1 is the only version this reads.
    #[serde(default = "one")]
    pub version: u32,
    pub id: String,
    pub agent: String,
    pub task: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default)]
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub system_prompt: String,
    pub invocation: Invocation,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub created_at: String,
}

fn one() -> u32 {
    1
}

/// What the worker did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    Running,
    Completed,
    Failed,
    Interrupted,
}

impl WorkerStatus {
    #[must_use]
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }
}

/// One worker as the host knows it, written next to its request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRecord {
    pub id: String,
    pub agent: String,
    pub task: String,
    pub status: WorkerStatus,
    /// The final answer, or the reason it failed.
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The agent's model, when it pinned one or inherited the parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub ended_at: String,
}

/// A finished worker, in the shape a turn records it.
///
/// The turn that delivers a report is not the user speaking, and the page must
/// not draw it as a user bubble: `wake` in the message meta is what tells the
/// two apart. It travels with the message rather than being inferred from the
/// text, which the worker wrote.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeReport {
    pub id: String,
    pub agent: String,
    #[serde(default)]
    pub task: String,
    pub status: WorkerStatus,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl WakeReport {
    /// The prompt the runtime receives. Written as a hand-off, not as a user
    /// request: the model has to know who is talking and what it may do next.
    #[must_use]
    pub fn prompt(&self) -> String {
        let heading = match self.status {
            WorkerStatus::Completed => format!(
                "后台 worker「{}」已完成任务。以下是它的报告：",
                self.agent
            ),
            WorkerStatus::Failed | WorkerStatus::Interrupted => format!(
                "后台 worker「{}」未能完成任务。以下是它的失败原因：",
                self.agent
            ),
            WorkerStatus::Running => format!("后台 worker「{}」仍在运行。", self.agent),
        };
        let body = if self.status == WorkerStatus::Completed {
            self.text.trim()
        } else {
            self.error.as_deref().unwrap_or(self.text.trim())
        };
        let body = if body.is_empty() { "（没有输出）" } else { body };
        format!(
            "{heading}\n\n{body}\n\n这是一份 worker 报告，不是用户的新指令。请根据它继续推进：把结论告诉用户，或者安排下一步。"
        )
    }
}

/// `<state-dir>/workers/<runtime-native-id>`: one directory per conversation.#[must_use]
pub fn worker_dir(state_dir: &Path, native_id: &str) -> PathBuf {
    state_dir.join("workers").join(native_id)
}

/// Read every request the extension has left in `dir`.
///
/// A file that does not parse is skipped rather than failing the scan: a
/// half-written or hand-edited request must not stop the others from running.
#[must_use]
pub fn requests(dir: &Path) -> Vec<(PathBuf, WorkerRequest)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(PathBuf, WorkerRequest)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with(REQUEST_PREFIX) || !name.ends_with(".json") {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(request) = serde_json::from_str::<WorkerRequest>(&body) else {
            continue;
        };
        if request.id.trim().is_empty() || request.task.trim().is_empty() {
            continue;
        }
        found.push((path, request));
    }
    found.sort_by(|left, right| left.1.created_at.cmp(&right.1.created_at));
    found
}

/// Take a request out of the queue: the host has started it and must not start
/// it again on the next scan.
pub fn claim(path: &Path, request: &WorkerRequest) -> io::Result<PathBuf> {
    let name = format!("{STARTED_PREFIX}{}.json", request.id);
    let target = path.with_file_name(name);
    std::fs::rename(path, &target)?;
    Ok(target)
}

/// The command one worker runs.
///
/// Same invocation the synchronous tool uses — `--mode json -p --no-session`,
/// the agent's own system prompt appended, its tools and model — so a job that
/// is moved to the background answers the same way it would have inline.
pub fn command(request: &WorkerRequest, dir: &Path) -> io::Result<Command> {
    let mut command = Command::new(&request.invocation.command);
    command.args(&request.invocation.args);
    command
        .arg("--mode")
        .arg("json")
        .arg("-p")
        .arg("--no-session")
        .current_dir(&request.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(model) = request.model.as_deref().filter(|value| !value.trim().is_empty()) {
        command.arg("--model").arg(model);
    }
    if let Some(thinking) = request
        .thinking
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        command.arg("--thinking").arg(thinking);
    }
    if let Some(tools) = request
        .tools
        .as_ref()
        .filter(|tools| !tools.is_empty())
    {
        command.arg("--tools").arg(tools.join(","));
    }
    if !request.system_prompt.trim().is_empty() {
        // `--append-system-prompt` reads a file, and the file has to outlive the
        // extension that used to write it into a temp directory.
        let prompt = dir.join(format!("prompt-{}.md", request.id));
        std::fs::write(&prompt, &request.system_prompt)?;
        command.arg("--append-system-prompt").arg(prompt);
    }
    for (key, value) in &request.env {
        command.env(key, value);
    }
    // A worker must not inherit the worker channel: nothing would answer it.
    command.env("ANVIL_WORKER_DIR", "");
    command.arg(format!("Task: {}", request.task));
    Ok(command)
}

fn record_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("worker-{id}.json"))
}

/// Write the record atomically: a reader must see one whole worker, not half.
pub fn write_record(dir: &Path, record: &WorkerRecord) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = record_path(dir, &record.id);
    let temporary = path.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(record)
        .map_err(|error| Error::Failed(format!("encode worker record: {error}")))?;
    std::fs::write(&temporary, body)?;
    std::fs::rename(&temporary, &path)?;
    Ok(())
}

/// Every record in a directory, for recovery and for the page.
#[must_use]
pub fn records(dir: &Path) -> Vec<WorkerRecord> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<WorkerRecord> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            if !name.starts_with("worker-") || !name.ends_with(".json") {
                return None;
            }
            let body = std::fs::read_to_string(&path).ok()?;
            serde_json::from_str::<WorkerRecord>(&body).ok()
        })
        .collect();
    found.sort_by(|left, right| left.started_at.cmp(&right.started_at));
    found
}

/// The worker's final answer, from its JSON event stream.
///
/// `--mode json` writes one event per line; the answer is the last text block
/// of the last assistant message. Everything else — tool calls, usage, the
/// user echo — is noise for a report.
#[must_use]
pub fn final_text(stream: &str) -> String {
    let mut answer = String::new();
    for line in stream.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("message_end") {
            continue;
        }
        let Some(message) = value.get("message") else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(blocks) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(Value::as_str)
                && !text.trim().is_empty()
            {
                answer = text.to_string();
            }
        }
    }
    answer
}

/// What the reader should see as the last line of a worker's stderr.
#[must_use]
pub fn last_line(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(dir: &Path, id: &str, tools: Option<Vec<String>>) -> WorkerRequest {
        WorkerRequest {
            version: 1,
            id: id.into(),
            agent: "reviewer".into(),
            task: "read the diff".into(),
            cwd: dir.display().to_string(),
            model: Some("deepseek/v4".into()),
            thinking: None,
            tools,
            system_prompt: "you review".into(),
            invocation: Invocation {
                command: "node".into(),
                args: vec!["cli.js".into()],
            },
            env: std::collections::BTreeMap::new(),
            created_at: "2026-12-08T00:00:00Z".into(),
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "anvil-worker-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn a_request_round_trips_through_the_directory() {
        let dir = scratch("scan");
        let body = serde_json::to_string(&request(&dir, "w-1", None)).expect("encode");
        std::fs::write(dir.join("request-w-1.json"), body).expect("write");
        // Not a request: a result from an earlier worker must not be picked up.
        std::fs::write(dir.join("worker-w-0.json"), "{}").expect("write record");

        let found = requests(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.agent, "reviewer");
    }

    #[test]
    fn claiming_moves_the_request_out_of_the_queue() {
        let dir = scratch("claim");
        let request = request(&dir, "w-2", None);
        let path = dir.join("request-w-2.json");
        std::fs::write(&path, serde_json::to_string(&request).expect("encode")).expect("write");

        let started = claim(&path, &request).expect("claim");
        assert!(started.is_file());
        assert!(!path.exists());
        assert!(requests(&dir).is_empty());
    }

    #[test]
    fn the_command_carries_the_agents_own_shape() {
        let dir = scratch("command");
        let request = request(&dir, "w-3", Some(vec!["read".into(), "grep".into()]));
        let command = command(&request, &dir).expect("command");
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().to_string())
            .collect();
        assert_eq!(args[0], "cli.js");
        assert!(args.windows(2).any(|pair| pair == ["--mode", "json"]));
        assert!(args.windows(2).any(|pair| pair == ["--model", "deepseek/v4"]));
        assert!(args.windows(2).any(|pair| pair == ["--tools", "read,grep"]));
        assert!(args.iter().any(|arg| arg == "--no-session"));
        assert_eq!(args.last().map(String::as_str), Some("Task: read the diff"));
        // The persona travels as a file so the worker lives longer than the
        // process that used to own the temp copy.
        assert!(dir.join("prompt-w-3.md").is_file());
        // A worker must not be handed the worker channel.
        let env: Vec<_> = command
            .get_envs()
            .map(|(key, value)| (key.to_string_lossy().to_string(), value.map(|v| v.to_string_lossy().to_string())))
            .collect();
        assert!(env.iter().any(|(key, value)| key == "ANVIL_WORKER_DIR"
            && value.as_deref() == Some("")));
    }

    #[test]
    fn the_answer_is_the_last_assistant_text() {
        let stream = [
            r#"{"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"do it"}]}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"first pass"}]}}"#,
            r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"done: no blockers"}]}}"#,
            r#"{"type":"result"}"#,
        ]
        .join("\n");
        assert_eq!(final_text(&stream), "done: no blockers");
        // A stream with no assistant text is empty, not garbage.
        assert_eq!(final_text("not json\n{\"type\":\"agent_start\"}"), "");
    }
}
