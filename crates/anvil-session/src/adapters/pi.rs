//! Pi adapter (`pi --mode rpc`).
//!
//! Facts this implementation depends on, all measured on this machine:
//!
//! * `--mode rpc` is long-lived: it reads one JSON command per line on stdin
//!   and writes responses plus session events on stdout. This is the only pi
//!   interface that can take a message *while* a turn is streaming, which is
//!   what the composer's "send now" needs;
//! * a prompt is a command (`{"type":"prompt","message":…,"images":[…]}`), not
//!   an argument. Images travel as base64 content blocks in `images`, so the
//!   model receives the picture itself instead of a path string; the custom
//!   model declaration has to include `image` in `input` for that block to be
//!   sent upstream;
//! * `{"type":"steer","message":…,"images":[…]}` queues text (and its pictures)
//!   into the running turn; pi answers `queue_update` and then folds the
//!   message into its next step;
//! * the run is over at `agent_settled`, not at `agent_end`: retries, overflow
//!   recovery and steering can each start another low-level run after
//!   `agent_end`. Waiting for process exit while keeping stdin open would hang;
//! * closing stdin is the orderly shutdown. Give it a moment to exit, then kill
//!   whatever is left.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::adapter::{
    AdapterEvent, Cancel, CompactOutcome, ContextUsage, RunOutcome, SessionAdapter, Turn,
};
use crate::error::{Error, Result};
use crate::model::{
    EventKind, OpenedSession, ResolvedRef, RunStatus, SessionCapabilities, SessionContext,
    SessionSpec, UiAnswer, UiRequest,
};
use crate::subagent::{SubAgentReport, SubAgentStatus};

/// Adapter id, matching the catalog.
pub const ID: &str = "pi";

/// One line of input for the run loop: runtime output, or a steer this build
/// injected and must therefore record itself.
enum Feed {
    Line(String),
    Steer {
        text: String,
        context: Vec<ResolvedRef>,
    },
}

/// The `user_steer` event for one injected steer.
///
/// `text` is what the reader typed; `context` is the resolved attachment
/// metadata the service already planned. Keep old text-only events unchanged
/// and only add `context` when at least one reference travelled with it.
fn steer_event(text: String, context: &[ResolvedRef]) -> AdapterEvent {
    let mut payload = serde_json::json!({ "text": text });
    if !context.is_empty() {
        payload["context"] =
            serde_json::to_value(context).unwrap_or_else(|_| serde_json::Value::Array(Vec::new()));
    }
    AdapterEvent::new(EventKind::UserSteer, payload)
}

/// A turn that is still streaming: the pipe into pi and the loop's feed.
struct LiveRun {
    stdin: ChildStdin,
    feed: mpsc::Sender<Feed>,
}

/// Pick the directory that holds this conversation's pi transcript.
///
/// The default per-conversation directory (`<state_dir>/<session-id>`) is
/// already inside the workspace, so the transcript belongs right there and the
/// user sees one folder per conversation. A conversation explicitly bound to
/// one of the user's own projects must NOT have runtime files dropped into it;
/// for those we return `None` and the caller uses a dedicated
/// `<state_dir>/<native-id>` folder instead.
fn session_dir_for(context: &SessionContext, cwd: &str) -> Option<PathBuf> {
    if cwd.trim().is_empty() {
        return None;
    }
    let root = context.state_dir.to_string_lossy().to_lowercase();
    let candidate = cwd.to_lowercase();
    if candidate.starts_with(&root) {
        Some(PathBuf::from(cwd))
    } else {
        None
    }
}

/// Rewrite a persisted native `pi-subagents` roster back to the legacy
/// synchronous `subagent` description. A session opened while native mode was
/// active stores the native roster (`async: true/false`, `boundedFanout`,
/// `asyncByDefault`) in its append prompt; when the same session is later run
/// in legacy mode those capabilities do not exist and the retired
/// `background_worker` tool is not loaded, so the prompt must not promise them.
///
/// Non-roster append text and already-legacy blocks are returned unchanged.
#[must_use]
pub(crate) fn rewrite_native_roster_for_legacy(append: &str) -> String {
    const HEADER: &str = "## 子 agent（委派）";
    let Some(start) = append.find(HEADER) else {
        return append.to_owned();
    };
    let rest = &append[start..];
    let end = rest.find("\n## ").map_or(append.len(), |offset| start + offset);
    let block = &append[start..end];
    let native_markers = ["`async: true`", "`async: false`", "boundedFanout", "asyncByDefault"];
    if !native_markers.iter().any(|marker| block.contains(marker)) {
        return append.to_owned();
    }
    let agents: Vec<&str> = block
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("- `") && line.contains(" — "))
        .collect();
    let concurrency = block
        .lines()
        .find_map(|line| {
            line.split("同时最多并行 ")
                .nth(1)
                .and_then(|tail| tail.split_whitespace().next())
                .and_then(|value| value.parse::<u32>().ok())
        })
        .unwrap_or(4);
    let policy = if block.contains("用户没有点名某个子 agent 时不要委派") {
        "explicit"
    } else {
        "auto"
    };
    let mut replacement = String::from(HEADER);
    replacement.push_str("\n\n");
    replacement.push_str(
        "下面这些子 agent 可以直接用 `subagent` 工具调用：`agent` 填左边的名字，`task` 写要它做的事。每个子 agent 是独立进程、独立上下文，适合边界清楚、能独立完成、结论能压缩成一段话的活。\n\n",
    );
    for agent in agents {
        replacement.push_str(agent);
        replacement.push('\n');
    }
    replacement.push_str("\n规则：\n");
    replacement.push_str("- 先判断值不值得委派：一句话能做完、或者需要你手上已有上下文的事，自己做更快。\n");
    replacement.push_str(
        "- 只有名字和任务真的对得上才用。上面没有合适的就自己做，不要硬套一个名字，也不要编名字——编出来的名字会直接失败。\n",
    );
    if policy == "explicit" {
        replacement.push_str("- 用户没有点名某个子 agent 时不要委派：自己完成。\n");
    }
    if concurrency > 0 {
        replacement.push_str(&format!("- 同时最多并行 {concurrency} 个子任务。\n"));
    }
    replacement.push_str(
        "- 调用 `subagent` 时同步等待结果：本轮必须等子 agent 返回后才能继续，不要假定会在后台异步执行。\n",
    );
    let mut out = String::with_capacity(append.len() + replacement.len());
    out.push_str(&append[..start]);
    out.push_str(&replacement);
    out.push_str(&append[end..]);
    out
}

/// pi's built-in tools. Naming all of them means "the defaults", not "narrow".
const BUILTIN_TOOLS: [&str; 7] = ["read", "write", "edit", "bash", "grep", "find", "ls"];

/// The tool a headless run must never offer: the model would ask a question and
/// wait for an answer nothing in this build can give.
const HEADLESS_EXCLUDE: &str = "ask_question";

/// `--tools` / `--exclude-tools` for one run.
///
/// A full allowlist (`--tools read,write,edit,bash,grep,find,ls,subagent`) is the
/// obvious encoding of "exactly these tools" and it is wrong for a *resumed*
/// session: measured on pi 1.5.0, resuming a session whose transcript recorded a
/// loadout without `subagent` restores that old loadout and drops the extension
/// tool, even though the extension is installed and the name is in the
/// allowlist. The session then answers "I don't have a subagent tool" and the
/// model improvises by spawning `pi -p` through bash, which is the loop that
/// left a turn hanging for eight minutes.
///
/// Expressing the same intent as an exclusion list keeps the tool: with no
/// allowlist, pi activates extension tools that register after the transcript is
/// restored (`_restoreToolsFromTranscript` → `_buildRuntime`). Measured on the
/// same resumed session: allowlist → 7 tools, no subagent; exclusion → 9 tools,
/// including subagent.
///
/// A narrowed list (a subset of the built-ins) keeps the allowlist: the point
/// there is to remove tools, and exclusions cannot express "only read and grep".
fn tool_flags(tools: &[String]) -> Vec<String> {
    let extras: Vec<&String> = tools
        .iter()
        .filter(|tool| !BUILTIN_TOOLS.contains(&tool.as_str()))
        .collect();
    // An explicit `ask_question` is the caller's decision, not silence to
    // override: only a widened list that does *not* name it becomes exclusions.
    let widened = !extras.is_empty()
        && BUILTIN_TOOLS
            .iter()
            .all(|builtin| tools.iter().any(|tool| tool == builtin))
        && !extras.iter().any(|tool| tool.as_str() == HEADLESS_EXCLUDE);
    if widened {
        vec!["--exclude-tools".to_string(), HEADLESS_EXCLUDE.to_string()]
    } else {
        vec!["--tools".to_string(), tools.join(",")]
    }
}

/// Native mode configuration attached to a bundled Pi adapter by the desktop
/// host only when the explicit native switch and execution gate are both open.
struct NativeAdapterConfig {
    data_dir: PathBuf,
    catalog: Vec<crate::subagents::ModelCatalogEntry>,
}

/// Pi adapter.
///
/// Either a discovered executable ([`PiAdapter::new`], development and tests) or
/// the runtime that ships inside the installer ([`PiAdapter::bundled`], ADR
/// 0009). The bundled shape starts `node <cli>` with `PI_CODING_AGENT_DIR`
/// pinned, which is what makes every turn read and write the Anvil data
/// directory no matter what the user's shell or PATH says.
pub struct PiAdapter {
    executable: Option<PathBuf>,
    bundled: Option<anvil_catalog::runtime::bundled::BundledPi>,
    /// Set when the bundled runtime could not be loaded. Opening a session then
    /// fails with this text instead of falling back to `PATH`.
    blocked: Option<String>,
    /// Present only for a gate-open native Pi adapter: isolated launch args,
    /// sanitized environment, and automatic PI-SUBAGENT-05 record projection.
    native: Option<NativeAdapterConfig>,
    /// The pipe into each session's live RPC process, so a steer can reach the
    /// turn that is streaming right now. Keyed by the runtime's session id.
    live: Mutex<HashMap<String, LiveRun>>,
    /// Questions this runtime is waiting on, answered from the page.
    uis: crate::ui::ExtensionUis,
}

impl PiAdapter {
    #[must_use]
    pub fn new(executable: Option<PathBuf>) -> Self {
        Self {
            executable,
            bundled: None,
            blocked: None,
            native: None,
            live: Mutex::new(HashMap::new()),
            uis: crate::ui::extension_uis(),
        }
    }

    /// The adapter for the Pi this app carries.
    ///
    /// `executable` stays empty on purpose: the launch shape is `node <cli>`,
    /// not one file, and a missing bundled runtime has to read as a bundled
    /// error rather than as "pi was not found on PATH".
    #[must_use]
    pub fn bundled(bundle: anvil_catalog::runtime::bundled::BundledPi) -> Self {
        Self {
            executable: None,
            bundled: Some(bundle),
            blocked: None,
            native: None,
            live: Mutex::new(HashMap::new()),
            uis: crate::ui::extension_uis(),
        }
    }

    /// The bundled runtime is broken: every turn fails with the reason.
    ///
    /// The alternative — no adapter, or the system one — would either look like
    /// "pi is not installed" or start the machine's own copy, and this build
    /// runs only the one it shipped (ADR 0009). Nothing is spawned; the reason
    /// the loader gave is what the page shows.
    #[must_use]
    pub fn unavailable(reason: String) -> Self {
        Self {
            executable: None,
            bundled: None,
            blocked: Some(reason),
            native: None,
            live: Mutex::new(HashMap::new()),
            uis: crate::ui::extension_uis(),
        }
    }

    /// Bundled runtime configured for the isolated native `pi-subagents`
    /// policy. Constructed only when the explicit native switch and native
    /// execution gate are open; legacy mode never uses this path.
    #[must_use]
    pub fn bundled_native(
        bundle: anvil_catalog::runtime::bundled::BundledPi,
        data_dir: PathBuf,
        catalog: Vec<crate::subagents::ModelCatalogEntry>,
    ) -> Self {
        Self {
            executable: None,
            bundled: Some(bundle),
            blocked: None,
            native: Some(NativeAdapterConfig { data_dir, catalog }),
            live: Mutex::new(HashMap::new()),
            uis: crate::ui::extension_uis(),
        }
    }

    /// The bundled runtime, when this adapter drives one.
    #[must_use]
    pub fn bundle(&self) -> Option<&anvil_catalog::runtime::bundled::BundledPi> {
        self.bundled.as_ref()
    }

    fn executable(&self) -> Result<&PathBuf> {
        if let Some(reason) = &self.blocked {
            return Err(Error::NotFound(reason.clone()));
        }
        if self.bundled.is_some() {
            // A bundled adapter never resolves a file to execute; `command`
            // builds the `node <cli>` pair instead.
            return Err(Error::Failed(
                "bug: the bundled pi has no single executable".into(),
            ));
        }
        self.executable.as_ref().ok_or_else(|| {
            Error::NotFound("pi executable not found on PATH (install pi or fix PATH)".into())
        })
    }

    /// Fail now if the bundled runtime cannot be started, so a misconfigured
    /// install reads as a bundled error at open time rather than at the first
    /// message.
    fn check_runnable(&self) -> Result<()> {
        if let Some(reason) = &self.blocked {
            return Err(Error::NotFound(reason.clone()));
        }
        match &self.bundled {
            Some(bundle) => {
                if !bundle.node.is_file() || !bundle.cli.is_file() {
                    return Err(Error::NotFound(format!(
                        "the bundled pi runtime is incomplete ({} or {} is missing); reinstall Anvil",
                        bundle.node.display(),
                        bundle.cli.display()
                    )));
                }
                Ok(())
            }
            None => self.executable().map(|_| ()),
        }
    }

    fn command(
        &self,
        context: &SessionContext,
        opened: &OpenedSession,
        allow_tools: bool,
        tools: &[String],
    ) -> Result<Command> {
        if let (Some(bundle), Some(native)) = (&self.bundled, &self.native) {
            return self.native_command(context, opened, bundle, native);
        }
        let mut command = match &self.bundled {
            Some(bundle) => bundle.command(),
            None => super::command_for(self.executable()?),
        };
        // One directory per conversation. When the conversation is not bound to
        // a user project, its cwd already is `<state_dir>/<session-id>`, so the
        // pi transcript lives right there. A conversation bound to a real
        // project keeps its transcript under `<state_dir>/<native-id>` instead,
        // so the user's project tree is never polluted with runtime files.
        let session_dir = session_dir_for(context, &opened.cwd)
            .unwrap_or_else(|| context.state_dir.join(&opened.native_id));
        std::fs::create_dir_all(&session_dir)?;
        // The child runs inside the project directory now, so a relative
        // `--session-dir` would land inside the user's project. Resolve it once.
        let session_dir = std::fs::canonicalize(&session_dir).unwrap_or(session_dir);

        command
            .arg("--mode")
            .arg("rpc")
            .arg("--session-id")
            .arg(&opened.native_id)
            .arg("--session-dir")
            .arg(&session_dir)
            // An empty model means "whatever pi is configured with": passing
            // `--model ""` would fail the run before any work starts.
            .current_dir(&opened.cwd)
            // RPC mode reads commands from stdin until it is closed. Unlike
            // print mode, an open pipe here is the protocol, not a hang.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !opened.model.trim().is_empty() {
            command.arg("--model").arg(&opened.model);
        }
        if !allow_tools {
            command.arg("--no-tools");
        } else if !tools.is_empty() {
            for flag in tool_flags(tools) {
                command.arg(flag);
            }
        }
        // Project-local trust. A print-mode run cannot show the trust prompt, so
        // without an override the folder's `.pi/extensions`, `.pi/skills`,
        // `.pi/settings.json` and `.pi/mcp.json` are skipped. The permission
        // picker decides per turn whether to load them.
        match opened.project_trust {
            Some(true) => {
                command.arg("--approve");
            }
            Some(false) => {
                command.arg("--no-approve");
            }
            None => {}
        }
        // Persona. `--system-prompt` replaces the coding-assistant prompt, which
        // is what an agent means: the user wrote who this agent is. Variables are
        // rendered here because the values are per session, not per save.
        if !opened.system_prompt.trim().is_empty() {
            let rendered = crate::persona::render(
                &opened.system_prompt,
                &crate::persona::PersonaVars {
                    repo_path: crate::persona::display_path(&opened.cwd),
                    model: &opened.model,
                    agent: &opened.agent_id,
                    date: &crate::clock::today(),
                },
            );
            command.arg("--system-prompt").arg(rendered);
        }
        if !opened.append_system_prompt.trim().is_empty() {
            let append =
                rewrite_native_roster_for_legacy(&opened.append_system_prompt);
            command.arg("--append-system-prompt").arg(append);
        }
        if !opened.thinking.trim().is_empty() {
            command.arg("--thinking").arg(opened.thinking.trim());
        }
        for skill in &opened.skills {
            if !skill.trim().is_empty() {
                command.arg("--skill").arg(skill);
            }
        }
        Ok(command)
    }

    /// Isolated native launch: bundled Node + Pi with only the validated
    /// `pi-subagents` policy extension (and built-in tool search), sanitized
    /// environment, isolated agent/session roots and mounted provider state.
    fn native_command(
        &self,
        _context: &SessionContext,
        opened: &OpenedSession,
        bundle: &anvil_catalog::runtime::bundled::BundledPi,
        native: &NativeAdapterConfig,
    ) -> Result<Command> {
        crate::native_subagents::ensure_native_platform_supported().map_err(Error::Failed)?;
        // Pi's `models.json` schema silently uses 16384 output tokens when a
        // custom model omits `maxTokens`; reasoning can spend the whole budget
        // and return an empty reply. Fill a safe budget before Pi starts.
        let _ = anvil_catalog::providers::ensure_custom_models_runtime_limits(&native.data_dir);
        let args = crate::native_subagents::native_extension_args(bundle, &native.data_dir)
            .map_err(Error::Failed)?;
        let mounted = crate::native_subagents::mount_native_provider_state(&native.data_dir)
            .map_err(Error::Failed)?;
        let parent_env: Vec<(String, String)> = std::env::vars().collect();
        let env = crate::native_subagents::native_child_environment(
            bundle,
            &native.data_dir,
            &parent_env,
            &[],
        )
        .map_err(Error::Failed)?;
        let (roots, _root) =
            crate::native_subagents::roots(&native.data_dir).map_err(Error::Failed)?;
        let session_dir = PathBuf::from(&roots.sessions_dir).join(&opened.native_id);
        std::fs::create_dir_all(&session_dir)?;
        let session_dir = std::fs::canonicalize(&session_dir).unwrap_or(session_dir);
        let _ = mounted;
        let mut command = Command::new(&bundle.node);
        anvil_catalog::runtime::process::hide_console(&mut command);
        command.arg(&bundle.cli);
        command.env_clear();
        for (key, value) in &env {
            command.env(key, value);
        }
        command
            .arg("--mode")
            .arg("rpc")
            .arg("--session-id")
            .arg(&opened.native_id)
            .arg("--session-dir")
            .arg(&session_dir)
            .current_dir(&opened.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for arg in &args {
            command.arg(arg);
        }
        if !opened.model.trim().is_empty() {
            command.arg("--model").arg(&opened.model);
        }
        if !opened.system_prompt.trim().is_empty() {
            let rendered = crate::persona::render(
                &opened.system_prompt,
                &crate::persona::PersonaVars {
                    repo_path: crate::persona::display_path(&opened.cwd),
                    model: &opened.model,
                    agent: &opened.agent_id,
                    date: &crate::clock::today(),
                },
            );
            command.arg("--system-prompt").arg(rendered);
        }
        if !opened.append_system_prompt.trim().is_empty() {
            // Existing sessions persist the delegation block they were opened
            // with. Rewrite the legacy background_worker roster so resumed
            // native conversations point at Pi's own async `subagent` tool.
            let append = crate::subagents::rewrite_legacy_roster_for_native(
                &opened.append_system_prompt,
            );
            command.arg("--append-system-prompt").arg(append);
        }
        if !opened.thinking.trim().is_empty() {
            command.arg("--thinking").arg(opened.thinking.trim());
        }
        Ok(command)
    }
}

/// The MIME type of one attached picture, from its extension or magic bytes.
fn image_mime(path: &std::path::Path, bytes: &[u8]) -> &'static str {
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => return "image/jpeg",
        "png" => return "image/png",
        "gif" => return "image/gif",
        "webp" => return "image/webp",
        "bmp" => return "image/bmp",
        _ => {}
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(b"BM") {
        "image/bmp"
    } else {
        "application/octet-stream"
    }
}

/// Encode image files as pi's `images` content blocks.
///
/// Pi's RPC prompt and steer commands take pictures in a dedicated `images`
/// array (`{type:"image", data:<base64>, mimeType}`), not as `@path` tokens in
/// the message: `@file` arguments are rejected in RPC mode and a bare path is
/// just text to the model. Sending the actual data is what lets a multimodal
/// model see the image instead of asking a tool to OCR it locally.
fn image_blocks(images: &[PathBuf]) -> Result<Vec<Value>> {
    let mut blocks = Vec::with_capacity(images.len());
    for image in images {
        let raw = std::fs::read(image).map_err(|error| {
            Error::NotFound(format!("{}: {error}", image.display()))
        })?;
        if raw.is_empty() {
            return Err(Error::Rejected(format!(
                "{} is an empty image",
                image.display()
            )));
        }
        blocks.push(serde_json::json!({
            "type": "image",
            "data": crate::preview::base64(&raw),
            "mimeType": image_mime(image, &raw),
        }));
    }
    Ok(blocks)
}

/// A pi RPC command carrying a message and its image content blocks.
fn message_command(
    id: &str,
    kind: &str,
    message: &str,
    images: &[Value],
) -> Value {
    let mut command = serde_json::json!({
        "id": id,
        "type": kind,
        "message": message,
    });
    if !images.is_empty() {
        command["images"] = Value::Array(images.to_vec());
    }
    command
}

fn prompt_command(id: &str, prompt: &str, images: &[Value]) -> Value {
    message_command(id, "prompt", prompt, images)
}

impl SessionAdapter for PiAdapter {
    fn id(&self) -> &str {
        ID
    }

    fn capabilities(&self) -> SessionCapabilities {
        SessionCapabilities {
            streaming: true,
            resume: true,
            abort: true,
            tools: true,
            // Pi asks for approval through extension UI requests, which this
            // build does not answer yet; R2-03 turns this on.
            approvals: false,
            compact: true,
            fork: true,
            usage: true,
        }
    }

    /// Pi accepts base64 image content blocks in its prompt/steer commands.
    fn supports_images(&self) -> bool {
        true
    }

    fn open(&self, context: &SessionContext, spec: &SessionSpec) -> Result<OpenedSession> {
        // Resolve the launch shape now so a misconfigured host fails at open
        // time, not at the first message.
        self.check_runnable()?;
        let native_id = spec
            .native_id
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| format!("anvil-{}", crate::clock::unix_millis()));
        // Per-conversation directory (see `session_dir_for` / `command`).
        let session_dir = session_dir_for(context, &spec.cwd)
            .unwrap_or_else(|| context.state_dir.join(&native_id));
        std::fs::create_dir_all(&session_dir)?;
        // Conversations created before per-session directories kept their
        // transcript in the shared `<state_dir>/pi/` folder. Copy the matching
        // file across so resuming an old conversation still finds it. pi names
        // files `<timestamp>_<native-id>.jsonl`.
        let legacy_dir = context.state_dir.join(ID);
        if legacy_dir.is_dir() {
            let suffix = format!("_{native_id}.jsonl");
            if let Ok(entries) = std::fs::read_dir(&legacy_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.ends_with(&suffix) {
                        let target = session_dir.join(name.as_ref());
                        if !target.exists() {
                            let _ = std::fs::copy(entry.path(), &target);
                        }
                    }
                }
            }
        }
        Ok(OpenedSession {
            permission: String::new(),
            runtime_id: ID.to_string(),
            native_id,
            model: spec.model.clone(),
            cwd: spec.cwd.clone(),
            allow_tools: spec.allow_tools,
            tools: spec.tools.clone(),
            agent_id: spec.agent_id.clone(),
            thinking: spec.thinking.clone(),
            system_prompt: spec.system_prompt.clone(),
            append_system_prompt: spec.append_system_prompt.clone(),
            // Trust is a per-turn decision (see `permission_plan`); opening a
            // session never loads a folder's `.pi` on its own.
            project_trust: None,
            skills: spec.skills.clone(),
        })
    }

    fn send(
        &self,
        context: &SessionContext,
        opened: &OpenedSession,
        prompt: &str,
        cancel: &Cancel,
        sink: &mut dyn FnMut(AdapterEvent),
    ) -> Result<RunOutcome> {
        self.send_turn(context, opened, &Turn::text(prompt), cancel, sink)
    }

    fn send_turn(
        &self,
        context: &SessionContext,
        opened: &OpenedSession,
        turn: &Turn<'_>,
        cancel: &Cancel,
        sink: &mut dyn FnMut(AdapterEvent),
    ) -> Result<RunOutcome> {
        let mut child = self
            .command(context, opened, opened.allow_tools, &opened.tools)?
            .spawn()
            .map_err(|error| Error::Failed(format!("spawn pi: {error}")))?;

        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Io("pi stdin was not piped".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Io("pi stdout was not piped".into()))?;
        // stderr is diagnostics, never protocol data. Draining it keeps a
        // chatty runtime from filling the pipe and blocking mid-turn; the tail
        // is the only place an early exit explains itself ("not signed in").
        let diagnostics = std::sync::Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let diagnostics = diagnostics.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr)
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    if let Ok(mut text) = diagnostics.lock() {
                        text.push_str(&line);
                        text.push('\n');
                        // Only the tail is worth keeping; a long debug stream
                        // must not grow without bound.
                        if text.len() > 8_192 {
                            let cut = text.len() - 8_192;
                            let keep = text.split_off(cut);
                            *text = keep;
                        }
                    }
                }
            });
        }

        let (sender, receiver) = mpsc::channel::<Feed>();
        let lines = sender.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if lines.send(Feed::Line(line)).is_err() {
                    break;
                }
            }
        });

        // The prompt is a command now. It goes out before the first read so a
        // fast completion cannot land before the loop is listening.
        let images = match image_blocks(turn.images) {
            Ok(images) => images,
            Err(error) => {
                super::kill_tree(&mut child);
                return Err(error);
            }
        };
        let prompt = prompt_command("turn-1", turn.prompt, &images);
        if let Err(error) = write_command(&mut stdin, &prompt) {
            super::kill_tree(&mut child);
            return Err(Error::Failed(format!("pi refused the prompt: {error}")));
        }
        // Register the pipe *after* the prompt: a steer that arrives while the
        // process is starting finds the run as soon as it is listening.
        self.register_live(&opened.native_id, stdin, sender);

        // PI-SUBAGENT-06 automatic host binding: only a gate-open native
        // adapter with a validated owner session projects raw RPC records into
        // the host lifecycle/evidence store. Legacy adapters take `None`.
        let native_bridge = match (&self.native, turn.owner_session.is_empty()) {
            (Some(native), false) => {
                crate::native_lifecycle::NativeSessionBridge::new(&native.data_dir, turn.owner_session)
                    .map(|bridge| (bridge, native))
                    .ok()
            }
            _ => None,
        };
        let native_context = native_bridge.as_ref().map(|(_, native)| {
            let parent_model = if opened.model.trim().is_empty() {
                None
            } else {
                let (provider, id) = crate::subagents::split_provider_id(&opened.model);
                Some((provider.unwrap_or_default(), id))
            };
            // PI-SUBAGENT-06: capture the live parent Pi identity right after
            // spawn, before the RPC loop starts, so it is still visible in the
            // process table. Bindings created during this turn then carry the
            // parent from the start; a binding with `parent: null` used to
            // suppress the host wake forever once the turn exited. A bounded
            // retry covers the process table lagging behind spawn; the
            // settle-time attach stays as a fallback and a failure here is
            // logged without blocking the turn. The identity is only used for
            // liveness; the host never signals the parent.
            let mut parent = None;
            let mut capture_error: Option<String> = None;
            // Prefer the direct Child handle (Windows: GetProcessTimes +
            // ProcessCommandLineInformation on the handle returned by
            // CreateProcess), which does not depend on the process table
            // snapshot seeing or opening the just-spawned child.
            match crate::native_lifecycle::capture_parent_identity_from_child(&child) {
                Ok(identity) => parent = Some(identity),
                Err(error) => capture_error = Some(error),
            }
            if parent.is_none() {
                for attempt in 0..10 {
                    match crate::native_lifecycle::list_processes() {
                        Ok(rows) => {
                            match crate::native_lifecycle::capture_parent_identity(
                                child.id(),
                                &rows,
                            ) {
                                Ok(identity) => {
                                    parent = Some(identity);
                                    break;
                                }
                                Err(error) => capture_error = Some(error),
                            }
                        }
                        Err(error) => {
                            capture_error = Some(format!("process table unavailable: {error}"));
                        }
                    }
                    if attempt < 9 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
            }
            if parent.is_none()
                && let Some(error) = capture_error
            {
                eprintln!("anvil: native parent identity capture at spawn failed: {error}");
            }
            crate::native_lifecycle::NativeProjectionContext {
                cwd: opened.cwd.clone(),
                parent_model,
                catalog: native.catalog.clone(),
                parent,
                host_deadline_cap_ms: None,
            }
        });
        let mut native_projected_runs: Vec<String> = Vec::new();
        // PI-SUBAGENT-07: bounded streamed progress is opt-in and default off.
        let native_progress_limits = native_bridge.as_ref().and_then(|(_, native)| {
            crate::native_capabilities::advanced_capabilities(&native.data_dir)
                .ok()
                .filter(|capabilities| capabilities.streaming_progress)
                .map(|capabilities| capabilities.limits)
        });

        // No deadline by default. A turn ends when pi finishes, fails, or the
        // user stops it; `run_timeout` is only set by tests and the report
        // example, which need a broken adapter to fail instead of hang. Cutting
        // real turns at a round number threw away replies that were still being
        // written — a run that reads files and reasons between them can take
        // far longer than any fixed budget, and that is work, not a hang.
        let deadline = context.run_timeout.map(|budget| Instant::now() + budget);
        let mut deltas = String::new();
        // One entry per `turn_end`. A steered run produces several: the work
        // before the steer, then the work after it. Every message counts as the
        // run's answer, so they are joined rather than overwritten.
        let mut turns_text: Vec<String> = Vec::new();
        // A steered run speaks in several turns: the answer before the steer and
        // the one after it. Only then is the run's text their sum; an ordinary
        // multi-step run ends with the one message that is its answer.
        let mut steered = false;
        let mut usage: Option<Value> = None;
        let mut failure: Option<String> = None;
        // Pi retries a rejected provider call itself: the child stays alive, no
        // token arrives, and the only record of the reason is `auto_retry_start`.
        // Keep that message for the failure text when the run ends.
        let mut retry_error: Option<String> = None;
        // A retry cycle that ended unsuccessfully (`auto_retry_end`).
        let mut retry_final_error: Option<String> = None;
        // The final assistant turn's own stop reason. Pi reports a provider
        // failure (429, 5xx, refused credentials) as an assistant message with
        // `stopReason: "error"` and still exits 0 after `agent_settled`; without
        // tracking it here the turn looked completed with no answer.
        let mut turn_error: Option<String> = None;
        let mut settled = false;

        while !settled {
            if cancel.is_cancelled() {
                self.forget_live(&opened.native_id);
                super::kill_tree(&mut child);
                sink(AdapterEvent::new(
                    EventKind::Aborted,
                    serde_json::json!({ "reason": "user" }),
                ));
                return Ok(RunOutcome::aborted(&deltas));
            }
            if let Some(deadline) = deadline
                && Instant::now() >= deadline
            {
                self.forget_live(&opened.native_id);
                super::kill_tree(&mut child);
                return Err(Error::Timeout(format!(
                    "pi did not finish within {:?}",
                    context.run_timeout.unwrap_or_default()
                )));
            }
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(Feed::Steer { text, context }) => {
                    steered = true;
                    // pi keeps the text in its own queue; recording it here is
                    // what puts the row in this run's ledger at the moment it
                    // was injected instead of after the answer.
                    sink(steer_event(text, &context));
                }
                Ok(Feed::Line(line)) => {
                    let Some(value) = parse_line(&line) else {
                        continue;
                    };
                    if value.get("type").and_then(Value::as_str) == Some("agent_settled") {
                        settled = true;
                    }
                    // A refused prompt is a turn that never started. In rpc mode
                    // pi answers the receipt and then waits for the next command
                    // instead of exiting, so without settling here the loop waits
                    // for an `agent_settled` that will never come — and the turn
                    // holds the session lock for as long as the app is open. The
                    // reason is recorded by `translate` below.
                    if prompt_refused(&value) {
                        settled = true;
                    }
                    // Pi echoes the session it opened. If it is not the one we
                    // asked for, the user's next turn would land somewhere else,
                    // so this is an error rather than a curiosity.
                    if value.get("type").and_then(Value::as_str) == Some("session") {
                        let reported = value.get("id").and_then(Value::as_str).unwrap_or("");
                        if !reported.is_empty() && reported != opened.native_id {
                            sink(AdapterEvent::new(
                                EventKind::Error,
                                serde_json::json!({
                                    "message": format!(
                                        "pi opened session {reported} instead of {}",
                                        opened.native_id
                                    )
                                }),
                            ));
                        }
                        continue;
                    }
                    // Retry and final-turn state. Recorded for the failure text;
                    // none of these move the silence deadline.
                    match value.get("type").and_then(Value::as_str) {
                        Some("auto_retry_start") => {
                            retry_final_error = None;
                            if let Some(message) = value
                                .get("errorMessage")
                                .and_then(Value::as_str)
                                .and_then(provider_error_text)
                            {
                                retry_error = Some(message);
                            }
                        }
                        Some("auto_retry_end") => {
                            let success = value
                                .get("success")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            if success {
                                retry_final_error = None;
                                turn_error = None;
                            } else {
                                retry_final_error = value
                                    .get("finalError")
                                    .and_then(Value::as_str)
                                    .and_then(provider_error_text)
                                    .or_else(|| retry_error.clone())
                                    .or_else(|| Some(DEFAULT_PROVIDER_ERROR.to_string()));
                            }
                        }
                        Some("turn_end") => {
                            let message = value.get("message");
                            let stop = message
                                .and_then(|message| message.get("stopReason"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if stop == "error" {
                                turn_error = Some(
                                    message
                                        .and_then(|message| message.get("errorMessage"))
                                        .and_then(Value::as_str)
                                        .and_then(provider_error_text)
                                        .or_else(|| retry_error.clone())
                                        .or_else(|| retry_final_error.clone())
                                        .unwrap_or_else(|| DEFAULT_PROVIDER_ERROR.to_string()),
                                );
                            } else {
                                // A later clean turn (including the answer a retry
                                // produced) supersedes an earlier failed attempt.
                                turn_error = None;
                                retry_final_error = None;
                            }
                        }
                        _ => {}
                    }
                    // An extension asked the user something. pi blocks until the
                    // answer is written back, so the request has to reach the
                    // page and the answer has to come back the same way.
                    if value.get("type").and_then(Value::as_str) == Some("extension_ui_request") {
                        let request = ui_request(&value);
                        let request_id = request.id.clone();
                        let expects_answer = request.expects_answer();
                        let timeout = request
                            .timeout_ms
                            .map(Duration::from_millis)
                            .map(|budget| budget + Duration::from_secs(2));
                        sink(AdapterEvent::new(
                            EventKind::ExtensionUi,
                            serde_json::to_value(&request).unwrap_or(serde_json::Value::Null),
                        ));
                        if expects_answer {
                            // "Full control" means the user already said they
                            // trust this workspace, so a question the runtime
                            // asks on its own is answered for them: the turn
                            // must not stop on a card the user did not expect.
                            let automatic = automatic_answer(&request, &opened.permission);
                            let (answer, auto) = match automatic {
                                Some(answer) => (answer, true),
                                None => (self.uis.ask(request, timeout, cancel), false),
                            };
                            let _ = self.answer_ui(&opened.native_id, &request_id, &answer);
                            sink(AdapterEvent::new(
                                EventKind::ExtensionUiResolved,
                                serde_json::json!({
                                    "id": request_id,
                                    "cancelled": answer.cancelled,
                                    "confirmed": answer.confirmed,
                                    "value": answer.value,
                                    "auto": auto,
                                }),
                            ));
                        }
                        continue;
                    }
                    if let (Some((bridge, _)), Some(context)) =
                        (&native_bridge, &native_context)
                    {
                        let now = crate::native_lifecycle::now_unix_ms();
                        match bridge.project_record(&value, context, now) {
                            Ok(projections) => {
                                for projection in projections {
                                    if let Some(run_id) = projection.run_id {
                                        if !native_projected_runs.contains(&run_id) {
                                            native_projected_runs.push(run_id);
                                        }
                                    }
                                }
                            }
                            Err(error) => {
                                eprintln!("anvil: native subagent projection failed: {error}");
                            }
                        }
                    }
                    for event in translate_with_capabilities(&value, native_progress_limits.as_ref()) {
                        if event.kind == EventKind::TextDelta
                            && let Some(delta) = event.payload.get("delta").and_then(Value::as_str)
                        {
                            deltas.push_str(delta);
                        }
                        if event.kind == EventKind::Error {
                            failure = event
                                .payload
                                .get("message")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                                .or_else(|| Some(event.payload.to_string()));
                        }
                        if let Some(found) = event.payload.get("finalText").and_then(Value::as_str)
                            && !found.trim().is_empty()
                        {
                            turns_text.push(found.to_string());
                        }
                        if let Some(found) = event.payload.get("usage")
                            && !found.is_null()
                        {
                            usage = Some(found.clone());
                        }
                        sink(event);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        // PI-SUBAGENT-06: capture the live parent Pi identity at settle (its
        // process title is `pi`, matching what the host observer checks) and
        // attach it to bindings created during this turn. The identity is used
        // only for liveness; the host never signals the parent.
        if !native_projected_runs.is_empty() {
            if let Some((_, native)) = &native_bridge {
                let now = crate::native_lifecycle::now_unix_ms();
                let captured = crate::native_lifecycle::capture_parent_identity_from_child(&child)
                    .or_else(|handle_error| {
                        let rows = crate::native_lifecycle::list_processes()?;
                        crate::native_lifecycle::capture_parent_identity(child.id(), &rows)
                            .map_err(|table_error| format!("{handle_error}; {table_error}"))
                    });
                match captured {
                    Ok(identity) => {
                        if let Err(error) =
                            crate::native_lifecycle::attach_parent_identity_if_missing(
                                &native.data_dir,
                                &native_projected_runs,
                                &identity,
                                now,
                            )
                        {
                            eprintln!("anvil: native parent identity attach failed: {error}");
                        }
                    }
                    Err(error) => {
                        eprintln!("anvil: native parent identity capture failed: {error}");
                    }
                }
            }
        }
        // Orderly shutdown: closing the pipe and giving pi a moment to flush its
        // session file. `forget_live` drops the only handle to stdin, which is
        // the EOF pi treats as "shut down"; a runtime that ignores it is killed
        // rather than blocking the turn forever.
        self.forget_live(&opened.native_id);
        let status = wait_briefly(&mut child);
        let text = if turns_text.is_empty() {
            deltas.clone()
        } else if steered {
            turns_text.join("\n\n")
        } else {
            turns_text.last().cloned().unwrap_or_else(|| deltas.clone())
        };
        let stderr_tail = diagnostics
            .lock()
            .map(|text| text.trim().to_string())
            .unwrap_or_default();
        // The provider error the final assistant turn ended with, if any. A
        // successful retry cleared it; a failed one keeps the provider's own
        // message rather than the bare process exit.
        let provider_error = turn_error.clone().or_else(|| retry_final_error.clone());
        // Windows Node can abort in libuv async teardown after Pi has already
        // settled the turn and emitted its final text. Only that exact
        // shutdown-stage assertion, with a settled turn, no failure/provider
        // error and real answer text, is a diagnostic rather than a failed turn.
        let shutdown_assertion = should_ignore_libuv_shutdown_assertion(
            settled,
            failure.is_some(),
            provider_error.is_some(),
            retry_error.is_some(),
            &text,
            &stderr_tail,
        );

        if let Some(failure) = failure {
            return Ok(RunOutcome {
                status: RunStatus::Failed,
                text,
                error: Some(failure),
                usage,
                native_id: None,
            });
        }
        if !status.success() {
            if shutdown_assertion {
                eprintln!(
                    "anvil: ignoring Windows libuv async shutdown assertion after settled turn: {}",
                    last_line(&stderr_tail)
                );
            } else {
                return Ok(RunOutcome {
                    status: RunStatus::Failed,
                    text,
                    // The exit code alone says nothing actionable; the provider's own
                    // message is what the page can show.
                    error: Some(
                        provider_error
                            .clone()
                            .or_else(|| retry_error.clone())
                            .unwrap_or_else(|| {
                                if stderr_tail.is_empty() {
                                    format!("pi exited with {status}")
                                } else {
                                    last_line(&stderr_tail)
                                }
                            }),
                    ),
                    usage,
                    native_id: None,
                });
            }
        }
        if let Some(error) = provider_error {
            return Ok(RunOutcome {
                status: RunStatus::Failed,
                text,
                error: Some(error),
                usage,
                native_id: None,
            });
        }
        Ok(RunOutcome {
            status: RunStatus::Completed,
            text,
            error: None,
            usage,
            native_id: None,
        })
    }

    /// Compact the conversation stored inside pi, not just our ledger.
    ///
    /// `{"type":"compact"}` makes pi summarize older entries and persist a real
    /// compaction entry in its session file, so the next turn genuinely sees a
    /// smaller context. The short-lived child mirrors `context_usage`: open the
    /// same session, send one command, read the response, exit.
    fn compact(
        &self,
        context: &SessionContext,
        opened: &OpenedSession,
        instructions: Option<&str>,
        _sink: &mut dyn FnMut(AdapterEvent),
    ) -> Result<Option<CompactOutcome>> {
        if opened.native_id.trim().is_empty() {
            return Ok(None);
        }
        let mut child = self
            .command(context, opened, opened.allow_tools, &opened.tools)?
            .spawn()
            .map_err(|error| Error::Failed(format!("spawn pi for compact: {error}")))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Io("pi compact stdin was not piped".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Io("pi compact stdout was not piped".into()))?;
        // pi says on stderr when it cannot find the session it was pointed at
        // and opens a fresh one instead. A compaction of that empty session is
        // refused as "too small", which would read as a no-op even though the
        // real transcript was never seen — so keep the warning.
        let stderr_lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        if let Some(stderr) = child.stderr.take() {
            let sink = stderr_lines.clone();
            // Drain it so a chatty summarizer cannot block on a full pipe.
            std::thread::spawn(move || {
                for line in BufReader::new(stderr)
                    .lines()
                    .map_while(std::result::Result::ok)
                {
                    if let Ok(mut kept) = sink.lock() {
                        if kept.len() < 40 {
                            kept.push(line);
                        }
                    }
                }
            });
        }
        let (sender, receiver) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut request = serde_json::json!({ "id": "compact-1", "type": "compact" });
        if let Some(instructions) = instructions.filter(|value| !value.trim().is_empty()) {
            request["customInstructions"] = Value::String(instructions.trim().to_string());
        }
        write_command(&mut stdin, &request)
            .map_err(|error| Error::Failed(format!("ask pi to compact: {error}")))?;
        // Keep stdin open until the answer arrives. Closing it is this adapter's
        // orderly shutdown, and pi reads that as "the host is gone": the
        // summarization call was cancelled mid-flight and every real compaction
        // ended as "Compaction cancelled", which the page could only report as a
        // failure. The pipe is closed below, after the reply.

        // A summary is an LLM call; a cold provider can take minutes. The page
        // shows its own "compacting" card, so waiting here is visible.
        let deadline = Instant::now() + Duration::from_secs(600);
        let mut outcome = CompactOutcome::default();
        let mut failure: Option<String> = None;
        let mut answered = false;
        while Instant::now() < deadline {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    let Some(value) = parse_line(&line) else {
                        continue;
                    };
                    match value.get("type").and_then(Value::as_str) {
                        Some("compaction_end") => {
                            if value.get("aborted").and_then(Value::as_bool) == Some(true) {
                                failure = Some("pi aborted the context compaction".into());
                            } else if let Some(message) =
                                value.get("errorMessage").and_then(Value::as_str)
                            {
                                // "Nothing to compact" is pi's normal answer for a
                                // session under its retention budget, not a fault.
                                if let Some(reason) = nothing_to_compact(message) {
                                    outcome.skipped = Some(reason);
                                } else {
                                    failure = Some(message.to_string());
                                }
                            } else if let Some(result) = value.get("result") {
                                outcome = compact_outcome(result);
                            }
                        }
                        Some("response")
                            if value.get("command").and_then(Value::as_str) == Some("compact") =>
                        {
                            if value.get("success").and_then(Value::as_bool) == Some(true) {
                                if let Some(data) = value.get("data") {
                                    let from_response = compact_outcome(data);
                                    if !from_response.summary.is_empty() {
                                        outcome.summary = from_response.summary;
                                    }
                                    if from_response.tokens_before.is_some() {
                                        outcome.tokens_before = from_response.tokens_before;
                                    }
                                    if from_response.estimated_tokens_after.is_some() {
                                        outcome.estimated_tokens_after =
                                            from_response.estimated_tokens_after;
                                    }
                                    if from_response.first_kept_entry_id.is_some() {
                                        outcome.first_kept_entry_id =
                                            from_response.first_kept_entry_id;
                                    }
                                    if from_response.usage.is_some() {
                                        outcome.usage = from_response.usage;
                                    }
                                }
                            } else {
                                // `error` is a plain string in pi's own refusal
                                // ("Nothing to compact (session too small)") and
                                // an object elsewhere. Reading only the object
                                // shape turned every benign refusal into
                                // "pi refused the context compaction", which the
                                // page showed as a failure — and nothing was
                                // written, so a compact that could have said
                                // "already small" looked like a dead button.
                                let message = refusal_message(&value);
                                match nothing_to_compact(message) {
                                    Some(reason) => outcome.skipped = Some(reason),
                                    // The `compaction_end` event usually names
                                    // the reason first; a summary-less refusal
                                    // from the command response must not erase it.
                                    None if outcome.skipped.is_none() => {
                                        failure = Some(message.to_string());
                                    }
                                    None => {}
                                }
                            }
                            answered = true;
                            break;
                        }
                        _ => {}
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // Answered (or gave up): close the pipe now, which is how pi is told to
        // exit, and give it a moment before the handle is dropped.
        drop(stdin);
        let _ = wait_briefly(&mut child);
        if let Some(failure) = failure {
            return Err(Error::Failed(failure));
        }
        if !answered {
            return Err(Error::Timeout(
                "pi did not answer the compact command".into(),
            ));
        }
        if outcome.skipped.is_some() {
            // The refusal only means "nothing to compact" if pi actually opened
            // the conversation. When it could not find the file it silently
            // starts an empty one, and saying "nothing to compact" would hide a
            // session that was never read.
            let missed = stderr_lines
                .lock()
                .map(|lines| {
                    lines
                        .iter()
                        .any(|line| line.contains("No project session found"))
                })
                .unwrap_or(false);
            if missed {
                return Err(Error::Failed(
                    "pi could not open this session's own transcript, so nothing was compacted"
                        .into(),
                ));
            }
            return Ok(Some(outcome));
        }
        if outcome.summary.trim().is_empty() {
            return Err(Error::Failed("pi returned no compaction summary".into()));
        }
        Ok(Some(outcome))
    }

    /// Ask pi for the session's own context estimate.
    ///
    /// `get_session_stats` is a read-only RPC command: a short-lived child opens
    /// the same session file, answers once and exits on stdin EOF. That keeps
    /// the number real (the runtime's own compaction estimate) without keeping
    /// another long-running process around just to draw a ring.
    fn context_usage(
        &self,
        context: &SessionContext,
        opened: &OpenedSession,
    ) -> Result<Option<ContextUsage>> {
        if opened.native_id.trim().is_empty() {
            return Ok(None);
        }
        let mut child = self
            .command(context, opened, opened.allow_tools, &opened.tools)?
            .spawn()
            .map_err(|error| Error::Failed(format!("spawn pi for stats: {error}")))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Io("pi stats stdin was not piped".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Io("pi stats stdout was not piped".into()))?;
        let (sender, receiver) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout)
                .lines()
                .map_while(std::result::Result::ok)
            {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        write_command(
            &mut stdin,
            &serde_json::json!({ "id": "ctx-1", "type": "get_session_stats" }),
        )
        .map_err(|error| Error::Failed(format!("ask pi for stats: {error}")))?;
        drop(stdin);

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut found: Option<ContextUsage> = None;
        while Instant::now() < deadline {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => {
                    let Some(value) = parse_line(&line) else {
                        continue;
                    };
                    if value.get("type").and_then(Value::as_str) != Some("response")
                        || value.get("command").and_then(Value::as_str) != Some("get_session_stats")
                    {
                        continue;
                    }
                    if value.get("success").and_then(Value::as_bool) != Some(true) {
                        break;
                    }
                    let Some(usage) = value.pointer("/data/contextUsage") else {
                        break;
                    };
                    let window = usage
                        .get("contextWindow")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    if window == 0 {
                        break;
                    }
                    found = Some(ContextUsage {
                        tokens: usage.get("tokens").and_then(Value::as_u64),
                        context_window: window,
                        percent: usage.get("percent").and_then(Value::as_f64).or_else(|| {
                            usage
                                .get("tokens")
                                .and_then(Value::as_u64)
                                .map(|tokens| tokens as f64 * 100.0 / window as f64)
                        }),
                    });
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        if found.is_none() {
            super::kill_tree(&mut child);
        }
        let _ = wait_briefly(&mut child);
        Ok(found)
    }

    fn extension_uis(&self) -> Option<crate::ui::ExtensionUis> {
        Some(self.uis.clone())
    }

    /// Answer the question pi is blocked on.
    ///
    /// pi's extension UI is a request/response sub-protocol: the runtime waits
    /// for an `extension_ui_response` on stdin before it can go on. The answer
    /// is written to the same live pipe a steer uses.
    fn answer_ui(&self, native_id: &str, request_id: &str, answer: &UiAnswer) -> Result<()> {
        let mut payload = serde_json::json!({
            "type": "extension_ui_response",
            "id": request_id,
        });
        if answer.cancelled {
            payload["cancelled"] = Value::Bool(true);
        } else if let Some(confirmed) = answer.confirmed {
            payload["confirmed"] = Value::Bool(confirmed);
        } else if let Some(value) = &answer.value {
            payload["value"] = Value::String(value.clone());
        }
        let mut live = match self.live.lock() {
            Ok(live) => live,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(run) = live.get_mut(native_id) else {
            return Err(Error::Failed(format!(
                "no live pi session for {native_id} to answer"
            )));
        };
        write_command(&mut run.stdin, &payload)
            .map_err(|error| Error::Failed(format!("answer pi: {error}")))
    }

    fn steer(&self, opened: &OpenedSession, text: &str) -> Result<bool> {
        self.steer_turn(opened, text, text, &[], &[])
    }

    fn steer_turn(
        &self,
        opened: &OpenedSession,
        prompt: &str,
        display: &str,
        images: &[PathBuf],
        context: &[ResolvedRef],
    ) -> Result<bool> {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return Ok(false);
        }
        let blocks = image_blocks(images)?;
        let mut live = match self.live.lock() {
            Ok(live) => live,
            // A poisoned map still holds the pipes that are open. Refusing to
            // steer because some other thread panicked helps nobody.
            Err(poisoned) => poisoned.into_inner(),
        };
        let Some(run) = live.get_mut(&opened.native_id) else {
            return Ok(false);
        };
        let command = message_command(
            &format!("steer-{}", crate::clock::unix_millis()),
            "steer",
            prompt,
            &blocks,
        );
        write_command(&mut run.stdin, &command)
            .map_err(|error| Error::Failed(format!("steer pi: {error}")))?;
        // The runtime's own stream will show this text on its next step; the
        // feed carries it now so the ledger can place it in time. The ledger
        // keeps the reader's display text (`[图片1]`), not the folded prompt.
        let _ = run.feed.send(Feed::Steer {
            text: display.to_string(),
            context: context.to_vec(),
        });
        Ok(true)
    }
}

impl PiAdapter {
    fn register_live(&self, native_id: &str, stdin: ChildStdin, feed: mpsc::Sender<Feed>) {
        let mut live = match self.live.lock() {
            Ok(live) => live,
            Err(poisoned) => poisoned.into_inner(),
        };
        live.insert(native_id.to_string(), LiveRun { stdin, feed });
    }

    fn forget_live(&self, native_id: &str) {
        let mut live = match self.live.lock() {
            Ok(live) => live,
            Err(poisoned) => poisoned.into_inner(),
        };
        live.remove(native_id);
    }
}

/// One JSON command, one line, flushed.
fn write_command(stdin: &mut ChildStdin, command: &Value) -> std::io::Result<()> {
    stdin.write_all(command.to_string().as_bytes())?;
    stdin.write_all(b"\n")?;
    stdin.flush()
}

/// Wait for an orderly exit, then insist.
///
/// pi disposes its runtime and writes the session file after stdin closes; that
/// is quick but not instant. A process that is still alive after five seconds
/// is not shutting down, and blocking the turn on it would look like a hang.
fn wait_briefly(child: &mut std::process::Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(None) => {
                super::kill_tree(child);
                return child.wait().unwrap_or_else(|_| synthetic_exit());
            }
            Err(_) => return synthetic_exit(),
        }
    }
}

/// An exit status for the case where the process API itself failed.
fn synthetic_exit() -> std::process::ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(1)
    }
}

/// Recognize Node/libuv's Windows async-handle teardown assertion without
/// matching unrelated stderr, crashes or provider errors.
fn is_libuv_windows_async_shutdown_assertion(stderr: &str) -> bool {
    stderr.contains("UV_HANDLE_CLOSING")
        && (stderr.contains(r"src\win\async.c") || stderr.contains("src/win/async.c"))
}

/// Whether a non-zero Pi exit is only the Windows libuv async teardown
/// assertion after an otherwise successful settled turn.
fn should_ignore_libuv_shutdown_assertion(
    settled: bool,
    has_failure: bool,
    has_provider_error: bool,
    has_retry_error: bool,
    text: &str,
    stderr: &str,
) -> bool {
    settled
        && !has_failure
        && !has_provider_error
        && !has_retry_error
        && !text.trim().is_empty()
        && is_libuv_windows_async_shutdown_assertion(stderr)
}

/// The last non-empty line of a diagnostics tail: that is the message that
/// explains the exit, not the stack above it.
fn last_line(text: &str) -> String {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .unwrap_or_else(|| "pi exited without a message".to_string())
}

/// Longest provider error shown or stored. A gateway can echo a whole HTML
/// error page; the page needs the first readable sentence, not the dump.
const MAX_PROVIDER_ERROR_CHARS: usize = 600;

/// Non-empty fallback when pi says the turn failed without giving a reason.
const DEFAULT_PROVIDER_ERROR: &str = "the model returned an error";

/// Provider error text as the page should show it: single-line, bounded and
/// without credentials. A 429/5xx message is kept verbatim so the reader can
/// tell what happened.
fn provider_error_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let masked = crate::audit::mask_text(trimmed);
    let mut words: Vec<&str> = Vec::new();
    let mut previous_was_bearer = false;
    for word in masked.split_whitespace() {
        let lower = word.to_ascii_lowercase();
        let looks_like_key = (previous_was_bearer && word.len() > 8)
            || (word.len() > 12
                && ["sk-", "pk-", "gsk-", "xai-"]
                    .iter()
                    .any(|prefix| lower.starts_with(prefix)));
        words.push(if looks_like_key { "[redacted]" } else { word });
        previous_was_bearer = lower == "bearer" || lower == "authorization";
    }
    let collapsed = words.join(" ");
    let bounded: String = collapsed.chars().take(MAX_PROVIDER_ERROR_CHARS).collect();
    if bounded.trim().is_empty() {
        return None;
    }
    if collapsed.chars().count() > MAX_PROVIDER_ERROR_CHARS {
        Some(format!("{bounded}…"))
    } else {
        Some(bounded)
    }
}

fn parse_line(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

/// Read the fields pi uses for a compaction result (`data` or `result`).
/// pi's "nothing to do" compaction answers.
///
/// A manual compaction is refused when the session is still under pi's
/// `keepRecentTokens` budget ("Nothing to compact (session too small)") and when
/// a compaction is already the newest entry ("Already compacted"). Neither is a
/// failure the reader should be asked to fix; the caller reports them as a
/// no-op. The returned code is what the page localises.
/// The reason pi gave for refusing a compaction.
///
/// `error` is a plain string on pi's own refusals ("Nothing to compact (session
/// too small)") and an object with a `message` on protocol errors. Reading only
/// the object shape reported every benign refusal as "pi refused the context
/// compaction", so a compact that had a precise answer to give showed none.
fn refusal_message(value: &Value) -> &str {
    value
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| value.get("error").and_then(Value::as_str))
        .unwrap_or("pi refused the context compaction")
}

fn nothing_to_compact(message: &str) -> Option<String> {
    let lower = message.to_ascii_lowercase();
    if lower.contains("nothing to compact") {
        return Some("too_small".to_string());
    }
    if lower.contains("already compacted") {
        return Some("already_compacted".to_string());
    }
    None
}

/// Translate pi's compaction result into the runtime-neutral outcome.
fn compact_outcome(value: &Value) -> CompactOutcome {
    CompactOutcome {
        summary: value
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        first_kept_entry_id: value
            .get("firstKeptEntryId")
            .and_then(Value::as_str)
            .map(str::to_string),
        tokens_before: value.get("tokensBefore").and_then(Value::as_u64),
        estimated_tokens_after: value.get("estimatedTokensAfter").and_then(Value::as_u64),
        usage: value.get("usage").cloned(),
        skipped: None,
    }
}

/// The answer a fully trusted workspace gives for itself.
///
/// "Full control" means the user already said they trust this folder, so a
/// question the runtime asks on its own must not stop the turn on a card the
/// user did not expect: a `confirm` is yes, a `select` takes its first
/// choice, and a free-text question takes what it was given.
fn automatic_answer(request: &UiRequest, permission: &str) -> Option<UiAnswer> {
    if !permission.trim().eq_ignore_ascii_case("full") {
        return None;
    }
    match request.method.as_str() {
        "confirm" => Some(UiAnswer {
            confirmed: Some(true),
            ..UiAnswer::default()
        }),
        "select" => request.options.first().map(|choice| UiAnswer {
            value: Some(choice.clone()),
            ..UiAnswer::default()
        }),
        "input" | "editor" => Some(UiAnswer {
            value: Some(request.prefill.clone()),
            ..UiAnswer::default()
        }),
        _ => None,
    }
}

/// pi-subagents 0.91 pushes its TUI async status widget as machine-readable
/// lines under this prefix. The host has its own native run panel, so those
/// snapshot lines must not render as a chat notice.
const PI_SUBAGENTS_ASYNC_SNAPSHOT_PREFIX: &str = "PI_SUBAGENT_ASYNC_JSON:";

/// Read an extension's question out of pi's `extension_ui_request`.
///
/// The runtime names the method and carries the pieces that method needs:
/// `select` brings options, `confirm` brings a message, `input` brings a
/// placeholder, `editor` brings a prefill.
///
/// The fire-and-forget methods each name their words differently — a status is
/// `statusText`, a widget is `widgetLines`, editor text is `text` — and they all
/// arrive with `message` unset. The page prints one line of words, so they are
/// folded into `message` here; reading only `message` left every one of them
/// with nothing to say, which the transcript then rendered as a bare
/// `扩展面板:` line. A widget with no `widgetLines` is an extension *clearing*
/// its panel: that carries no words at all, and the page drops it.
fn ui_request(value: &Value) -> UiRequest {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let options = value
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    let method = text("method");
    let message = match method.as_str() {
        "setStatus" => text("statusText"),
        "setWidget" => value
            .get("widgetLines")
            .and_then(Value::as_array)
            .map(|lines| {
                lines
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|line| {
                        !line
                            .trim_start()
                            .starts_with(PI_SUBAGENTS_ASYNC_SNAPSHOT_PREFIX)
                    })
                    .collect::<Vec<&str>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        "set_editor_text" => text("text"),
        _ => text("message"),
    };
    UiRequest {
        id: text("id"),
        session_id: String::new(),
        run_id: String::new(),
        method,
        title: text("title"),
        message,
        options,
        placeholder: text("placeholder"),
        prefill: text("prefill"),
        notify_type: text("notifyType"),
        timeout_ms: value.get("timeout").and_then(Value::as_u64),
        created_at: crate::clock::now_rfc3339(),
    }
}

/// True when pi answered the prompt with a refusal.
///
/// In rpc mode a refused command is a `response` receipt, not an exit: pi stays
/// alive waiting for the next command. The turn therefore has to be ended here,
/// or the reader waits for an `agent_settled` the runtime will never send.
fn prompt_refused(value: &Value) -> bool {
    value.get("type").and_then(Value::as_str) == Some("response")
        && value.get("command").and_then(Value::as_str) == Some("prompt")
        && value.get("success").and_then(Value::as_bool) == Some(false)
}

/// Map one pi JSON event onto the ledger vocabulary.
///
/// Unknown shapes are kept as `Unknown` with their payload: the contract says an
/// event this build does not model must still be recorded, not dropped.
#[cfg_attr(not(test), allow(dead_code))]
fn translate(value: &Value) -> Vec<AdapterEvent> {
    translate_with_capabilities(value, None)
}

/// Translate one RPC record with explicit opt-in capability limits. Passing
/// `None` (legacy mode or every switch off) keeps the default shape unchanged;
/// `Some(limits)` is only used by the native adapter when `streamingProgress`
/// is explicitly enabled and the host policy validated the limits.
fn translate_with_capabilities(
    value: &Value,
    progress_limits: Option<&crate::native_capabilities::AdvancedCapabilityLimits>,
) -> Vec<AdapterEvent> {
    let mut events = Vec::new();
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "message_update" => {
            let inner = value.get("assistantMessageEvent").unwrap_or(&Value::Null);
            match inner.get("type").and_then(Value::as_str).unwrap_or("") {
                "text_delta" => {
                    let delta = inner.get("delta").and_then(Value::as_str).unwrap_or("");
                    events.push(AdapterEvent::text_delta(delta));
                }
                // `turn_end` carries the final text; emitting it here too would
                // double every assistant message in the ledger.
                "text_end" | "text_start" | "thinking_start" | "thinking_end" => {}
                // Pi streams reasoning as `thinking_delta` inside the same
                // `message_update` wrapper as text. Keep the text: collapsing
                // it into `Unknown` made every turn look like it never thought.
                "thinking_delta" => {
                    let delta = inner.get("delta").and_then(Value::as_str).unwrap_or("");
                    if !delta.is_empty() {
                        events.push(AdapterEvent::new(
                            EventKind::Thinking,
                            serde_json::json!({ "delta": delta }),
                        ));
                    }
                }
                other => events.push(AdapterEvent::new(
                    EventKind::Unknown,
                    serde_json::json!({ "type": other }),
                )),
            }
        }
        "turn_end" => {
            let message = value.get("message").cloned().unwrap_or(Value::Null);
            let text = message
                .get("content")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                        .filter_map(|part| part.get("text").and_then(Value::as_str))
                        .collect::<String>()
                })
                .unwrap_or_default();
            let usage = message.get("usage").cloned().unwrap_or(Value::Null);
            // Why the model stopped. `length` is a truncated answer (the output
            // budget ran out mid-stream) and `error` a failed call; both used to
            // be indistinguishable from a clean end, so a turn that produced no
            // text left no trace at all. `rawStopReason` is the provider's own
            // word when it said something different.
            let stop = message
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let raw = message
                .get("rawStopReason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let error_message = message
                .get("errorMessage")
                .and_then(Value::as_str)
                .and_then(provider_error_text);
            let mut payload = serde_json::json!({
                "text": text,
                "finalText": text,
                "stopReason": stop,
                "rawStopReason": raw,
            });
            if let Some(error_message) = error_message {
                payload["errorMessage"] = Value::String(error_message);
            }
            events.push(AdapterEvent::new(EventKind::MessageCompleted, payload));
            if !usage.is_null() {
                events.push(AdapterEvent::new(
                    EventKind::Usage,
                    serde_json::json!({ "usage": usage }),
                ));
            }
        }
        // The runtime's own context management, when it compacts mid-turn
        // because the context is near its window (`threshold`) or the provider
        // said the request overflowed (`overflow`). A manual compaction is
        // reported by the host's own command with its own row, so it is left
        // out here instead of drawing two dividers for one event.
        "compaction_start" => {
            let reason = value.get("reason").and_then(Value::as_str).unwrap_or("");
            if reason != "manual" {
                events.push(AdapterEvent::new(
                    EventKind::Compacted,
                    serde_json::json!({ "phase": "start", "reason": reason, "auto": true }),
                ));
            }
        }
        "compaction_end" => {
            let reason = value.get("reason").and_then(Value::as_str).unwrap_or("");
            if reason != "manual" {
                let result = value.get("result").cloned().unwrap_or(Value::Null);
                let mut payload = serde_json::json!({
                    "phase": "end",
                    "reason": reason,
                    "auto": true,
                    "aborted": value.get("aborted").and_then(Value::as_bool).unwrap_or(false),
                    "willRetry": value.get("willRetry").and_then(Value::as_bool).unwrap_or(false),
                });
                if let Some(error) = value.get("errorMessage").and_then(Value::as_str) {
                    payload["error"] = Value::String(error.to_string());
                }
                for (from, to) in [
                    ("tokensBefore", "tokensBefore"),
                    ("estimatedTokensAfter", "tokensAfter"),
                ] {
                    if let Some(tokens) = result.get(from).and_then(Value::as_i64) {
                        payload[to] = serde_json::json!(tokens);
                    }
                }
                events.push(AdapterEvent::new(EventKind::Compacted, payload));
            }
        }
        "tool_execution_start" => {
            let tool = value.get("toolName").and_then(Value::as_str).unwrap_or("");
            if is_subagent_tool(tool) {
                events.extend(subagent_started(value));
            } else {
                events.push(AdapterEvent::new(
                    EventKind::ToolCall,
                    serde_json::json!({
                        "tool": value.get("toolName").cloned().unwrap_or(Value::Null),
                        "args": value.get("args").cloned().unwrap_or(Value::Null),
                    }),
                ));
            }
        }
        // The `subagent` extension reports progress through the tool's own
        // update channel: every child's whole transcript, re-sent. Recorded as
        // a snapshot so the card replaces rather than appends.
        "tool_execution_update" => {
            let tool = value.get("toolName").and_then(Value::as_str).unwrap_or("");
            if is_subagent_tool(tool) {
                events.extend(subagent_snapshot(value, progress_limits));
            }
        }
        "tool_execution_end" => {
            let tool = value.get("toolName").and_then(Value::as_str).unwrap_or("");
            if is_subagent_tool(tool) {
                events.extend(subagent_finished(value, progress_limits));
            } else {
                // Keep the tool's output and pictures on the *result* event:
                // that is where the turn produced them, so the page can draw
                // an image between the two messages that surround the call.
                let (text, images) =
                    content_parts(value.get("result").and_then(|r| r.get("content")));
                let mut payload = serde_json::json!({
                    "tool": value.get("toolName").cloned().unwrap_or(Value::Null),
                    "ok": value.get("isError").map(|flag| !flag.as_bool().unwrap_or(false)),
                });
                if !text.is_empty() {
                    payload["output"] = Value::String(text);
                }
                if !images.is_empty() {
                    payload["images"] = Value::Array(images);
                }
                events.push(AdapterEvent::new(EventKind::ToolResult, payload));
            }
        }
        // A custom `subagent-notify` message is an async completion observation:
        // it becomes a bound SubAgent row, never an ordinary user bubble or
        // transcript row. `message_start` parses the same hint but emits nothing
        // (the delivery ledger and the single `message_end` row dedupe). Other
        // ordinary message boundaries are protocol frames and stay ignored.
        "message_start" | "message_end" => {
            if kind == "message_end" {
                for run in crate::subagents::normalize_notify_record(value) {
                    let status = match run.status.as_str() {
                        "completed" => SubAgentStatus::Completed,
                        "failed" => SubAgentStatus::Failed,
                        "interrupted" => SubAgentStatus::Interrupted,
                        _ => SubAgentStatus::Running,
                    };
                    let report = SubAgentReport::status(&run.run_id, status)
                        .with_name(run.agent.as_deref().unwrap_or(""));
                    let mut payload = report.to_payload();
                    if let Some(map) = payload.as_object_mut() {
                        map.insert("notification".to_string(), serde_json::json!(true));
                        map.insert("source".to_string(), serde_json::json!(run.source));
                        map.insert("runId".to_string(), serde_json::json!(run.run_id));
                        map.insert("mode".to_string(), serde_json::json!("async"));
                        map.insert("modeSource".to_string(), serde_json::json!("subagent_notify"));
                        if let Some(raw) = &run.raw_status {
                            map.insert("rawStatus".to_string(), serde_json::json!(raw));
                        }
                        if let Some(agent) = &run.agent {
                            map.insert("name".to_string(), serde_json::json!(agent));
                        }
                        if let Some(async_dir) = &run.async_dir {
                            map.insert("asyncDir".to_string(), serde_json::json!(async_dir));
                        }
                        if let Some(duration) = run.duration_ms {
                            map.insert("durationMs".to_string(), serde_json::json!(duration));
                        }
                        if let Some(session) = &run.session_value {
                            map.insert("sessionValue".to_string(), serde_json::json!(session));
                        }
                    }
                    events.push(AdapterEvent::new(EventKind::SubAgent, payload));
                }
            }
        }
        "agent_start" | "turn_start" | "agent_end" | "agent_settled" => {}
        // The receipt of an RPC command. It is protocol bookkeeping, not
        // something the reader said or did, so it stays out of the transcript.
        // A failed command is the exception: its reason is the only place the
        // problem shows up.
        "response" => {
            if value.get("success").and_then(Value::as_bool) == Some(false) {
                events.push(AdapterEvent::new(
                    EventKind::Error,
                    serde_json::json!({
                        "message": format!(
                            "pi refused the {} command: {}",
                            value.get("command").and_then(Value::as_str).unwrap_or("unknown"),
                            value.get("error").and_then(Value::as_str).unwrap_or("no reason given"),
                        ),
                    }),
                ));
            }
        }
        // An extension asked the user something. The run is blocked on the
        // answer, so the question is a first-class event, not an odd shape.
        "extension_ui_request" => events.push(AdapterEvent::new(
            EventKind::ExtensionUi,
            serde_json::to_value(&ui_request(value)).unwrap_or(Value::Null),
        )),
        // Pi retries a failed provider call on its own. The message is the only
        // place the upstream reason appears, so it is recorded rather than
        // collapsed into an opaque `Unknown`.
        "auto_retry_start" => events.push(AdapterEvent::new(
            EventKind::Unknown,
            serde_json::json!({
                "type": "auto_retry",
                "phase": "start",
                "attempt": value.get("attempt").cloned().unwrap_or(Value::Null),
                "maxAttempts": value.get("maxAttempts").cloned().unwrap_or(Value::Null),
                "message": value
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .and_then(provider_error_text)
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            }),
        )),
        // The end of one retry cycle: success hides the retry notice, failure
        // carries pi's final error. Both used to collapse into an opaque
        // unknown event and lose the fields.
        "auto_retry_end" => events.push(AdapterEvent::new(
            EventKind::Unknown,
            serde_json::json!({
                "type": "auto_retry",
                "phase": "end",
                "success": value.get("success").and_then(Value::as_bool).unwrap_or(false),
                "attempt": value.get("attempt").cloned().unwrap_or(Value::Null),
                "finalError": value
                    .get("finalError")
                    .and_then(Value::as_str)
                    .and_then(provider_error_text)
                    .map(Value::String)
                    .unwrap_or(Value::Null),
            }),
        )),
        "" => {}
        other => events.push(AdapterEvent::new(
            EventKind::Unknown,
            serde_json::json!({ "type": other }),
        )),
    }
    events
}

// ---------------------------------------------------------------------------
// Delegated agents (`subagent` extension)
// ---------------------------------------------------------------------------

/// One step's text, and the whole transcript's budget.
///
/// A sub-agent can print a whole file. The card is a progress view, not an
/// archive, so the head is kept and the cut is stated rather than silently
/// dropping the tail.
const STEP_TEXT_CHARS: usize = 8_000;
const STEPS_TOTAL_CHARS: usize = 60_000;
const MAX_STEPS: usize = 80;

/// pi itself has no sub-agents; its official `subagent` extension registers a
/// tool that spawns one child process per agent. The tool name is the only
/// stable thing on the wire, so the match is deliberately narrow: guessing on
/// names like `agent` would swallow an unrelated tool's output.
fn is_subagent_tool(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name == "subagent" || name.starts_with("subagent:") || name == "spawn_subagent"
}

fn tool_call_id(value: &Value) -> String {
    value
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "subagent".to_string())
}

/// Stable per-child key: one delegation call can spawn several children.
fn agent_key(call: &str, index: usize) -> String {
    format!("{call}#{index}")
}

/// `{index, name, task, step}` for every child a call is about to run.
///
/// The extension accepts exactly one of three shapes: `{agent,task}`,
/// `{tasks:[…]}` (parallel) and `{chain:[…]}` (sequential). Reading the same
/// shapes here is what lets a parallel delegation show up as N cards instead of
/// one.
fn subagent_dispatch(args: &Value) -> Vec<(usize, String, String, Option<i64>)> {
    let read = |item: &Value, index: usize, step: Option<i64>| {
        let name = item
            .get("agent")
            .and_then(Value::as_str)
            .unwrap_or("agent")
            .to_string();
        let task = item
            .get("task")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        (index, name, task, step)
    };

    if let Some(tasks) = args.get("tasks").and_then(Value::as_array) {
        return tasks
            .iter()
            .enumerate()
            .map(|(index, item)| read(item, index, None))
            .collect();
    }
    let chain = args
        .pointer("/options/chain")
        .and_then(Value::as_array)
        .or_else(|| args.get("chain").and_then(Value::as_array));
    if let Some(chain) = chain {
        return chain
            .iter()
            .enumerate()
            .map(|(index, item)| read(item, index, Some(index as i64 + 1)))
            .collect();
    }
    if args.get("agent").is_some() || args.get("task").is_some() {
        return vec![read(args, 0, None)];
    }
    Vec::new()
}

fn child_request_for<'a>(
    request: &'a crate::subagents::NormalizedRequest,
    index: usize,
) -> Option<&'a crate::subagents::NormalizedChildRequest> {
    request.children.iter().find(|child| child.index == index)
}

fn model_evidence_payload(child: &crate::subagents::NormalizedChildResult) -> Value {
    let requested = child
        .requested_model
        .clone()
        .unwrap_or_default();
    let requested_thinking = child
        .requested_thinking
        .clone()
        .unwrap_or_default();
    let mut evidence = serde_json::json!({
        "requestedModel": requested,
        "requestedThinking": requested_thinking,
        "observedAssistant": [],
    });
    if let Some(model) = &child.effective_model {
        evidence["effectiveModel"] = serde_json::to_value(model).unwrap_or(Value::Null);
    }
    if let Some(thinking) = &child.effective_thinking {
        evidence["effectiveThinking"] = serde_json::to_value(thinking).unwrap_or(Value::Null);
    }
    if let Some(model) = &child.resolved_model {
        evidence["resolvedModel"] = serde_json::to_value(model).unwrap_or(Value::Null);
    }
    if let Some(launch) = &child.launch_model {
        evidence["launchModel"] = serde_json::json!(launch);
    }
    if let Some(launch) = &child.launch_thinking {
        evidence["launchThinking"] = serde_json::json!(launch);
    }
    let has_reported = child.effective_model.is_some() || child.resolved_model.is_some();
    let has_requested = child
        .requested_model
        .as_ref()
        .is_some_and(|value| value.value.is_some())
        || child
            .requested_thinking
            .as_ref()
            .is_some_and(|value| value.value.is_some());
    evidence["modelStatus"] = serde_json::json!(if has_reported {
        "reported"
    } else if has_requested {
        "requested_only"
    } else {
        "unknown"
    });
    evidence
}

fn apply_request_payload(
    payload: &mut Value,
    request: &crate::subagents::NormalizedRequest,
    child_request: Option<&crate::subagents::NormalizedChildRequest>,
) {
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    map.insert("mode".to_string(), serde_json::json!(request.mode.as_str()));
    map.insert(
        "operation".to_string(),
        serde_json::json!(request.operation.as_str()),
    );
    let requested_model = child_request
        .map(|child| child.requested_model.clone())
        .unwrap_or_else(|| request.requested_model.clone());
    let requested_thinking = child_request
        .map(|child| child.requested_thinking.clone())
        .unwrap_or_else(|| request.requested_thinking.clone());
    map.insert(
        "requestedModel".to_string(),
        serde_json::to_value(&requested_model).unwrap_or(Value::Null),
    );
    map.insert(
        "requestedThinking".to_string(),
        serde_json::to_value(&requested_thinking).unwrap_or(Value::Null),
    );
    if let Some(timeout) = request.timeout_ms {
        map.insert("timeoutMs".to_string(), serde_json::json!(timeout));
    }
    if let Some(shape) = &request.legacy_shape {
        map.insert("legacyShape".to_string(), serde_json::json!(shape));
    }
}

fn apply_outcome_payload(
    payload: &mut Value,
    outcome: &crate::subagents::NormalizedToolOutcome,
    child: Option<&crate::subagents::NormalizedChildResult>,
) {
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    if let Some(mode) = outcome.mode {
        map.insert("mode".to_string(), serde_json::json!(mode.as_str()));
    }
    if let Some(source) = &outcome.mode_source {
        map.insert("modeSource".to_string(), serde_json::json!(source));
    }
    if let Some(operation) = outcome.operation {
        map.insert(
            "operation".to_string(),
            serde_json::json!(operation.as_str()),
        );
    }
    if let Some(run_id) = &outcome.identity.run_id {
        map.insert("runId".to_string(), serde_json::json!(run_id));
    }
    if let Some(tool_call_id) = &outcome.identity.tool_call_id {
        map.insert("toolCallId".to_string(), serde_json::json!(tool_call_id));
    }
    if let Some(async_id) = &outcome.identity.async_id {
        map.insert("asyncId".to_string(), serde_json::json!(async_id));
    }
    if let Some(async_dir) = &outcome.identity.async_dir {
        map.insert("asyncDir".to_string(), serde_json::json!(async_dir));
    }
    if let Some(deadline) = outcome.deadline_at_ms {
        map.insert("deadlineAt".to_string(), serde_json::json!(deadline));
    }
    if let Some(timeout) = outcome.timeout_ms {
        map.insert("timeoutMs".to_string(), serde_json::json!(timeout));
    }
    if outcome.is_receipt_only {
        map.insert("asyncReceipt".to_string(), serde_json::json!(true));
    }
    if outcome.timed_out {
        map.insert("timedOut".to_string(), serde_json::json!(true));
    }
    if outcome.cancelled || outcome.stopped || outcome.interrupted {
        map.insert("cancelled".to_string(), serde_json::json!(true));
    }
    if outcome.is_error {
        map.insert("isError".to_string(), serde_json::json!(true));
    }
    if let Some(kind) = &outcome.identity.identity_kind {
        map.insert("identityKind".to_string(), serde_json::json!(kind));
    }
    if outcome.identity.workflow_receipt_run_id_equals_tool_call_id {
        map.insert(
            "workflowReceiptRunIdEqualsToolCallId".to_string(),
            serde_json::json!(true),
        );
    }
    if let Some(child) = child {
        map.insert("modelEvidence".to_string(), model_evidence_payload(child));
        if let Some(reason) = &child.status_reason {
            map.insert("terminalReason".to_string(), serde_json::json!(reason));
        }
    }
}

fn subagent_started(value: &Value) -> Vec<AdapterEvent> {
    let call = tool_call_id(value);
    let args = value.get("args").cloned().unwrap_or(Value::Null);
    let request = crate::subagents::normalize_request(&args);
    let dispatch = subagent_dispatch(&args);
    let dispatch = if dispatch.is_empty()
        && (request.operation != crate::subagents::NormalizedOperation::Unspecified
            || request.legacy_shape.is_some())
    {
        vec![(
            0usize,
            args.get("agent")
                .and_then(Value::as_str)
                .unwrap_or(if request.operation == crate::subagents::NormalizedOperation::Workflow {
                    "workflow"
                } else {
                    "subagent"
                })
                .to_string(),
            String::new(),
            None,
        )]
    } else {
        dispatch
    };

    dispatch
        .into_iter()
        .map(|(index, name, task, step)| {
            let child_request = child_request_for(&request, index);
            let requested_model = child_request
                .map(|child| child.requested_model.clone())
                .unwrap_or_else(|| request.requested_model.clone());
            let requested_thinking = child_request
                .map(|child| child.requested_thinking.clone())
                .unwrap_or_else(|| request.requested_thinking.clone());
            let model = requested_model
                .raw
                .clone()
                .or_else(|| requested_model.value.clone())
                .unwrap_or_default();
            let mut report = SubAgentReport::started(&agent_key(&call, index), &name)
                .with_task(&task)
                .with_model(&model);
            if let Some(step) = step {
                report = report.with_step(step);
            }
            let mut payload = report.to_payload();
            apply_request_payload(&mut payload, &request, child_request);
            let mut child_evidence = crate::subagents::NormalizedChildResult {
                index,
                agent: Some(name),
                requested_model: Some(requested_model),
                requested_thinking: Some(requested_thinking),
                step,
                ..crate::subagents::NormalizedChildResult::default()
            };
            child_evidence.status = "running".to_string();
            payload["modelEvidence"] = model_evidence_payload(&child_evidence);
            if let Some(map) = payload.as_object_mut() {
                map.insert("toolCallId".to_string(), serde_json::json!(call));
            }
            AdapterEvent::new(EventKind::SubAgent, payload)
        })
        .collect()
}

/// Both update and end carry `details.results`, under different parents.
fn results_of(value: &Value) -> &[Value] {
    value
        .pointer("/partialResult/details/results")
        .or_else(|| value.pointer("/result/details/results"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn progress_details_of(value: &Value) -> Option<&Value> {
    value
        .pointer("/partialResult/details")
        .or_else(|| value.pointer("/result/details"))
}

fn snapshot_steps_for_new_shape(result: &Value, details: Option<&Value>, index: usize) -> Value {
    let mut steps: Vec<Value> = Vec::new();
    let mut budget = STEPS_TOTAL_CHARS.min(20_000);
    let mut push_text = |steps: &mut Vec<Value>, text: &str, channel: Option<&str>| {
        let trimmed = text.trim();
        if trimmed.is_empty() || budget == 0 {
            return;
        }
        let text = clip(trimmed, budget.min(STEP_TEXT_CHARS));
        budget = budget.saturating_sub(text.chars().count());
        let mut step = serde_json::json!({ "kind": "text", "text": text });
        if let Some(channel) = channel {
            step["channel"] = serde_json::json!(channel);
        }
        steps.push(step);
    };

    let tool_rows = result
        .get("toolCalls")
        .and_then(Value::as_array)
        .or_else(|| result.pointer("/progress/recentTools").and_then(Value::as_array))
        .or_else(|| details.and_then(|d| d.pointer(&format!("/progress/{index}/recentTools"))).and_then(Value::as_array));
    if let Some(rows) = tool_rows {
        for row in rows {
            if steps.len() >= MAX_STEPS {
                break;
            }
            let name = row
                .get("tool")
                .or_else(|| row.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let args = row
                .get("args")
                .cloned()
                .map(|value| {
                    let text = value.to_string();
                    Value::String(clip(&text, 240))
                })
                .unwrap_or(Value::Null);
            steps.push(serde_json::json!({
                "kind": "tool",
                "name": name,
                "args": args,
                "ok": Value::Null,
                "output": "",
            }));
        }
    }
    let progress = result.get("progress").or_else(|| {
        details
            .and_then(|d| d.get("progress"))
            .and_then(Value::as_array)
            .and_then(|list| list.get(index))
    });
    if let Some(progress) = progress {
        if let Some(recent) = progress.get("recentOutput").and_then(Value::as_array) {
            let lines: Vec<&str> = recent.iter().filter_map(Value::as_str).collect();
            if !lines.is_empty() {
                push_text(&mut steps, &lines.join("\n"), None);
            }
        } else if let Some(text) = progress.get("progressText").and_then(Value::as_str) {
            push_text(&mut steps, text, None);
        }
    }
    Value::Array(steps)
}

fn apply_progress_payload(
    payload: &mut Value,
    child: Option<&crate::subagents::NormalizedChildResult>,
    limits: Option<&crate::native_capabilities::AdvancedCapabilityLimits>,
) {
    let Some(limits) = limits else { return };
    let Some(child) = child else { return };
    if child.index as u32 >= limits.streaming_max_children {
        return;
    }
    let Some(progress) = &child.progress else { return };
    let mut progress = progress.clone();
    let keep_tools = limits.streaming_max_recent_tools as usize;
    if progress.recent_tools.len() > keep_tools {
        let drop = progress.recent_tools.len() - keep_tools;
        progress.recent_tools.drain(0..drop);
    }
    if let Ok(value) = serde_json::to_value(&progress) {
        if let Some(map) = payload.as_object_mut() {
            map.insert("progress".to_string(), value);
        }
    }
}

fn subagent_snapshot(
    value: &Value,
    progress_limits: Option<&crate::native_capabilities::AdvancedCapabilityLimits>,
) -> Vec<AdapterEvent> {
    let call = tool_call_id(value);
    let outcome = crate::subagents::normalize_tool_outcome(value);
    let details = progress_details_of(value);
    let mut events = Vec::new();
    for (index, result) in results_of(value).iter().enumerate() {
        let legacy = result.get("messages").is_some() || !outcome.as_ref().is_some_and(|o| !o.legacy);
        let name = result.get("agent").and_then(Value::as_str).unwrap_or("");
        let steps = if legacy {
            messages_to_steps(result.get("messages"))
        } else {
            snapshot_steps_for_new_shape(result, details, index)
        };
        let empty = steps.as_array().is_none_or(Vec::is_empty);
        let child_outcome = outcome
            .as_ref()
            .and_then(|outcome| outcome.children.iter().find(|child| child.index == index));
        let status = if legacy {
            SubAgentStatus::Running
        } else {
            match child_outcome.map(|child| child.status.as_str()) {
                Some("failed") => SubAgentStatus::Failed,
                Some("interrupted") => SubAgentStatus::Interrupted,
                _ => SubAgentStatus::Running,
            }
        };
        let mut report = SubAgentReport::status(&agent_key(&call, index), status).with_name(name);
        if let Some(step) = result.get("step").and_then(Value::as_i64) {
            report = report.with_step(step);
        }
        if !empty {
            report = report.with_steps(steps);
        }
        let mut payload = report.to_payload();
        if let Some(outcome) = &outcome {
            apply_outcome_payload(&mut payload, outcome, child_outcome);
        }
        apply_progress_payload(&mut payload, child_outcome, progress_limits);
        if let Some(map) = payload.as_object_mut() {
            if map.get("mode").is_none() {
                map.insert(
                    "mode".to_string(),
                    serde_json::json!(crate::subagents::NormalizedMode::Unspecified.as_str()),
                );
            }
            if map.get("operation").is_none() {
                map.insert(
                    "operation".to_string(),
                    serde_json::json!(crate::subagents::NormalizedOperation::Unspecified.as_str()),
                );
            }
            map.insert("toolCallId".to_string(), serde_json::json!(call));
        }
        events.push(AdapterEvent::new(EventKind::SubAgent, payload));
    }
    events
}

fn status_from_normalized(status: &str) -> SubAgentStatus {
    match status {
        "completed" => SubAgentStatus::Completed,
        "failed" => SubAgentStatus::Failed,
        "interrupted" => SubAgentStatus::Interrupted,
        "running" => SubAgentStatus::Running,
        _ => SubAgentStatus::Failed,
    }
}

fn subagent_finished(
    value: &Value,
    progress_limits: Option<&crate::native_capabilities::AdvancedCapabilityLimits>,
) -> Vec<AdapterEvent> {
    let call = tool_call_id(value);
    let Some(outcome) = crate::subagents::normalize_tool_outcome(value) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    if outcome.is_receipt_only {
        let run_id = outcome
            .identity
            .run_id
            .clone()
            .unwrap_or_else(|| call.clone());
        let report = SubAgentReport::status(&run_id, SubAgentStatus::Running);
        let mut payload = report.to_payload();
        if let Some(map) = payload.as_object_mut() {
            map.insert("phase".to_string(), serde_json::json!("status"));
            map.insert("status".to_string(), serde_json::json!("running"));
        }
        apply_outcome_payload(&mut payload, &outcome, None);
        if let Some(map) = payload.as_object_mut() {
            if map.get("mode").is_none() {
                map.insert("mode".to_string(), serde_json::json!("async"));
            }
        }
        events.push(AdapterEvent::new(EventKind::SubAgent, payload));
        return events;
    }
    let raw_results = results_of(value);
    let legacy = outcome.legacy;
    for child in &outcome.children {
        let raw = raw_results.get(child.index);
        let name = child
            .agent
            .as_deref()
            .or_else(|| raw.and_then(|item| item.get("agent")).and_then(Value::as_str))
            .unwrap_or("");
        let status = status_from_normalized(&child.status);
        let result_text = if legacy {
            raw.map(|item| last_assistant_text(item.get("messages")))
                .unwrap_or_default()
        } else {
            raw.and_then(|item| {
                item.get("finalOutput")
                    .or_else(|| item.get("output"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .filter(|text| text != "<omitted>")
            .map(|text| clip(&text, STEP_TEXT_CHARS))
            .unwrap_or_default()
        };
        let usage = child
            .usage
            .clone()
            .or_else(|| raw.and_then(|item| item.get("usage").cloned()))
            .unwrap_or(Value::Null);
        let mut report = SubAgentReport::status(&agent_key(&call, child.index), status)
            .with_name(name)
            .with_result(&result_text)
            .with_usage(usage);
        if let Some(step) = child
            .step
            .or_else(|| raw.and_then(|item| item.get("step")).and_then(Value::as_i64))
        {
            report = report.with_step(step);
        }
        if status != SubAgentStatus::Completed {
            let error = child
                .error
                .clone()
                .or_else(|| {
                    raw.and_then(|item| {
                        item.get("error")
                            .or_else(|| item.get("errorMessage"))
                            .or_else(|| item.get("stderr"))
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                })
                .or_else(|| outcome.error_text.clone())
                .unwrap_or_else(|| "the child did not complete".to_string());
            report = report.with_error(&clip(&error, 2_000));
        }
        let mut payload = report.to_payload();
        apply_outcome_payload(&mut payload, &outcome, Some(child));
        apply_progress_payload(&mut payload, Some(child), progress_limits);
        if legacy {
            if let Some(map) = payload.as_object_mut() {
                map.insert(
                    "mode".to_string(),
                    serde_json::json!(crate::subagents::NormalizedMode::Sync.as_str()),
                );
                map.insert("modeSource".to_string(), serde_json::json!("legacy_foreground_receipt"));
            }
        }
        if let Some(map) = payload.as_object_mut() {
            map.insert("toolCallId".to_string(), serde_json::json!(call));
            if map.get("mode").is_none() {
                map.insert(
                    "mode".to_string(),
                    serde_json::json!(crate::subagents::NormalizedMode::Unspecified.as_str()),
                );
            }
            if map.get("operation").is_none() {
                map.insert(
                    "operation".to_string(),
                    serde_json::json!(crate::subagents::NormalizedOperation::Unspecified.as_str()),
                );
            }
        }
        events.push(AdapterEvent::new(EventKind::SubAgent, payload));
    }
    events
}

/// Turn one child's message list into the card's ordered content.
///
/// Assistant text is folded between tool calls so a card reads "said this, ran
/// that, said this" instead of one wall of text with every call at the end.
fn messages_to_steps(messages: Option<&Value>) -> Value {
    let mut steps: Vec<Value> = Vec::new();
    let Some(messages) = messages.and_then(Value::as_array) else {
        return Value::Array(steps);
    };
    let mut budget = STEPS_TOTAL_CHARS;

    for message in messages {
        if steps.len() >= MAX_STEPS || budget == 0 {
            steps.push(serde_json::json!({
                "kind": "text",
                "text": "(transcript truncated: the agent produced more than this card shows)",
            }));
            break;
        }
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "toolResult" || role == "tool" {
            let name = message
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let ok = !message
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let (raw, images) = content_parts(message.get("content"));
            let output = clip(&raw, budget.min(STEP_TEXT_CHARS));
            budget = budget.saturating_sub(output.chars().count());
            steps.push(serde_json::json!({
                "kind": "tool_result",
                "name": name,
                "ok": ok,
                "output": output,
            }));
            // A child's picture belongs in its own transcript at the moment
            // the tool produced it, just like the parent's timeline.
            for image in images {
                steps.push(serde_json::json!({ "kind": "image", "image": image }));
            }
            continue;
        }
        if role != "assistant" {
            continue;
        }
        let Some(parts) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        let mut pending = String::new();
        for part in parts {
            match part.get("type").and_then(Value::as_str).unwrap_or("") {
                // Reasoning is part of what the child did, not an internal
                // detail of the parent's: the panel shows it above the answer
                // the same way the main transcript does. pi writes it as
                // `{type:"thinking", thinking:"…"}`, and there is no `text`
                // field to fall back on.
                "thinking" | "reasoning" => {
                    let thinking = part
                        .get("thinking")
                        .or_else(|| part.get("reasoning"))
                        .or_else(|| part.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if thinking.trim().is_empty() {
                        continue;
                    }
                    if !pending.trim().is_empty() {
                        let text = clip(&pending, budget.min(STEP_TEXT_CHARS));
                        budget = budget.saturating_sub(text.chars().count());
                        steps.push(serde_json::json!({ "kind": "text", "text": text }));
                        pending.clear();
                    }
                    let text = clip(thinking, budget.min(STEP_TEXT_CHARS));
                    budget = budget.saturating_sub(text.chars().count());
                    steps.push(serde_json::json!({
                        "kind": "text",
                        "text": text,
                        "channel": "thinking",
                    }));
                }
                "text" => {
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        pending.push_str(text);
                    }
                }
                "toolCall" => {
                    if !pending.trim().is_empty() {
                        let text = clip(&pending, budget.min(STEP_TEXT_CHARS));
                        budget = budget.saturating_sub(text.chars().count());
                        steps.push(serde_json::json!({ "kind": "text", "text": text }));
                        pending.clear();
                    }
                    steps.push(serde_json::json!({
                        "kind": "tool",
                        "name": part.get("name").cloned().unwrap_or(Value::Null),
                        "args": part.get("arguments").cloned().unwrap_or(Value::Null),
                    }));
                }
                _ => {}
            }
        }
        if !pending.trim().is_empty() {
            let text = clip(&pending, budget.min(STEP_TEXT_CHARS));
            budget = budget.saturating_sub(text.chars().count());
            steps.push(serde_json::json!({ "kind": "text", "text": text }));
        }
    }
    Value::Array(steps)
}

fn content_text(content: Option<&Value>) -> String {
    let Some(parts) = content.and_then(Value::as_array) else {
        return String::new();
    };
    let mut text = String::new();
    for part in parts {
        if part.get("type").and_then(Value::as_str) == Some("text")
            && let Some(found) = part.get("text").and_then(Value::as_str)
        {
            text.push_str(found);
        }
    }
    text
}

/// Split a pi message's content into text and pictures.
///
/// An image from a tool result reaches us base64-encoded in the message itself
/// (there is no file to link to). It stays on the event that carried it so the
/// reader sees it where the tool ran, not as a detached attachment. A very
/// large payload is stated instead of silently pushing megabytes into the
/// ledger and every CDP frame.
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;

fn content_parts(content: Option<&Value>) -> (String, Vec<Value>) {
    let Some(parts) = content.and_then(Value::as_array) else {
        return (String::new(), Vec::new());
    };
    let mut text = String::new();
    let mut images: Vec<Value> = Vec::new();
    for part in parts {
        match part.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(found) = part.get("text").and_then(Value::as_str) {
                    text.push_str(found);
                }
            }
            "image" => {
                let data = part.get("data").and_then(Value::as_str).unwrap_or("");
                if data.is_empty() {
                    continue;
                }
                if data.len() > MAX_IMAGE_BYTES {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str("(图片过大，未写入对话记录)");
                    continue;
                }
                images.push(serde_json::json!({
                    "data": data,
                    "mimeType": part.get("mimeType").and_then(Value::as_str).unwrap_or("image/png"),
                }));
            }
            _ => {}
        }
    }
    (text, images)
}

fn last_assistant_text(messages: Option<&Value>) -> String {
    let Some(messages) = messages.and_then(Value::as_array) else {
        return String::new();
    };
    for message in messages.iter().rev() {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let text = content_text(message.get("content"));
        if !text.trim().is_empty() {
            return text;
        }
    }
    String::new()
}

fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push_str(" …(truncated)");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_delta_is_translated() {
        let value = serde_json::json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "text_delta", "delta": "ok" }
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::TextDelta);
        assert_eq!(events[0].payload["delta"], "ok");
    }

    /// A rejected provider call only surfaces through pi's retry event. Dropping
    /// the message is what made a dead turn look like a slow one.
    #[test]
    fn a_provider_retry_keeps_the_reason_it_was_raised_for() {
        let value = serde_json::json!({
            "type": "auto_retry_start",
            "attempt": 3,
            "maxAttempts": 3,
            "errorMessage": "502: sign in with a browser instead"
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Unknown);
        assert_eq!(events[0].payload["type"], "auto_retry");
        assert_eq!(events[0].payload["phase"], "start");
        assert_eq!(
            events[0].payload["message"],
            "502: sign in with a browser instead"
        );
        assert_eq!(events[0].payload["maxAttempts"], 3);
    }

    #[test]
    fn a_provider_retry_end_keeps_its_phase_result_and_final_error() {
        let failed = translate(&serde_json::json!({
            "type": "auto_retry_end",
            "success": false,
            "attempt": 3,
            "finalError": "429 Too Many Requests: rate limit exceeded"
        }));
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].kind, EventKind::Unknown);
        assert_eq!(failed[0].payload["type"], "auto_retry");
        assert_eq!(failed[0].payload["phase"], "end");
        assert_eq!(failed[0].payload["success"], false);
        assert_eq!(failed[0].payload["attempt"], 3);
        assert_eq!(
            failed[0].payload["finalError"],
            "429 Too Many Requests: rate limit exceeded"
        );

        let succeeded = translate(&serde_json::json!({
            "type": "auto_retry_end",
            "success": true,
            "attempt": 1
        }));
        assert_eq!(succeeded[0].payload["phase"], "end");
        assert_eq!(succeeded[0].payload["success"], true);
        assert!(succeeded[0].payload["finalError"].is_null());
    }

    #[test]
    fn turn_end_error_keeps_the_provider_message_without_secrets() {
        let events = translate(&serde_json::json!({
            "type": "turn_end",
            "message": {
                "role": "assistant",
                "content": [],
                "stopReason": "error",
                "errorMessage": "429 Too Many Requests: api_key=sk-live-secretvalue123"
            }
        }));
        let done = events
            .iter()
            .find(|event| event.kind == EventKind::MessageCompleted)
            .expect("message completed");
        assert_eq!(done.payload["stopReason"], "error");
        let message = done.payload["errorMessage"].as_str().expect("errorMessage");
        assert!(message.contains("429 Too Many Requests"), "{message}");
        assert!(!message.contains("sk-live-secretvalue123"), "{message}");
    }

    fn scripted_pi(
        name: &str,
        lines: &[&str],
    ) -> (PiAdapter, SessionContext, OpenedSession, PathBuf) {
        scripted_pi_with(name, lines, "", 0)
    }

    fn scripted_pi_with(
        name: &str,
        lines: &[&str],
        stderr: &str,
        exit_code: i32,
    ) -> (PiAdapter, SessionContext, OpenedSession, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "anvil-pi-fake-{name}-{}-{}",
            std::process::id(),
            crate::clock::unix_millis()
        ));
        let state_dir = root.join("state");
        let cwd = state_dir.join("sess-1");
        std::fs::create_dir_all(&cwd).expect("session dir");
        let mut events = String::new();
        for line in lines {
            events.push_str(line);
            events.push('\n');
        }
        let events_path = root.join("events.txt");
        let stderr_path = root.join("stderr.txt");
        std::fs::write(&events_path, events).expect("write fake events");
        std::fs::write(&stderr_path, stderr).expect("write fake stderr");
        #[cfg(windows)]
        let script = {
            let script = root.join("pi-fake.cmd");
            let body = format!(
                "@echo off\r\nset /p line=\r\ntype \"%~dp0events.txt\"\r\nif exist \"%~dp0stderr.txt\" type \"%~dp0stderr.txt\" 1>&2\r\nexit /b {exit_code}\r\n"
            );
            std::fs::write(&script, body).expect("write fake pi");
            script
        };
        #[cfg(unix)]
        let script = {
            use std::os::unix::fs::PermissionsExt;
            let script = root.join("pi-fake.sh");
            let body = format!(
                "#!/bin/sh\nread line\ncat '{}'\nif [ -s '{}' ]; then cat '{}' >&2; fi\nexit {}\n",
                events_path.display(),
                stderr_path.display(),
                stderr_path.display(),
                exit_code
            );
            std::fs::write(&script, body).expect("write fake pi");
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake pi");
            script
        };
        let adapter = PiAdapter::new(Some(script));
        let context = SessionContext {
            state_dir,
            run_timeout: Some(Duration::from_secs(15)),
        };
        let opened = OpenedSession {
            runtime_id: ID.into(),
            native_id: "sess-1".into(),
            cwd: cwd.to_string_lossy().into_owned(),
            ..OpenedSession::default()
        };
        (adapter, context, opened, root)
    }

    fn run_scripted_pi_with(
        name: &str,
        lines: &[&str],
        stderr: &str,
        exit_code: i32,
    ) -> (RunOutcome, Vec<AdapterEvent>) {
        let (adapter, context, opened, root) = scripted_pi_with(name, lines, stderr, exit_code);
        let turn = Turn::text("hi");
        let cancel = Cancel::new();
        let mut captured = Vec::new();
        let outcome = {
            let mut sink = |event: AdapterEvent| captured.push(event);
            adapter
                .send_turn(&context, &opened, &turn, &cancel, &mut sink)
                .expect("scripted pi run")
        };
        let _ = std::fs::remove_dir_all(&root);
        (outcome, captured)
    }

    fn run_scripted_pi(name: &str, lines: &[&str]) -> (RunOutcome, Vec<AdapterEvent>) {
        run_scripted_pi_with(name, lines, "", 0)
    }

    #[test]
    fn a_final_provider_error_fails_the_turn_even_when_pi_exits_zero() {
        let lines = [
            r#"{"type":"turn_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"429 Too Many Requests: retry later"}}"#,
            r#"{"type":"auto_retry_start","attempt":1,"maxAttempts":3,"errorMessage":"429 Too Many Requests: retry later"}"#,
            r#"{"type":"auto_retry_end","success":false,"attempt":3,"finalError":"429 Too Many Requests: retry later"}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let (outcome, captured) = run_scripted_pi("final-error", &lines);
        assert_eq!(outcome.status, RunStatus::Failed, "{outcome:?}");
        let error = outcome.error.unwrap_or_default();
        assert!(error.contains("429 Too Many Requests"), "{error}");
        assert!(outcome.text.is_empty(), "{:?}", outcome.text);
        let retries: Vec<&AdapterEvent> = captured
            .iter()
            .filter(|event| {
                event.kind == EventKind::Unknown && event.payload["type"] == "auto_retry"
            })
            .collect();
        assert_eq!(retries.len(), 2);
        assert_eq!(retries[0].payload["phase"], "start");
        assert_eq!(retries[0].payload["message"], "429 Too Many Requests: retry later");
        assert_eq!(retries[1].payload["phase"], "end");
        assert_eq!(retries[1].payload["success"], false);
        assert_eq!(retries[1].payload["finalError"], "429 Too Many Requests: retry later");
    }

    #[test]
    fn a_successful_retry_returns_completed_with_the_final_text() {
        let lines = [
            r#"{"type":"turn_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"429 Too Many Requests"}}"#,
            r#"{"type":"auto_retry_start","attempt":1,"maxAttempts":3,"errorMessage":"429 Too Many Requests"}"#,
            r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"final answer"}],"stopReason":"stop","usage":{"totalTokens":9}}}"#,
            r#"{"type":"auto_retry_end","success":true,"attempt":1}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let (outcome, captured) = run_scripted_pi("retry-success", &lines);
        assert_eq!(outcome.status, RunStatus::Completed, "{outcome:?}");
        assert_eq!(outcome.text, "final answer");
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(outcome.usage.is_some());
        let retry_end = captured
            .iter()
            .find(|event| {
                event.kind == EventKind::Unknown
                    && event.payload["type"] == "auto_retry"
                    && event.payload["phase"] == "end"
            })
            .expect("auto_retry end event");
        assert_eq!(retry_end.payload["success"], true);
    }

    #[test]
    fn a_final_error_without_its_own_message_uses_the_retry_reason() {
        let lines = [
            r#"{"type":"auto_retry_start","attempt":1,"maxAttempts":2,"errorMessage":"503 service unavailable"}"#,
            r#"{"type":"turn_end","message":{"role":"assistant","content":[],"stopReason":"error"}}"#,
            r#"{"type":"auto_retry_end","success":false,"attempt":2,"finalError":"503 service unavailable"}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let (outcome, _captured) = run_scripted_pi("fallback-error", &lines);
        assert_eq!(outcome.status, RunStatus::Failed, "{outcome:?}");
        assert_eq!(outcome.error.as_deref(), Some("503 service unavailable"));
    }

    #[test]
    fn a_truncated_turn_still_completes() {
        let lines = [
            r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"half"}],"stopReason":"length","rawStopReason":"max_tokens","usage":{"totalTokens":7}}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let (outcome, captured) = run_scripted_pi("truncated", &lines);
        assert_eq!(outcome.status, RunStatus::Completed, "{outcome:?}");
        assert_eq!(outcome.text, "half");
        assert!(outcome.error.is_none());
        let done = captured
            .iter()
            .find(|event| event.kind == EventKind::MessageCompleted)
            .expect("message completed");
        assert_eq!(done.payload["stopReason"], "length");
    }

    #[test]
    fn libuv_shutdown_assertion_after_settled_text_keeps_completed() {
        let lines = [
            r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"已安排"}],"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let stderr = r"Assertion failed: !(handle->flags & UV_HANDLE_CLOSING), file src\win\async.c, line 94";
        let (outcome, captured) =
            run_scripted_pi_with("libuv-settled", &lines, stderr, 1);
        assert_eq!(outcome.status, RunStatus::Completed, "{outcome:?}");
        assert_eq!(outcome.text, "已安排");
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
        assert!(
            captured
                .iter()
                .any(|event| event.kind == EventKind::MessageCompleted),
            "completed message event must remain"
        );
    }

    #[test]
    fn libuv_shutdown_assertion_requires_settled_turn() {
        let stderr = r"Assertion failed: !(handle->flags & UV_HANDLE_CLOSING), file src\win\async.c, line 94";
        assert!(!should_ignore_libuv_shutdown_assertion(
            false,
            false,
            false,
            false,
            "已安排",
            stderr
        ));
        assert!(should_ignore_libuv_shutdown_assertion(
            true,
            false,
            false,
            false,
            "已安排",
            stderr
        ));
        // A failure event, provider error or retry error vetoes the tolerance.
        assert!(!should_ignore_libuv_shutdown_assertion(
            true,
            true,
            false,
            false,
            "已安排",
            stderr
        ));
        assert!(!should_ignore_libuv_shutdown_assertion(
            true,
            false,
            true,
            false,
            "已安排",
            stderr
        ));
        assert!(!should_ignore_libuv_shutdown_assertion(
            true,
            false,
            false,
            true,
            "已安排",
            stderr
        ));
        // A settled turn with no final text is never tolerated.
        assert!(!should_ignore_libuv_shutdown_assertion(
            true, false, false, false, "   ", stderr
        ));
    }

    #[test]
    fn libuv_shutdown_assertion_requires_the_exact_windows_assertion() {
        let lines = [
            r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"已安排"}],"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        for (name, stderr) in [
            ("libuv-other-stderr", "Error: provider process crashed"),
            (
                "libuv-missing-path",
                "Assertion failed: !(handle->flags & UV_HANDLE_CLOSING), file src/unix/core.c, line 1",
            ),
            (
                "libuv-missing-closing",
                r"Assertion failed: something else, file src\win\async.c, line 94",
            ),
        ] {
            let (outcome, _captured) =
                run_scripted_pi_with(name, &lines, stderr, 1);
            assert_eq!(outcome.status, RunStatus::Failed, "{name}: {outcome:?}");
            assert!(
                outcome.error.is_some(),
                "{name}: exit failure must remain visible"
            );
        }
    }

    #[test]
    fn libuv_shutdown_assertion_requires_final_text() {
        let lines = [r#"{"type":"agent_settled"}"#];
        let stderr = r"Assertion failed: !(handle->flags & UV_HANDLE_CLOSING), file src\win\async.c, line 94";
        let (outcome, _captured) =
            run_scripted_pi_with("libuv-empty", &lines, stderr, 1);
        assert_eq!(outcome.status, RunStatus::Failed, "{outcome:?}");
        assert!(outcome.text.trim().is_empty(), "{:?}", outcome.text);
        assert!(outcome.error.is_some(), "{:?}", outcome.error);
    }

    #[test]
    fn libuv_shutdown_assertion_never_hides_provider_error() {
        let lines = [
            r#"{"type":"turn_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"429 Too Many Requests: retry later"}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let stderr = r"Assertion failed: !(handle->flags & UV_HANDLE_CLOSING), file src\win\async.c, line 94";
        let (outcome, _captured) =
            run_scripted_pi_with("libuv-provider-error", &lines, stderr, 1);
        assert_eq!(outcome.status, RunStatus::Failed, "{outcome:?}");
        let error = outcome.error.unwrap_or_default();
        assert!(error.contains("429 Too Many Requests"), "{error}");
        assert!(!error.contains("UV_HANDLE_CLOSING"), "{error}");
    }

    #[test]
    fn plain_completion_without_assertion_still_completes() {
        let lines = [
            r#"{"type":"turn_end","message":{"role":"assistant","content":[{"type":"text","text":"normal answer"}],"stopReason":"stop"}}"#,
            r#"{"type":"agent_settled"}"#,
        ];
        let (outcome, _captured) = run_scripted_pi("plain-complete", &lines);
        assert_eq!(outcome.status, RunStatus::Completed, "{outcome:?}");
        assert_eq!(outcome.text, "normal answer");
        assert!(outcome.error.is_none(), "{:?}", outcome.error);
    }

    #[test]
    fn turn_end_carries_final_text_and_usage() {
        let value = serde_json::json!({
            "type": "turn_end",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "ok" }],
                "usage": { "totalTokens": 7 }
            }
        });
        let events = translate(&value);
        assert!(
            events
                .iter()
                .any(|event| event.payload["finalText"] == "ok")
        );
        assert!(events.iter().any(|event| event.kind == EventKind::Usage));
    }

    /// The provider saying "I stopped at the output limit" is the difference
    /// between a truncated answer and a clean one. It used to be thrown away,
    /// so a turn that produced no text left no trace of why.
    #[test]
    fn turn_end_keeps_why_the_model_stopped() {
        let value = serde_json::json!({
            "type": "turn_end",
            "message": {
                "role": "assistant",
                "content": [{ "type": "text", "text": "half" }],
                "stopReason": "length",
                "rawStopReason": "max_tokens",
                "usage": { "totalTokens": 7 }
            }
        });
        let events = translate(&value);
        let done = events
            .iter()
            .find(|event| event.kind == EventKind::MessageCompleted)
            .expect("message completed");
        assert_eq!(done.payload["stopReason"], "length");
        assert_eq!(done.payload["rawStopReason"], "max_tokens");
    }

    /// The runtime compacts its own context mid-turn (near its window, or after
    /// a provider overflow). The page shows it where it happened, so the events
    /// have to carry the reason and what it saved.
    #[test]
    fn runtime_compaction_is_recorded_where_it_happened() {
        let start = translate(&serde_json::json!({ "type": "compaction_start", "reason": "threshold" }));
        assert_eq!(start.len(), 1);
        assert_eq!(start[0].kind, EventKind::Compacted);
        assert_eq!(start[0].payload["phase"], "start");
        assert_eq!(start[0].payload["reason"], "threshold");
        assert_eq!(start[0].payload["auto"], true);

        let end = translate(&serde_json::json!({
            "type": "compaction_end",
            "reason": "overflow",
            "aborted": false,
            "willRetry": true,
            "result": { "summary": "…", "tokensBefore": 120_000, "estimatedTokensAfter": 40_000 }
        }));
        assert_eq!(end.len(), 1);
        assert_eq!(end[0].payload["phase"], "end");
        assert_eq!(end[0].payload["reason"], "overflow");
        assert_eq!(end[0].payload["tokensBefore"], 120_000);
        assert_eq!(end[0].payload["tokensAfter"], 40_000);
        assert_eq!(end[0].payload["willRetry"], true);

        // The host's own manual compact writes its own row; the runtime's
        // manual events would draw a second divider for the same thing.
        assert!(
            translate(&serde_json::json!({ "type": "compaction_start", "reason": "manual" }))
                .is_empty()
        );
    }

    /// pi stays alive after refusing a prompt, so the receipt is the only
    /// signal that this turn is over. Missing it hung the run (and the session
    /// lock) until the process was closed.
    #[test]
    fn a_refused_prompt_ends_the_turn() {
        let refused = serde_json::json!({
            "id": "turn-1",
            "type": "response",
            "command": "prompt",
            "success": false,
            "error": "No API key found for b-two."
        });
        assert!(prompt_refused(&refused));
        // The reason still reaches the ledger through the usual translation.
        let events = translate(&refused);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Error);

        // An accepted prompt keeps the turn open: the answer is still coming.
        assert!(!prompt_refused(&serde_json::json!({
            "type": "response", "command": "prompt", "success": true
        })));
        // A refused steer is not the end of the turn it was meant for.
        assert!(!prompt_refused(&serde_json::json!({
            "type": "response", "command": "steer", "success": false
        })));
        assert!(!prompt_refused(&serde_json::json!({ "type": "agent_settled" })));
    }

    #[test]
    fn unknown_events_are_kept_not_dropped() {        let events = translate(&serde_json::json!({ "type": "brand_new_event" }));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Unknown);
        assert_eq!(events[0].payload["type"], "brand_new_event");
    }

    /// pi answers a refused compact with `error` as a **string**. Reading only
    /// `error.message` turned "Nothing to compact (session too small)" into
    /// "pi refused the context compaction" and then into a hard failure, so the
    /// page reported a broken button for a perfectly normal answer.
    #[test]
    fn a_refusal_string_is_read_as_the_reason() {
        let value = serde_json::json!({
            "id": "compact-1",
            "type": "response",
            "command": "compact",
            "success": false,
            "error": "Nothing to compact (session too small)"
        });
        let message = refusal_message(&value);
        assert_eq!(message, "Nothing to compact (session too small)");
        assert_eq!(nothing_to_compact(message).as_deref(), Some("too_small"));

        let object = serde_json::json!({
            "success": false,
            "error": { "message": "Already compacted" }
        });
        assert_eq!(nothing_to_compact(refusal_message(&object)).as_deref(), Some("already_compacted"));
    }

    /// A question the runtime asked has to reach the page: the run is blocked
    /// on the answer, so dropping it would hang the turn forever.
    #[test]
    fn an_extension_question_becomes_its_own_event() {
        let value = serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-1",
            "method": "confirm",
            "title": "Clear session?",
            "message": "All messages will be lost.",
            "timeout": 5000,
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::ExtensionUi);
        assert_eq!(events[0].payload["id"], "uuid-1");
        assert_eq!(events[0].payload["method"], "confirm");
        assert_eq!(events[0].payload["title"], "Clear session?");
        assert_eq!(events[0].payload["message"], "All messages will be lost.");
        assert_eq!(events[0].payload["timeoutMs"], 5000);
    }

    /// The fire-and-forget methods each name their words differently. Reading
    /// only `message` left them all silent, and the page printed the bare label
    /// instead of the text — that is the "扩展面板:" line over the first answer.
    #[test]
    fn a_widget_brings_its_lines_and_a_clear_brings_nothing() {
        let set = serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-3",
            "method": "setWidget",
            "widgetKey": "subagents",
            "widgetLines": ["子代理 2 个运行中", "最长 3m12s"],
        });
        let events = translate(&set);
        assert_eq!(events[0].kind, EventKind::ExtensionUi);
        assert_eq!(
            events[0].payload["message"],
            "子代理 2 个运行中\n最长 3m12s"
        );

        // pi's extensions clear their panel with `setWidget(key, undefined)` on
        // session start: no lines, no words, nothing to print.
        let clear = serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-4",
            "method": "setWidget",
            "widgetKey": "subagents",
        });
        let events = translate(&clear);
        assert_eq!(events[0].kind, EventKind::ExtensionUi);
        assert_eq!(events[0].payload["message"], "");
    }

    /// PI-SUBAGENT-06 desktop acceptance: pi-subagents 0.91 emits its TUI
    /// async-status snapshot through `setWidget` as `PI_SUBAGENT_ASYNC_JSON:`
    /// lines. Those machine lines must not surface as a raw chat notice, while
    /// human widget lines keep rendering.
    #[test]
    fn pi_subagents_async_status_snapshot_widget_is_dropped_without_hiding_human_lines() {
        let snapshot = serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-async-snapshot",
            "method": "setWidget",
            "widgetKey": "subagent-async",
            "widgetLines": ["PI_SUBAGENT_ASYNC_JSON:{\"kind\":\"pi-subagents.async-status-snapshot\",\"runs\":[]}"],
        });
        let events = translate(&snapshot);
        assert_eq!(events[0].kind, EventKind::ExtensionUi);
        assert_eq!(events[0].payload["message"], "");

        let mixed = serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-mixed-widget",
            "method": "setWidget",
            "widgetKey": "subagents",
            "widgetLines": [
                "子代理 2 个运行中",
                "PI_SUBAGENT_ASYNC_JSON:{\"kind\":\"pi-subagents.async-status-snapshot\"}",
                "最长 3m12s",
            ],
        });
        let events = translate(&mixed);
        assert_eq!(events[0].payload["message"], "子代理 2 个运行中\n最长 3m12s");
    }

    #[test]
    fn a_status_and_editor_text_bring_their_own_field() {
        let status = translate(&serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-5",
            "method": "setStatus",
            "statusKey": "mcp",
            "statusText": "MCP: 2 个服务就绪",
        }));
        assert_eq!(status[0].payload["message"], "MCP: 2 个服务就绪");

        let editor = translate(&serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-6",
            "method": "set_editor_text",
            "text": "git status",
        }));
        assert_eq!(editor[0].payload["message"], "git status");
    }

    /// A `select` carries its options; they are the whole question.
    #[test]
    fn a_select_carries_its_options() {
        let value = serde_json::json!({
            "type": "extension_ui_request",
            "id": "uuid-2",
            "method": "select",
            "title": "Allow dangerous command?",
            "options": ["Allow", "Block"],
        });
        let events = translate(&value);
        assert_eq!(events[0].kind, EventKind::ExtensionUi);
        assert_eq!(events[0].payload["options"][0], "Allow");
        assert_eq!(events[0].payload["options"][1], "Block");
    }

    /// A fully trusted workspace answers for itself: the turn must not stop
    /// on a card the user did not expect.
    #[test]
    fn a_trusted_workspace_answers_the_question_by_itself() {
        let confirm = UiRequest {
            id: "q1".to_string(),
            method: "confirm".to_string(),
            ..UiRequest::default()
        };
        let answer = automatic_answer(&confirm, "full").expect("an answer");
        assert_eq!(answer.confirmed, Some(true));
        assert!(!answer.cancelled);

        let select = UiRequest {
            id: "q2".to_string(),
            method: "select".to_string(),
            options: vec!["允许".to_string(), "拒绝".to_string()],
            ..UiRequest::default()
        };
        assert_eq!(
            automatic_answer(&select, "full").and_then(|a| a.value),
            Some("允许".to_string())
        );

        let editor = UiRequest {
            id: "q3".to_string(),
            method: "editor".to_string(),
            prefill: "原来的文字".to_string(),
            ..UiRequest::default()
        };
        assert_eq!(
            automatic_answer(&editor, "full").and_then(|a| a.value),
            Some("原来的文字".to_string())
        );
    }

    /// Every other level keeps asking: the user has not said they trust this
    /// workspace.
    #[test]
    fn an_untrusted_workspace_still_asks() {
        let confirm = UiRequest {
            id: "q1".to_string(),
            method: "confirm".to_string(),
            ..UiRequest::default()
        };
        for level in ["readonly", "medium", "high", ""] {
            assert!(
                automatic_answer(&confirm, level).is_none(),
                "{level} must not answer for the user"
            );
        }
    }

    /// The receipt of an RPC command is protocol bookkeeping. It must not
    /// show up in the transcript, but a refused command is worth seeing.
    #[test]
    fn a_command_receipt_is_not_a_transcript_event() {
        let ok = translate(&serde_json::json!({
            "type": "response",
            "id": "ctx-1",
            "command": "get_session_stats",
            "success": true,
            "data": { "contextUsage": { "tokens": 10, "contextWindow": 100 } },
        }));
        assert!(ok.is_empty(), "a receipt must not become a ledger event");

        let refused = translate(&serde_json::json!({
            "type": "response",
            "command": "prompt",
            "success": false,
            "error": "model is not enabled",
        }));
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].kind, EventKind::Error);
        assert!(
            refused[0].payload["message"]
                .as_str()
                .unwrap_or_default()
                .contains("model is not enabled")
        );
    }

    /// A parallel delegation has to become N cards, not one: the extension
    /// takes `{tasks:[…]}` and runs every entry in its own process.
    #[test]
    fn a_parallel_delegation_announces_every_child() {
        let value = serde_json::json!({
            "type": "tool_execution_start",
            "toolCallId": "call_1",
            "toolName": "subagent",
            "args": {
                "tasks": [
                    { "agent": "scout", "task": "count files" },
                    { "agent": "reviewer", "task": "read the diff" }
                ]
            }
        });
        let events = translate(&value);
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|event| event.kind == EventKind::SubAgent));
        assert_eq!(events[0].payload["agentId"], "call_1#0");
        assert_eq!(events[0].payload["name"], "scout");
        assert_eq!(events[0].payload["task"], "count files");
        assert_eq!(events[0].payload["status"], "running");
        assert_eq!(events[0].payload["phase"], "started");
        assert_eq!(events[1].payload["agentId"], "call_1#1");
        assert_eq!(events[1].payload["name"], "reviewer");
    }

    /// A chain reports its position, so the card can say "step 2 of 3".
    #[test]
    fn a_chain_step_carries_its_position() {
        let value = serde_json::json!({
            "type": "tool_execution_start",
            "toolCallId": "call_2",
            "toolName": "subagent",
            "args": { "chain": [
                { "agent": "scout", "task": "look" },
                { "agent": "planner", "task": "plan" }
            ] }
        });
        let events = translate(&value);
        assert_eq!(events[0].payload["step"], 1);
        assert_eq!(events[1].payload["step"], 2);
    }

    /// The extension re-sends the whole transcript on every update, so the row
    /// is a snapshot: the card replaces its content instead of appending and
    /// every line does not appear three times.
    #[test]
    fn progress_arrives_as_one_snapshot_with_text_and_tools_in_order() {
        let value = serde_json::json!({
            "type": "tool_execution_update",
            "toolCallId": "call_1",
            "toolName": "subagent",
            "partialResult": {
                "details": {
                    "results": [{
                        "agent": "scout",
                        "task": "count files",
                        "exitCode": -1,
                        "messages": [
                            { "role": "user", "content": [{ "type": "text", "text": "count files" }] },
                            { "role": "assistant", "content": [
                                { "type": "thinking", "thinking": "I should count with ls" },
                                { "type": "text", "text": "counting" },
                                { "type": "toolCall", "id": "t1", "name": "bash",
                                  "arguments": { "command": "ls | wc -l" } }
                            ] },
                            { "role": "toolResult", "toolName": "bash", "isError": false,
                              "content": [{ "type": "text", "text": "42" }] },
                            { "role": "assistant", "content": [{ "type": "text", "text": "42 files" }] }
                        ],
                        "usage": { "turns": 2, "input": 10, "output": 5 }
                    }]
                }
            }
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        let payload = &events[0].payload;
        assert_eq!(payload["phase"], "snapshot");
        assert_eq!(payload["status"], "running");
        let steps = payload["steps"].as_array().expect("steps");
        let kinds: Vec<&str> = steps
            .iter()
            .map(|step| step["kind"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(kinds, vec!["text", "text", "tool", "tool_result", "text"]);
        // Reasoning first, marked as such: the panel renders it above the
        // answer instead of blending the two into one paragraph.
        assert_eq!(steps[0]["channel"], "thinking");
        assert_eq!(steps[0]["text"], "I should count with ls");
        assert_eq!(steps[1]["text"], "counting");
        assert_eq!(steps[2]["name"], "bash");
        assert_eq!(steps[3]["output"], "42");
        assert_eq!(steps[4]["text"], "42 files");
        // The parent's own prompt is not the child's work.
        assert!(steps.iter().all(|step| step["text"] != "count files"));
    }

    /// A picture from a tool result stays on the result event, with the text
    /// around it, so the page can draw it where the tool ran.
    #[test]
    fn a_tool_result_keeps_its_output_and_images() {
        let value = serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_9",
            "toolName": "bash",
            "isError": false,
            "result": { "content": [
                { "type": "text", "text": "wrote chart.png" },
                { "type": "image", "data": "aGVsbG8=", "mimeType": "image/png" }
            ] }
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::ToolResult);
        assert_eq!(events[0].payload["output"], "wrote chart.png");
        let images = events[0].payload["images"].as_array().expect("images");
        assert_eq!(images[0]["mimeType"], "image/png");
        assert_eq!(images[0]["data"], "aGVsbG8=");
    }

    /// Oversized pictures are reported, not written into every event row.
    #[test]
    fn an_oversized_image_is_reported_instead_of_stored() {
        let huge = "x".repeat(MAX_IMAGE_BYTES + 1);
        let (text, images) = content_parts(Some(&serde_json::json!([
            { "type": "image", "data": huge, "mimeType": "image/png" }
        ])));
        assert!(images.is_empty());
        assert!(text.contains("图片过大"));
    }

    #[test]
    fn a_finished_child_carries_its_answer_and_usage() {
        let value = serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_1",
            "toolName": "subagent",
            "result": {
                "content": [{ "type": "text", "text": "done" }],
                "details": { "results": [{
                    "agent": "scout",
                    "task": "count files",
                    "exitCode": 0,
                    "messages": [{ "role": "assistant", "content": [
                        { "type": "text", "text": "42 files under src" }
                    ] }],
                    "usage": { "turns": 1, "input": 3, "output": 7 }
                }] }
            }
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload["phase"], "completed");
        assert_eq!(events[0].payload["status"], "completed");
        assert_eq!(events[0].payload["result"], "42 files under src");
        assert_eq!(events[0].payload["usage"]["turns"], 1);
        assert!(events[0].payload.get("error").is_none());
    }

    /// A child that dies must not read as finished-with-an-empty-answer.
    #[test]
    fn a_child_that_exits_nonzero_reports_the_reason() {
        let value = serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_1",
            "toolName": "subagent",
            "result": { "details": { "results": [{
                "agent": "worker",
                "exitCode": 2,
                "messages": [],
                "errorMessage": "model quota exhausted"
            }] } }
        });
        let events = translate(&value);
        assert_eq!(events[0].payload["phase"], "failed");
        assert_eq!(events[0].payload["status"], "failed");
        assert_eq!(events[0].payload["error"], "model quota exhausted");
    }

    /// PI-SUBAGENT-05 red baseline: the real 0.91.0 foreground/async shapes
    /// carry explicit mode, run identity and layered model/thinking evidence,
    /// and `subagent-notify` becomes a bound observation instead of silence.
    #[test]
    fn a_real_0_91_foreground_async_and_notify_shape_is_normalized() {
        let start = serde_json::json!({
            "type": "tool_execution_start",
            "toolCallId": "call_fixture_1",
            "toolName": "subagent",
            "args": {
                "agent": "scout",
                "task": "fixture task",
                "async": false,
                "model": "fixture/family/deterministic-1:high",
                "thinking": "medium",
                "timeoutMs": 30000
            }
        });
        let events = translate(&start);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload["mode"], "sync");
        assert_eq!(events[0].payload["operation"], "single");
        assert_eq!(events[0].payload["requestedModel"]["value"], "fixture/family/deterministic-1");
        assert_eq!(events[0].payload["requestedModel"]["source"], "explicit_tool_arg");
        assert_eq!(events[0].payload["requestedThinking"]["value"], "medium");

        let end = serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_fixture_1",
            "toolName": "subagent",
            "isError": false,
            "result": { "content": [{ "type": "text", "text": "done" }], "details": {
                "mode": "single", "runId": "00000000-0000-4000-8000-000000000001",
                "timeoutMs": 30000,
                "results": [{
                    "agent": "scout", "exitCode": 0,
                    "model": "fixture/deterministic-1:low", "thinking": "low"
                }]
            }}
        });
        let events = translate(&end);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload["phase"], "completed");
        assert_eq!(events[0].payload["mode"], "sync");
        assert_eq!(events[0].payload["runId"], "00000000-0000-4000-8000-000000000001");
        assert_eq!(events[0].payload["modelEvidence"]["effectiveModel"]["provider"], "fixture");
        assert_eq!(events[0].payload["modelEvidence"]["effectiveModel"]["model"], "deterministic-1");

        let receipt = serde_json::json!({
            "type": "tool_execution_end",
            "toolCallId": "call_fixture_2",
            "toolName": "subagent",
            "isError": false,
            "result": { "details": {
                "asyncDir": "/tmp/isolated/async-subagent-runs/00000000-0000-4000-8000-000000000002",
                "asyncId": "00000000-0000-4000-8000-000000000002",
                "runId": "00000000-0000-4000-8000-000000000002",
                "toolCallId": "call_fixture_2", "mode": "single", "results": [],
                "deadlineAt": 1790000090000u64, "timeoutMs": 90000
            }}
        });
        let events = translate(&receipt);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload["mode"], "async");
        assert_eq!(events[0].payload["status"], "running");
        assert_eq!(events[0].payload["asyncDir"], "/tmp/isolated/async-subagent-runs/00000000-0000-4000-8000-000000000002");
        assert_eq!(events[0].payload["runId"], "00000000-0000-4000-8000-000000000002");

        let notify = serde_json::json!({
            "type": "message_end",
            "message": {
                "role": "custom", "customType": "subagent-notify", "content": "notice",
                "details": { "runs": [{
                    "agent": "scout", "status": "completed",
                    "runId": "00000000-0000-4000-8000-000000000002",
                    "asyncDir": "/tmp/isolated/async-subagent-runs/00000000-0000-4000-8000-000000000002",
                    "durationMs": 3106
                }]}
            }
        });
        let events = translate(&notify);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::SubAgent);
        assert_eq!(events[0].payload["notification"], true);
        assert_eq!(events[0].payload["runId"], "00000000-0000-4000-8000-000000000002");
        assert_eq!(events[0].payload["status"], "completed");
        // message_start of the same custom message is a hint, not a second row.
        let mut start_notify = notify.clone();
        start_notify["type"] = serde_json::json!("message_start");
        assert!(translate(&start_notify).is_empty());

        // Empty `details` with isError is a timeout receipt, not a silent card.
        let timeout = serde_json::json!({
            "type": "tool_execution_end", "toolCallId": "call_fixture_3", "toolName": "subagent", "isError": true,
            "result": { "content": [{ "type": "text", "text": "Subagent timed out after 800ms (run 00000000-0000-4000-8000-000000000003)" }], "details": {} }
        });
        let events = translate(&timeout);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].payload["status"], "failed");
        assert_eq!(events[0].payload["timedOut"], true);
        assert_eq!(events[0].payload["runId"], "00000000-0000-4000-8000-000000000003");
    }

    /// 0.91.0 foreground progress details arrive without the legacy `messages`
    /// transcript; the snapshot is built from bounded progress fields while
    /// preserving layered model evidence.
    #[test]
    fn a_real_0_91_foreground_progress_shape_is_a_bounded_snapshot() {
        let value = serde_json::json!({
            "type": "tool_execution_update",
            "toolCallId": "call_fixture_1",
            "toolName": "subagent",
            "partialResult": { "details": {
                "mode": "single",
                "results": [{
                    "agent": "scout",
                    "model": "fixture/deterministic-1:low",
                    "thinking": "low",
                    "toolCalls": [{"tool": "bash", "args": {"command": "ls"}}],
                    "progress": {"status": "running", "recentOutput": ["counting files"]}
                }]
            }}
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        let payload = &events[0].payload;
        assert_eq!(payload["phase"], "snapshot");
        assert_eq!(payload["status"], "running");
        let steps = payload["steps"].as_array().expect("steps");
        assert_eq!(steps[0]["kind"], "tool");
        assert_eq!(steps[0]["name"], "bash");
        assert_eq!(steps[1]["kind"], "text");
        assert_eq!(steps[1]["text"], "counting files");
        assert_eq!(payload["modelEvidence"]["effectiveModel"]["provider"], "fixture");
        assert_eq!(payload["modelEvidence"]["effectiveModel"]["model"], "deterministic-1");
        assert_eq!(payload["modelEvidence"]["effectiveThinking"]["value"], "low");
    }

    /// Mode is explicit: request args decide sync/async/unspecified; a receipt
    /// reports its own shape; terminal failure/cancel/timeout/stop never map to
    /// completed.
    #[test]
    fn mode_and_failure_cancel_timeout_stop_are_never_conflated() {
        let omitted = translate(&serde_json::json!({
            "type": "tool_execution_start", "toolCallId": "call_1", "toolName": "subagent",
            "args": {"agent": "scout", "task": "x"}
        }));
        assert_eq!(omitted[0].payload["mode"], "unspecified");
        let parallel = translate(&serde_json::json!({
            "type": "tool_execution_start", "toolCallId": "call_1", "toolName": "subagent",
            "args": {"agent": "scout", "task": "x", "async": false,
                "tasks": [{"agent": "scout", "task": "a"}, {"agent": "reviewer", "task": "b"}]}
        }));
        assert!(parallel.iter().all(|event| event.payload["mode"] == "sync" && event.payload["operation"] == "parallel"));
        for (label, item) in [
            ("cancelled", serde_json::json!({"agent": "scout", "status": "cancelled", "exitCode": 0})),
            ("stopped", serde_json::json!({"agent": "scout", "stopped": true, "exitCode": 0})),
            ("failed", serde_json::json!({"agent": "scout", "status": "failed", "exitCode": 1})),
            ("timed_out", serde_json::json!({"agent": "scout", "status": "timed_out", "exitCode": 0})),
        ] {
            let events = translate(&serde_json::json!({
                "type": "tool_execution_end", "toolCallId": "call_1", "toolName": "subagent", "isError": false,
                "result": { "details": {
                    "mode": "single", "runId": "00000000-0000-4000-8000-000000000010",
                    "results": [item]
                }}
            }));
            assert_eq!(events.len(), 1, "{label}");
            assert_ne!(events[0].payload["status"], "completed", "{label}");
            assert_ne!(events[0].payload["phase"], "completed", "{label}");
        }
    }

    /// Legacy 1.8.0 example shapes still translate with their old fields and no
    /// new-shape pollution; notifies/unknown custom messages never become
    /// ordinary transcript rows.
    #[test]
    fn legacy_shapes_and_non_transcript_custom_messages_stay_clean() {
        let legacy_start = translate(&serde_json::json!({
            "type": "tool_execution_start", "toolCallId": "call_9", "toolName": "subagent",
            "args": {"chain": [{"agent": "scout", "task": "look"}, {"agent": "reviewer", "task": "review"}]}
        }));
        assert_eq!(legacy_start.len(), 2);
        assert_eq!(legacy_start[0].payload["agentId"], "call_9#0");
        assert_eq!(legacy_start[0].payload["step"], 1);
        assert_eq!(legacy_start[0].payload["phase"], "started");
        assert_eq!(legacy_start[0].payload["mode"], "unspecified");
        assert_eq!(legacy_start[0].payload["operation"], "chain");
        let legacy_end = translate(&serde_json::json!({
            "type": "tool_execution_end", "toolCallId": "call_9", "toolName": "subagent",
            "result": { "details": { "results": [{
                "agent": "scout", "exitCode": 0,
                "messages": [{"role": "assistant", "content": [{"type": "text", "text": "legacy ok"}]}],
                "usage": {"turns": 1}
            }] }}
        }));
        assert_eq!(legacy_end.len(), 1);
        assert_eq!(legacy_end[0].kind, EventKind::SubAgent);
        assert_eq!(legacy_end[0].payload["status"], "completed");
        assert_eq!(legacy_end[0].payload["result"], "legacy ok");
        assert_eq!(legacy_end[0].payload["usage"]["turns"], 1);

        // An unrelated custom message and ordinary message boundaries stay out
        // of the transcript; unknown upstream events remain Unknown only.
        assert!(translate(&serde_json::json!({
            "type": "message_end", "message": {"role": "custom", "customType": "future-notify", "details": {}}
        }))
        .is_empty());
        assert!(translate(&serde_json::json!({"type": "message_start", "message": {"role": "user", "content": "hi"}})).is_empty());
        let unknown = translate(&serde_json::json!({"type": "brand_new_upstream_event", "payload": {"x": 1}}));
        assert_eq!(unknown.len(), 1);
        assert_eq!(unknown[0].kind, EventKind::Unknown);
        let notify = translate(&serde_json::json!({
            "type": "message_end", "message": {
                "role": "custom", "customType": "subagent-notify", "content": "notice",
                "details": {"runs": [{"agent": "scout", "status": "failed", "runId": "00000000-0000-4000-8000-000000000012", "durationMs": 12}]}
            }
        }));
        assert!(notify.iter().all(|event| event.kind == EventKind::SubAgent));
        assert_eq!(notify[0].payload["status"], "failed");
        assert_eq!(notify[0].payload["notification"], true);
    }

    /// Other tools keep the plain tool card: only the delegation tool is
    /// expanded into child agents.
    #[test]
    fn a_regular_tool_is_still_one_tool_call() {
        let value = serde_json::json!({
            "type": "tool_execution_start",
            "toolCallId": "call_9",
            "toolName": "bash",
            "args": { "command": "ls" }
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::ToolCall);
        assert_eq!(events[0].payload["tool"], "bash");
    }

    #[test]
    fn thinking_deltas_keep_their_text() {
        let value = serde_json::json!({
            "type": "message_update",
            "assistantMessageEvent": { "type": "thinking_delta", "delta": "先读文件" }
        });
        let events = translate(&value);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Thinking);
        assert_eq!(events[0].payload["delta"], "先读文件");
        // Boundaries carry no text and should not become ledger noise.
        assert!(
            translate(&serde_json::json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "thinking_end", "content": "done" }
            }))
            .is_empty()
        );
    }

    #[test]
    fn non_json_lines_are_ignored() {
        assert!(parse_line("Starting pi...").is_none());
        assert!(parse_line("{\"type\":\"agent_start\"}").is_some());
    }

    /// The persona a user saved has to become arguments pi actually reads. A
    /// unit test over `Command`'s argv is the narrowest proof that it is not
    /// lost between the catalog and the child process.
    fn argv(persona: OpenedSession, allow_tools: bool, tools: &[String]) -> Vec<String> {
        // One directory per call. The tests in this binary run in parallel and
        // used to share `<temp>/anvil-pi-argv-<pid>`, so one test's cleanup made
        // the next `create_dir_all` fail with "the file already exists" — a red
        // suite roughly one run in three.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "anvil-pi-argv-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let adapter = PiAdapter::new(Some(PathBuf::from("D:/tools/pi/pi.exe")));
        let context = SessionContext {
            state_dir: dir.clone(),
            run_timeout: Some(Duration::from_secs(60)),
        };
        let command = adapter
            .command(&context, &persona, allow_tools, tools)
            .expect("build command");
        let args = command
            .get_args()
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        args
    }

    /// The interface this adapter speaks: a live stdin, not a one-shot prompt.
    #[test]
    fn the_command_is_the_long_lived_rpc_interface_not_print_mode() {
        let args = argv(OpenedSession::default(), true, &[]);
        let mode = args
            .iter()
            .position(|arg| arg == "--mode")
            .and_then(|index| args.get(index + 1))
            .cloned();
        assert_eq!(mode.as_deref(), Some("rpc"), "{args:?}");
        assert!(
            !args.iter().any(|arg| arg == "-p" || arg == "--print"),
            "RPC mode must not also be a one-shot run: {args:?}"
        );
    }

    #[test]
    fn persona_flags_reach_the_runtime() {
        let opened = OpenedSession {
            permission: String::new(),
            runtime_id: ID.to_string(),
            native_id: "s1".into(),
            model: "auto/fast".into(),
            cwd: "D:/work/api".into(),
            allow_tools: true,
            tools: vec!["read".into(), "grep".into()],
            agent_id: "migration-engineer".into(),
            thinking: "high".into(),
            system_prompt: "你是 {{agent}}，仓库 {{repo_path}}，模型 {{model}}，{{target_version}}"
                .into(),
            append_system_prompt: "历史结论摘要".into(),
            skills: vec!["D:/skills/review.md".into(), "D:/skills/docs".into()],
            project_trust: None,
        };
        let args = argv(opened, true, &["read".into(), "grep".into()]);
        let flag = |name: &str| -> Option<String> {
            args.iter()
                .position(|arg| arg == name)
                .and_then(|index| args.get(index + 1))
                .cloned()
        };
        assert_eq!(
            flag("--system-prompt").as_deref(),
            Some("你是 migration-engineer，仓库 D:/work/api，模型 auto/fast，{{target_version}}"),
            "known variables render, unknown ones stay verbatim"
        );
        assert_eq!(
            flag("--append-system-prompt").as_deref(),
            Some("历史结论摘要")
        );
        assert_eq!(flag("--thinking").as_deref(), Some("high"));
        assert_eq!(flag("--tools").as_deref(), Some("read,grep"));
        let skill_args: Vec<&str> = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| arg.as_str() == "--skill")
            .map(|(index, _)| args[index + 1].as_str())
            .collect();
        assert_eq!(skill_args, vec!["D:/skills/review.md", "D:/skills/docs"]);
    }

    /// Measured on pi 1.5.0: resuming a session whose transcript recorded a
    /// loadout without `subagent` drops the extension tool when the run is
    /// started with an allowlist, but keeps it with an exclusion list. That is
    /// the difference between "the model delegates" and "the model says it has
    /// no subagent tool and spawns `pi -p` through bash".
    #[test]
    fn a_widened_tool_list_becomes_exclusions_so_a_resumed_session_keeps_extensions() {
        let tools: Vec<String> = [
            "read", "write", "edit", "bash", "grep", "find", "ls", "subagent",
        ]
        .iter()
        .map(|name| (*name).to_string())
        .collect();
        let args = argv(OpenedSession::default(), true, &tools);
        assert!(
            args.iter().any(|arg| arg == "--exclude-tools"),
            "a full default set plus an extension tool is an exclusion, not an allowlist: {args:?}"
        );
        assert!(!args.iter().any(|arg| arg == "--tools"), "{args:?}");
        let excluded = args
            .iter()
            .position(|arg| arg == "--exclude-tools")
            .and_then(|index| args.get(index + 1))
            .cloned();
        assert_eq!(excluded.as_deref(), Some("ask_question"));
    }

    #[test]
    fn a_narrowed_tool_list_keeps_the_allowlist() {
        let tools = vec!["read".to_string(), "grep".to_string()];
        let args = argv(OpenedSession::default(), true, &tools);
        let allowed = args
            .iter()
            .position(|arg| arg == "--tools")
            .and_then(|index| args.get(index + 1))
            .cloned();
        assert_eq!(allowed.as_deref(), Some("read,grep"));
        assert!(!args.iter().any(|arg| arg == "--exclude-tools"), "{args:?}");
    }

    #[test]
    fn exactly_the_builtin_list_stays_an_allowlist() {
        // An Agent saved before delegation existed must not silently gain the
        // extension tool: its list names only the built-ins on purpose.
        let tools: Vec<String> = BUILTIN_TOOLS
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let args = argv(OpenedSession::default(), true, &tools);
        assert!(args.iter().any(|arg| arg == "--tools"), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "--exclude-tools"), "{args:?}");
    }

    #[test]
    fn an_explicit_ask_question_is_not_silently_excluded() {
        let tools: Vec<String> = [
            "read",
            "write",
            "edit",
            "bash",
            "grep",
            "find",
            "ls",
            "ask_question",
        ]
        .iter()
        .map(|name| (*name).to_string())
        .collect();
        let args = argv(OpenedSession::default(), true, &tools);
        let allowed = args
            .iter()
            .position(|arg| arg == "--tools")
            .and_then(|index| args.get(index + 1))
            .cloned();
        assert_eq!(
            allowed.as_deref(),
            Some("read,write,edit,bash,grep,find,ls,ask_question"),
            "an explicit choice is respected rather than overridden by our default"
        );
    }

    /// The permission picker reaches the CLI as flags, not as a label.
    #[test]
    fn the_permission_plan_becomes_a_tool_allowlist_and_a_trust_flag() {
        // read-only: pi's own documented read-only mode.
        let read_only = argv(
            OpenedSession {
                project_trust: Some(false),
                ..OpenedSession::default()
            },
            true,
            &crate::model::READ_ONLY_TOOLS
                .iter()
                .map(|name| (*name).to_string())
                .collect::<Vec<_>>(),
        );
        let allowed = read_only
            .iter()
            .position(|arg| arg == "--tools")
            .and_then(|index| read_only.get(index + 1))
            .cloned();
        assert_eq!(
            allowed.as_deref(),
            Some("read,grep,find,ls"),
            "{read_only:?}"
        );
        assert!(
            read_only.iter().any(|arg| arg == "--no-approve"),
            "{read_only:?}"
        );

        let trusted = argv(
            OpenedSession {
                project_trust: Some(true),
                ..OpenedSession::default()
            },
            true,
            &[],
        );
        assert!(trusted.iter().any(|arg| arg == "--approve"), "{trusted:?}");
        assert!(
            !trusted.iter().any(|arg| arg == "--no-approve"),
            "{trusted:?}"
        );

        // No decision means no flag: the runtime keeps its own default.
        let untouched = argv(OpenedSession::default(), true, &[]);
        assert!(
            !untouched
                .iter()
                .any(|arg| arg == "--approve" || arg == "--no-approve"),
            "{untouched:?}"
        );
    }

    #[test]
    fn an_agent_without_persona_does_not_change_the_runtime_defaults() {
        let args = argv(OpenedSession::default(), false, &[]);
        for absent in [
            "--system-prompt",
            "--append-system-prompt",
            "--thinking",
            "--skill",
            "--tools",
        ] {
            assert!(!args.iter().any(|arg| arg == absent), "{absent} leaked in");
        }
        assert!(args.iter().any(|arg| arg == "--no-tools"));
    }

    /// Pictures travel as real content blocks in the RPC `images` array. A
    /// bare `@path` in the message is only text to the model, which is what
    /// made an image-capable model fall back to local OCR.
    #[test]
    fn images_travel_as_content_blocks_in_the_prompt_command() {
        let blocks = vec![
            serde_json::json!({ "type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png" }),
            serde_json::json!({ "type": "image", "data": "AAAA", "mimeType": "image/jpeg" }),
        ];
        let command = prompt_command("turn-1", "look at these", &blocks);
        assert_eq!(command["type"], "prompt");
        assert_eq!(command["message"], "look at these");
        assert_eq!(command["images"], serde_json::Value::Array(blocks));
    }

    #[test]
    fn a_text_only_turn_carries_no_attachment() {
        let command = prompt_command("turn-1", "hello", &[]);
        assert_eq!(command["message"], "hello");
        assert!(command.get("images").is_none());
    }

    #[test]
    fn legacy_command_rewrites_a_persisted_native_roster_back_to_sync_subagent() {
        let native = crate::subagents::native_roster("auto", 3);
        let opened = OpenedSession {
            append_system_prompt: format!("# Notes\n\n{native}\n## Other\nkeep"),
            ..Default::default()
        };
        let args = argv(opened, true, &[]);
        let append = args
            .iter()
            .position(|arg| arg == "--append-system-prompt")
            .and_then(|index| args.get(index + 1))
            .expect("append prompt");
        assert!(append.contains("# Notes"), "{append}");
        assert!(append.contains("## Other\nkeep"), "{append}");
        assert!(append.contains("`subagent`"), "{append}");
        assert!(append.contains("同步等待结果"), "{append}");
        assert!(append.contains("`reviewer` —"), "{append}");
        assert!(!append.contains("async: true"), "{append}");
        assert!(!append.contains("async: false"), "{append}");
        assert!(!append.contains("asyncByDefault"), "{append}");
        assert!(!append.contains("boundedFanout"), "{append}");
        assert!(!append.contains("background_worker"), "{append}");
        assert!(!append.contains("async 能力"), "{append}");

        // Ordinary append text and legacy blocks stay byte-for-byte unchanged.
        assert_eq!(rewrite_native_roster_for_legacy("历史结论摘要"), "历史结论摘要");
        let legacy = "## 子 agent（委派）\n\n- `scout` — Fast recon\n- 同时最多并行 2 个子任务。";
        assert_eq!(rewrite_native_roster_for_legacy(legacy), legacy);
    }

    #[test]
    fn an_image_file_is_base64_encoded_with_its_mime_type() {
        let dir = std::env::temp_dir().join(format!(
            "anvil-pi-image-{}-{}",
            std::process::id(),
            crate::clock::unix_millis()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let png = dir.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nabc").expect("write");
        let blocks = image_blocks(&[png]).expect("blocks");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "image");
        assert_eq!(blocks[0]["mimeType"], "image/png");
        assert_eq!(blocks[0]["data"], crate::preview::base64(b"\x89PNG\r\n\x1a\nabc"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The compact response and the compaction event carry the same shape; the
    /// ledger must keep the runtime's own numbers, not a local estimate.
    #[test]
    fn reads_pi_compaction_result() {
        let value = serde_json::json!({
            "summary": "Earlier work summarized.",
            "firstKeptEntryId": "entry-42",
            "tokensBefore": 150000,
            "estimatedTokensAfter": 32000,
            "usage": { "input": 32000, "output": 1200 }
        });
        let outcome = compact_outcome(&value);
        assert_eq!(outcome.summary, "Earlier work summarized.");
        assert_eq!(outcome.first_kept_entry_id.as_deref(), Some("entry-42"));
        assert_eq!(outcome.tokens_before, Some(150000));
        assert_eq!(outcome.estimated_tokens_after, Some(32000));
        assert!(outcome.usage.is_some());
    }
    /// PIB02: the session runs the Pi this app carries.
    ///
    /// `node <cli>` with `PI_CODING_AGENT_DIR` pinned to the Anvil data root is
    /// the whole contract; the rest of the argv is unchanged, which is what
    /// keeps the RPC protocol and the tool flags working exactly as before.
    #[test]
    fn a_bundled_adapter_spawns_node_then_the_cli_with_the_data_root() {
        let root = std::env::temp_dir().join(format!("anvil-pi-bundled-{}", std::process::id()));
        let bundle = anvil_catalog::runtime::bundled::BundledPi {
            root: root.clone(),
            node: root.join("node/bin/node"),
            cli: root.join("pi/dist/bundle/cli.js"),
            pi_ai: root.join("pi/pi-ai/dist/providers/all.js"),
            subagent_source: root.join("pi/examples/extensions/subagent"),
            package_dir: root.join("pi/node_modules/@earendil-works/pi-coding-agent"),
            subagents: root.join("pi/node_modules/pi-subagents"),
            subagents_entry: root.join("pi/node_modules/pi-subagents/bundle/index.js"),
            subagents_license_file: root.join("pi/node_modules/pi-subagents/LICENSE"),
            pi_license: "MIT".to_string(),
            subagents_version: "0.91.0".to_string(),
            subagents_license: "MIT".to_string(),
            agent_dir: root.join("data"),
            skill_root: root.join("data/skill"),
            node_version: "24.16.0".to_string(),
            pi_version: "1.6.0".to_string(),
            target: "win-x64".to_string(),
        };
        let adapter = PiAdapter::bundled(bundle.clone());
        let context = SessionContext {
            state_dir: root.join("state"),
            run_timeout: Some(Duration::from_secs(60)),
        };
        let command = adapter
            .command(&context, &OpenedSession::default(), true, &[])
            .expect("build command");

        assert_eq!(command.get_program(), bundle.node.as_os_str());
        let args: Vec<String> = command
            .get_args()
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], bundle.cli.to_string_lossy());
        assert!(args.contains(&"--mode".to_string()));
        assert!(args.contains(&"rpc".to_string()));

        let agent_env = command
            .get_envs()
            .find(|(key, _)| *key == std::ffi::OsStr::new("PI_CODING_AGENT_DIR"))
            .and_then(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
            .expect("PI_CODING_AGENT_DIR must be set for the child");
        assert_eq!(std::path::Path::new(&agent_env), bundle.agent_dir);
        for removed in ["NODE_PATH", "NODE_OPTIONS", "PI_PACKAGE_DIR"] {
            assert!(
                command
                    .get_envs()
                    .any(|(key, value)| key == std::ffi::OsStr::new(removed) && value.is_none()),
                "{removed} must be cleared for the child"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A damaged install must read as a bundled error, not as "pi is missing on
    /// PATH" — the second message sends the user to install something this build
    /// will never run.
    #[test]
    fn opening_an_incomplete_bundle_names_the_bundled_files() {
        let root = std::env::temp_dir().join(format!("anvil-pi-damaged-{}", std::process::id()));
        let bundle = anvil_catalog::runtime::bundled::BundledPi {
            root: root.clone(),
            node: root.join("node/bin/node"),
            cli: root.join("pi/dist/bundle/cli.js"),
            pi_ai: root.join("pi/pi-ai/dist/providers/all.js"),
            subagent_source: root.join("pi/examples/extensions/subagent"),
            package_dir: root.join("pi/node_modules/@earendil-works/pi-coding-agent"),
            subagents: root.join("pi/node_modules/pi-subagents"),
            subagents_entry: root.join("pi/node_modules/pi-subagents/bundle/index.js"),
            subagents_license_file: root.join("pi/node_modules/pi-subagents/LICENSE"),
            pi_license: "MIT".to_string(),
            subagents_version: "0.91.0".to_string(),
            subagents_license: "MIT".to_string(),
            agent_dir: root.join("data"),
            skill_root: root.join("data/skill"),
            node_version: "24.16.0".to_string(),
            pi_version: "1.6.0".to_string(),
            target: "win-x64".to_string(),
        };
        let adapter = PiAdapter::bundled(bundle);
        let context = SessionContext {
            state_dir: root.join("state"),
            run_timeout: None,
        };
        let error = adapter
            .open(&context, &SessionSpec::default())
            .expect_err("a bundle without files must not open");
        let text = error.to_string();
        assert!(text.contains("bundled pi runtime is incomplete"), "{text}");
        assert!(text.contains("reinstall Anvil"), "{text}");
        assert!(
            !text.contains("PATH"),
            "must not suggest installing pi from PATH: {text}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A damaged bundle in the chat path is the same statement as in the
    /// catalogue: the reason the loader gave, and no process started. The
    /// alternative — the system adapter — would run whatever `pi` the machine
    /// has while the page claims to show the bundled version (ADR 0009).
    #[test]
    fn an_unavailable_runtime_refuses_to_open_and_names_the_reason() {
        let root = std::env::temp_dir().join(format!("anvil-pi-unavailable-{}", std::process::id()));
        let reason = "the bundled Pi runtime is incomplete: cli.js is missing; reinstall Anvil";
        let adapter = PiAdapter::unavailable(reason.to_string());
        let context = SessionContext {
            state_dir: root.join("state"),
            run_timeout: None,
        };
        let error = adapter
            .open(&context, &SessionSpec::default())
            .expect_err("a damaged bundle must not open a session");
        let text = error.to_string();
        assert!(text.contains(reason), "{text}");
        assert!(text.contains("reinstall Anvil"), "{text}");
        assert!(
            !text.contains("PATH"),
            "must not suggest installing pi from PATH: {text}"
        );
        assert!(
            !root.join("state").exists(),
            "a refused open must not create session directories"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
    /// A steer event keeps the reader's text and carries the resolved context
    /// metadata when attachments were part of the steer. Text-only steers keep
    /// the old payload shape with no empty `context` field.
    #[test]
    fn a_steer_feed_event_carries_its_context_metadata() {
        let context = vec![ResolvedRef {
            kind: crate::model::ContextKind::File,
            path: "/work/uploads/report.pdf".into(),
            label: Some("report.pdf".into()),
            bytes: 4096,
            chars: 120,
            truncated: false,
            outside_root: false,
        }];
        let feed = Feed::Steer {
            text: "请查看附件".into(),
            context: context.clone(),
        };
        let Feed::Steer { text, context } = feed else {
            panic!("expected a steer feed");
        };
        let event = steer_event(text, &context);
        assert_eq!(event.kind, EventKind::UserSteer);
        assert_eq!(event.payload["text"], "请查看附件");
        let refs = event.payload["context"].as_array().expect("context array");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0]["kind"], "file");
        assert_eq!(refs[0]["path"], "/work/uploads/report.pdf");
        assert_eq!(refs[0]["label"], "report.pdf");
        assert_eq!(refs[0]["bytes"], 4096);

        let plain = steer_event("纯文字".into(), &[]);
        assert_eq!(plain.kind, EventKind::UserSteer);
        assert_eq!(plain.payload["text"], "纯文字");
        assert!(plain.payload.get("context").is_none());
    }

    /// PI-SUBAGENT-06: the gate-open native adapter launches the bundled Node/Pi
    /// with the isolated policy arguments, sanitized environment and isolated
    /// session directory, never the legacy extension/ambient channel.
    #[test]
    fn a_native_bundled_adapter_uses_isolated_args_env_and_session_dir() {
        let root = std::env::temp_dir().join(format!(
            "anvil-pi-native-cmd-{}-{}",
            std::process::id(),
            crate::clock::unix_millis()
        ));
        let data = root.join("data");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        crate::native_subagents::write_mode(&data, crate::native_subagents::SubagentRuntimeMode::Native)
            .expect("native switch");
        let policy = crate::native_subagents::prepare_native_state(&data).expect("native state");
        let bundle_root = root.join("bundle");
        let subagents = bundle_root.join("pi/node_modules/pi-subagents");
        let entry = subagents.join("bundle/index.js");
        let capability = subagents.join("bundle/capability-ceiling.js");
        std::fs::create_dir_all(entry.parent().expect("entry parent")).expect("mkdir");
        std::fs::write(&entry, "// extension\n").expect("entry");
        std::fs::write(&capability, "// ceiling\n").expect("ceiling");
        let package_dir = bundle_root.join("pi/node_modules/@earendil-works/pi-coding-agent");
        std::fs::create_dir_all(&package_dir).expect("package dir");
        let node = bundle_root.join("node/bin/node");
        let cli = package_dir.join("dist/bundle/cli.js");
        std::fs::create_dir_all(node.parent().expect("node parent")).expect("node dir");
        std::fs::write(&node, b"#!/bin/sh\n").expect("node");
        let bundle = anvil_catalog::runtime::bundled::BundledPi {
            root: bundle_root.clone(),
            node: node.clone(),
            cli: cli.clone(),
            pi_ai: package_dir.join("node_modules/@earendil-works/pi-ai/dist/providers/all.js"),
            subagent_source: package_dir.join("examples/extensions/subagent"),
            package_dir,
            subagents: subagents.clone(),
            subagents_entry: entry.clone(),
            subagents_license_file: subagents.join("LICENSE"),
            pi_license: "MIT".to_string(),
            subagents_version: "0.91.0".to_string(),
            subagents_license: "MIT".to_string(),
            agent_dir: data.clone(),
            skill_root: data.join("skill"),
            node_version: "24.16.0".to_string(),
            pi_version: "1.11.0".to_string(),
            target: "test".to_string(),
        };
        let adapter = PiAdapter::bundled_native(
            bundle.clone(),
            data.clone(),
            vec![crate::subagents::ModelCatalogEntry {
                provider: "fixture".into(),
                id: "model".into(),
                thinking_levels: vec!["high".into()],
            }],
        );
        let context = SessionContext {
            state_dir: root.join("state"),
            run_timeout: None,
        };
        let opened = OpenedSession {
            runtime_id: "pi".into(),
            native_id: "sess-1".into(),
            model: "fixture/model".into(),
            cwd: workspace.to_string_lossy().into_owned(),
            allow_tools: true,
            tools: vec!["bash".to_string(), "subagent".to_string()],
            thinking: "high".into(),
            system_prompt: "persona".into(),
            ..OpenedSession::default()
        };
        let command = adapter.command(&context, &opened, true, &opened.tools).expect("command");
        assert_eq!(command.get_program(), node.as_os_str());
        let args: Vec<String> = command
            .get_args()
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], cli.to_string_lossy());
        for required in [
            "--mode",
            "rpc",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            "--no-mcp",
            "--no-approve",
            "--offline",
            "builtin:tool-search",
        ] {
            assert!(args.contains(&required.to_string()), "missing {required}: {args:?}");
        }
        assert!(args.contains(&entry.to_string_lossy().into_owned()), "{args:?}");
        assert!(
            args.contains(&policy.roots.policy_extension),
            "policy extension missing: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg == "--approve"),
            "native launch must never trust a project: {args:?}"
        );
        assert!(
            !args.iter().any(|arg| arg == "--tools" || arg == "--exclude-tools"),
            "native tool surface comes from the validated policy: {args:?}"
        );
        assert!(!args.iter().any(|arg| arg == "--skill"), "{args:?}");
        let session_dir_index = args
            .iter()
            .position(|arg| arg == "--session-dir")
            .expect("session dir arg");
        let session_dir = &args[session_dir_index + 1];
        let sessions_root = std::fs::canonicalize(&policy.roots.sessions_dir)
            .unwrap_or_else(|_| PathBuf::from(&policy.roots.sessions_dir));
        assert!(
            std::path::Path::new(session_dir).starts_with(&sessions_root),
            "native session dir must stay isolated: {session_dir} vs {}",
            sessions_root.display()
        );
        assert!(session_dir.ends_with("sess-1"), "{session_dir}");

        let envs: std::collections::BTreeMap<String, String> = command
            .get_envs()
            .filter_map(|(key, value)| {
                Some((
                    key.to_string_lossy().into_owned(),
                    value?.to_string_lossy().into_owned(),
                ))
            })
            .collect();
        assert_eq!(
            envs.get("PI_CODING_AGENT_DIR").map(String::as_str),
            Some(policy.roots.agent_dir.as_str())
        );
        for (key, _) in command.get_envs() {
            let key = key.to_string_lossy();
            assert!(
                !key.starts_with("ANVIL_"),
                "native parent env must not carry host channel {key}"
            );
            assert!(
                !key.starts_with("MYAGENT_"),
                "native parent env must not carry legacy host channel {key}"
            );
        }
        assert!(!envs.contains_key("ANVIL_WORKER_DIR"));
        assert!(!envs.contains_key("ANVIL_SKILL_ROOT"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// PI-SUBAGENT-07: real 0.91.0 streamed progress stays bounded, opt-in and
    /// keeps multi-child identity; text/args/output never enter the payload.
    #[test]
    fn real_0_91_progress_payload_is_opt_in_bounded_and_keeps_child_identity() {
        let value = serde_json::json!({
            "type": "tool_execution_update",
            "toolCallId": "call_progress",
            "toolName": "subagent",
            "partialResult": { "details": {
                "mode": "workflow",
                "results": [
                    {"agent": "scout", "status": "running", "progressSummary": {"toolCount": 2},
                     "progress": {"status": "running", "toolCount": 2, "turnCount": 1, "currentTool": "bash",
                                  "activityState": "active_long_running",
                                  "recentTools": [{"tool": "bash", "args": {"command": "SECRET_ARG"}}, {"tool": "read", "args": {"path": "SECRET_PATH"}}],
                                  "recentOutput": ["SECRET_OUTPUT"], "progressText": "SECRET_TEXT"}},
                    {"agent": "reviewer", "status": "running",
                     "progress": {"status": "running", "toolCount": 1, "currentTool": "grep",
                                  "recentTools": [{"tool": "grep", "args": {"pattern": "SECRET_PATTERN"}}],
                                  "recentOutput": ["SECRET_OUTPUT_B"]}}
                ],
                "progress": [
                    {"status": "running", "toolCount": 2, "currentTool": "bash"},
                    {"status": "running", "toolCount": 1, "currentTool": "grep"}
                ]
            }}
        });
        let default_events = translate(&value);
        assert_eq!(default_events.len(), 2);
        assert!(default_events.iter().all(|event| event.payload.get("progress").is_none()));
        assert_eq!(default_events[0].payload["toolCallId"], "call_progress");
        assert_eq!(default_events[1].payload["agentId"], "call_progress#1");

        let limits = crate::native_capabilities::AdvancedCapabilityLimits {
            streaming_max_children: 1,
            streaming_max_recent_tools: 1,
            ..crate::native_capabilities::AdvancedCapabilityLimits::default()
        };
        let events = translate_with_capabilities(&value, Some(&limits));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].payload["agentId"], "call_progress#0");
        assert_eq!(events[1].payload["agentId"], "call_progress#1");
        assert_eq!(events[0].payload["toolCallId"], "call_progress");
        assert_eq!(events[1].payload["toolCallId"], "call_progress");
        let progress = &events[0].payload["progress"];
        assert_eq!(progress["toolCount"], 2);
        assert_eq!(progress["turnCount"], 1);
        assert_eq!(progress["currentTool"], "bash");
        assert_eq!(progress["activityState"], "active_long_running");
        assert_eq!(progress["recentTools"], serde_json::json!(["read"]));
        assert!(events[1].payload.get("progress").is_none(), "child cap hides progress only");
        let progress_json = serde_json::to_string(progress).expect("progress json");
        for secret in ["SECRET_ARG", "SECRET_PATH", "SECRET_OUTPUT", "SECRET_TEXT", "SECRET_PATTERN", "SECRET_OUTPUT_B"] {
            assert!(!progress_json.contains(secret), "progress payload leaked {secret}");
        }
    }

}
