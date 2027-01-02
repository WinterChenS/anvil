//! Persistent Pi RPC transport for Anvi.
//!
//! The bundled Pi child owns the agent loop; this module owns only the process
//! boundary: launch shape, host-extension installation, JSONL framing and a
//! bounded shutdown. Everything here fails closed and keeps prompt text and
//! bridge tokens out of errors and logs.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anvil_catalog::runtime::bundled::BundledPi;
use serde_json::{Map, Value};

const HOST_EXTENSION_ASSET: &str = include_str!("../../assets/anvil-host/index.js");

/// Short persona append for Pi. It sets the user-facing name/context only; Pi's
/// own system prompt and tool descriptions stay intact (no envelope rules).
pub(crate) const ANVI_PERSONA: &str = "You are Anvi, the helpful assistant inside the Anvil desktop app. Use the anvil_* tools to discover and operate Anvil's application, browser, plan, task, goal, pending and user-question capabilities, and use the official subagent tools for delegation. Reply in the user's language with clear, concise answers.";

const MAX_STDERR_TAIL_BYTES: usize = 4 * 1024;
const MAX_CLOSED_REASON_CHARS: usize = 4 * 1024;
const MAX_ERROR_CHARS: usize = 400;
const MAX_REQUEST_SEQUENCE: u64 = u64::MAX - 1;
const STDOUT_CLOSE_STDERR_WAIT: Duration = Duration::from_millis(100);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const SHUTDOWN_JOIN_BOUND: Duration = Duration::from_secs(2);
const SHUTDOWN_POLL: Duration = Duration::from_millis(10);

static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Everything needed to launch one Pi RPC session. Kept without `Debug` so the
/// bridge token cannot accidentally be formatted into a log line.
#[derive(Clone)]
pub(crate) struct PiLaunchConfig {
    pub(crate) bundle: Arc<BundledPi>,
    pub(crate) data_dir: PathBuf,
    pub(crate) bridge_url: String,
    pub(crate) bridge_token: String,
}

#[derive(Debug, Clone)]
pub(crate) enum PiTransportEvent {
    Record(Value),
    Closed(String),
}

pub(crate) trait PiTransport: Send + Sync {
    fn prompt(&self, message: &str, images: &[Value]) -> Result<(), String>;
    fn steer(&self, message: &str, images: &[Value]) -> Result<(), String>;
    fn abort(&self) -> Result<(), String>;
    fn respond_ui(&self, response: Value) -> Result<(), String>;
    fn recv_timeout(&self, timeout: Duration) -> Option<PiTransportEvent>;
    fn is_closed(&self) -> bool {
        false
    }
    fn shutdown(&self);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn plain_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.as_os_str().to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

fn bounded_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn io_error_text(error: &std::io::Error) -> String {
    bounded_text(&error.to_string(), MAX_ERROR_CHARS)
}

fn host_extension_path(data_dir: &Path) -> PathBuf {
    plain_path(data_dir)
        .join("anvi")
        .join("extensions")
        .join("anvil-host")
        .join("index.js")
}

/// Refuse symlinks and non-directories at each component under `data_dir/anvi`:
/// the extension is executable code loaded by Pi, so it must stay inside the
/// data root even if something has replaced a directory with a link.
fn ensure_plain_directory(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing symlink in host extension path: {}",
                    dir.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!(
                    "host extension path component is not a directory: {}",
                    dir.display()
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match fs::create_dir(dir) {
                Ok(()) => Ok(()),
                Err(create_error) if create_error.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Re-check after the race so a concurrent symlink swap still fails closed.
                    ensure_plain_directory(dir)
                }
                Err(create_error) => Err(format!(
                    "cannot create host extension directory {}: {}",
                    dir.display(),
                    io_error_text(&create_error)
                )),
            }
        }
        Err(error) => Err(format!(
            "cannot inspect host extension directory {}: {}",
            dir.display(),
            io_error_text(&error)
        )),
    }
}

fn ensure_plain_target(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing symlink at host extension target: {}",
                    path.display()
                ));
            }
            if !meta.is_file() {
                return Err(format!(
                    "host extension target is not a file: {}",
                    path.display()
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot inspect host extension target {}: {}",
            path.display(),
            io_error_text(&error)
        )),
    }
}

/// Install the host extension atomically and idempotently. The content always
/// comes from the compiled asset so a stale or tampered file is replaced on the
/// next launch, while symlink components and symlink targets are rejected.
pub(crate) fn install_host_extension(data_dir: &Path) -> Result<PathBuf, String> {
    let data_dir = plain_path(data_dir);
    fs::create_dir_all(&data_dir).map_err(|error| {
        format!(
            "cannot create Anvil data directory {}: {}",
            data_dir.display(),
            io_error_text(&error)
        )
    })?;
    let anvi_dir = data_dir.join("anvi");
    let extensions_dir = anvi_dir.join("extensions");
    let host_dir = extensions_dir.join("anvil-host");
    for dir in [&anvi_dir, &extensions_dir, &host_dir] {
        ensure_plain_directory(dir)?;
    }
    let target = host_dir.join("index.js");
    ensure_plain_target(&target)?;

    let sequence = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let tmp = host_dir.join(format!(
        ".index.js.{}.{}.tmp",
        std::process::id(),
        sequence
    ));
    let write_result = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|error| {
                format!(
                    "cannot create host extension temp file {}: {}",
                    tmp.display(),
                    io_error_text(&error)
                )
            })?;
        file.write_all(HOST_EXTENSION_ASSET.as_bytes())
            .map_err(|error| {
                format!(
                    "cannot write host extension temp file {}: {}",
                    tmp.display(),
                    io_error_text(&error)
                )
            })?;
        file.sync_all().map_err(|error| {
            format!(
                "cannot sync host extension temp file {}: {}",
                tmp.display(),
                io_error_text(&error)
            )
        })?;
        drop(file);
        fs::rename(&tmp, &target).map_err(|error| {
            format!(
                "cannot install host extension {}: {}",
                target.display(),
                io_error_text(&error)
            )
        })
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(target)
}

fn require_bundle_file(path: &Path, label: &str) -> Result<(), String> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(format!("{label} is not a file: {}", path.display())),
        Err(error) => Err(format!(
            "{label} is missing at {}: {}",
            path.display(),
            io_error_text(&error)
        )),
    }
}

const BUILTIN_EXTENSIONS: &[&str] = &[
    "builtin:mcp",
    "builtin:llama.cpp",
    "builtin:codemode",
    "builtin:tool-search",
];

/// Legacy and retired extension names that conflict with the official
/// pi-subagents bundle or the host extension installed by Anvi.
const RETIRED_EXTENSION_NAMES: &[&str] = &[
    "subagent",
    "subagent.ts",
    "subagent.js",
    "anvil-background",
    "anvil-host",
];

fn is_retired_extension_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if RETIRED_EXTENSION_NAMES.contains(&lower.as_str()) {
        return true;
    }
    Path::new(&lower)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| RETIRED_EXTENSION_NAMES.contains(&stem))
}

fn read_settings(data_dir: &Path) -> Option<Value> {
    let text = fs::read_to_string(data_dir.join("settings.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn disabled_builtins(settings: Option<&Value>) -> HashSet<String> {
    let mut disabled = HashSet::new();
    let Some(list) = settings
        .and_then(|settings| settings.get("extensions"))
        .and_then(Value::as_array)
    else {
        return disabled;
    };
    for item in list.iter().filter_map(Value::as_str) {
        let trimmed = item.trim();
        let disabled_name = trimmed
            .strip_prefix("-builtin:")
            .or_else(|| trimmed.strip_prefix("!builtin:"));
        if let Some(name) = disabled_name {
            disabled.insert(name.to_ascii_lowercase());
        }
    }
    disabled
}

/// Explicit extensions passed to Pi. Deduplicates by normalized path and by
/// case-insensitive entry name so a directory/file pair or a settings alias
/// cannot register the same tool twice.
#[derive(Default)]
struct SelectedExtensions {
    args: Vec<OsString>,
    seen_paths: HashSet<String>,
    seen_names: HashSet<String>,
}

impl SelectedExtensions {
    fn push(&mut self, value: OsString, name: Option<&str>) {
        let key = value
            .to_string_lossy()
            .to_ascii_lowercase()
            .replace('\\', "/");
        if self.seen_paths.contains(&key) {
            return;
        }
        if let Some(name) = name {
            let lower = name.to_ascii_lowercase();
            if !lower.is_empty() && self.seen_names.contains(&lower) {
                return;
            }
            self.seen_names.insert(lower);
        }
        self.seen_paths.insert(key);
        self.args.push(value);
    }
}

fn plain_file(path: &Path) -> bool {
    matches!(
        fs::symlink_metadata(path),
        Ok(meta) if !meta.file_type().is_symlink() && meta.is_file()
    )
}

fn safe_relative_manifest_path(dir: &Path, declared: &str) -> Option<PathBuf> {
    let relative = Path::new(declared);
    if relative.is_absolute()
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(dir.join(relative))
}

fn directory_has_extension_entry(dir: &Path) -> bool {
    for index in ["index.ts", "index.js"] {
        if plain_file(&dir.join(index)) {
            return true;
        }
    }
    let manifest = dir.join("package.json");
    if !plain_file(&manifest) {
        return false;
    }
    let Some(value) = fs::read_to_string(&manifest)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return false;
    };
    let declared = value
        .get("pi")
        .and_then(|pi| pi.get("extensions"))
        .and_then(Value::as_array)
        .or_else(|| value.get("pi.extensions").and_then(Value::as_array));
    declared.is_some_and(|list| {
        list.iter().filter_map(Value::as_str).any(|entry| {
            if entry.contains('*') {
                // Pi resolves globs itself; accept the manifest without
                // guessing at filesystem-dependent matches here.
                return true;
            }
            safe_relative_manifest_path(dir, entry).is_some_and(|path| plain_file(&path))
        })
    })
}

fn script_stem(name: &str) -> Option<String> {
    let path = Path::new(name);
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if extension != "ts" && extension != "js" {
        return None;
    }
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty() && !stem.starts_with('.'))
        .map(str::to_owned)
}

/// Discover one level of `<data_dir>/extensions` while skipping symlinks,
/// dotfiles, non-UTF-8 names and retired legacy extensions.
fn discover_extensions(data_dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = fs::read_dir(data_dir.join("extensions")) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.is_empty()
            || name.starts_with('.')
            || name.contains('/')
            || name.contains('\\')
        {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if is_retired_extension_name(&name) {
            continue;
        }
        if meta.is_dir() {
            if directory_has_extension_entry(&path) {
                found.push((path, name));
            }
        } else if meta.is_file() {
            if let Some(stem) = script_stem(&name) {
                if !is_retired_extension_name(&stem) {
                    found.push((path, stem));
                }
            }
        }
    }
    found.sort_by(|left, right| left.0.cmp(&right.0));
    found
}

/// Paths configured in `<data_dir>/settings.json` `"extensions"`: plain or
/// `+path`, skipping `-`/`!` exclusions, builtins (handled separately), missing
/// paths, symlinks and retired legacy extensions.
fn configured_extensions(data_dir: &Path, settings: Option<&Value>) -> Vec<(PathBuf, String)> {
    let Some(list) = settings
        .and_then(|settings| settings.get("extensions"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for item in list.iter().filter_map(Value::as_str) {
        let trimmed = item.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.starts_with('!') {
            continue;
        }
        let raw = trimmed.strip_prefix('+').unwrap_or(trimmed).trim();
        if raw.is_empty() || raw.starts_with("builtin:") {
            continue;
        }
        let configured = Path::new(raw);
        let candidate = if configured.is_absolute() {
            configured.to_path_buf()
        } else {
            let mut joined = data_dir.to_path_buf();
            for component in configured.components() {
                match component {
                    Component::CurDir => {}
                    other => joined.push(other.as_os_str()),
                }
            }
            joined
        };
        let candidate = plain_path(&candidate);
        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(file_name) = candidate
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        if is_retired_extension_name(&file_name) {
            continue;
        }
        if meta.is_dir() {
            found.push((candidate, file_name));
        } else if meta.is_file() {
            let name = candidate
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| !stem.is_empty())
                .map(str::to_owned)
                .unwrap_or(file_name);
            if !is_retired_extension_name(&name) {
                found.push((candidate, name));
            }
        }
    }
    found
}

/// Build the full-capability Pi RPC launch command. Pi auto-discovery is
/// disabled with `--no-extensions`, then the allowed set is loaded explicitly
/// so the retired `<data_dir>/extensions/subagent` entry can never conflict
/// with the bundled official pi-subagents extension.
pub(crate) fn build_command(config: &PiLaunchConfig) -> Result<Command, String> {
    if config.bridge_url.trim().is_empty() || config.bridge_token.trim().is_empty() {
        return Err("pi launch requires the host bridge url and token".to_string());
    }
    require_bundle_file(&config.bundle.subagents_entry, "pi-subagents entry")?;
    let data_dir = plain_path(&config.data_dir);
    let host_extension = host_extension_path(&data_dir);
    match fs::symlink_metadata(&host_extension) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "host extension is a symlink: {}",
                host_extension.display()
            ));
        }
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(format!(
                "host extension is not a file: {}",
                host_extension.display()
            ));
        }
        Err(error) => {
            return Err(format!(
                "host extension is missing at {}: {}",
                host_extension.display(),
                io_error_text(&error)
            ));
        }
    }

    let package_dir = plain_path(&config.bundle.package_dir);
    let workspace_dir = data_dir
        .join("anvi")
        .join("workspaces")
        .join("workspace-default")
        .join("files");
    let session_dir = data_dir.join("anvi").join("pi").join("sessions");
    let temp_root = data_dir.join("anvi").join("pi").join("tmp");

    let mut command = config.bundle.command();
    command.current_dir(&workspace_dir);
    command.env("PI_CODING_AGENT_DIR", &data_dir);
    command.env("PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT", &package_dir);
    command.env("PI_PACKAGE_DIR", &package_dir);
    command.env("PI_SUBAGENTS_TEMP_ROOT", &temp_root);
    command.env("ANVIL_HOST_BRIDGE_URL", &config.bridge_url);
    command.env("ANVIL_HOST_BRIDGE_TOKEN", &config.bridge_token);

    let settings = read_settings(&data_dir);
    let disabled = disabled_builtins(settings.as_ref());
    let mut extensions = SelectedExtensions::default();
    for builtin in BUILTIN_EXTENSIONS {
        let name = builtin.strip_prefix("builtin:").unwrap_or(builtin);
        if !disabled.contains(&name.to_ascii_lowercase()) {
            extensions.push(OsString::from(*builtin), Some(builtin));
        }
    }
    extensions.push(
        config.bundle.subagents_entry.clone().into_os_string(),
        Some("pi-subagents"),
    );
    extensions.push(
        host_extension.clone().into_os_string(),
        Some("anvil-host"),
    );
    for (path, name) in discover_extensions(&data_dir) {
        extensions.push(path.into_os_string(), Some(&name));
    }
    for (path, name) in configured_extensions(&data_dir, settings.as_ref()) {
        extensions.push(path.into_os_string(), Some(&name));
    }

    command.arg("--mode").arg("rpc");
    command.arg("--session-id").arg("anvi-main");
    command.arg("--session-dir").arg(&session_dir);
    command.arg("--no-approve");
    command.arg("--exclude-tools").arg("ask_question");
    command.arg("--append-system-prompt").arg(ANVI_PERSONA);
    command.arg("--no-extensions");
    for extension in extensions.args {
        command.arg("--extension").arg(extension);
    }
    Ok(command)
}

struct RequestIdCounter {
    next: AtomicU64,
}

impl RequestIdCounter {
    fn new() -> Self {
        Self {
            next: AtomicU64::new(0),
        }
    }

    fn next_id(&self) -> Result<String, String> {
        let mut current = self.next.load(Ordering::Relaxed);
        loop {
            if current >= MAX_REQUEST_SEQUENCE {
                return Err("pi rpc request id space is exhausted".to_string());
            }
            match self.next.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(format!("req-{}", current + 1)),
                Err(actual) => current = actual,
            }
        }
    }
}

fn build_value_command(id: &str, kind: &str, message: Option<&str>, images: &[Value]) -> Value {
    let mut map = Map::new();
    map.insert("id".to_string(), Value::String(id.to_string()));
    map.insert("type".to_string(), Value::String(kind.to_string()));
    if let Some(message) = message {
        map.insert("message".to_string(), Value::String(message.to_string()));
    }
    if !images.is_empty() {
        map.insert("images".to_string(), Value::Array(images.to_vec()));
    }
    Value::Object(map)
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|error| format!("cannot encode Pi RPC command: {}", bounded_text(&error.to_string(), MAX_ERROR_CHARS)))?;
    // serde_json escapes embedded line breaks, but guard the framing invariant
    // so one command can never become two lines.
    if bytes.contains(&b'\n') || bytes.contains(&b'\r') {
        return Err("encoded Pi RPC command contains a line break".to_string());
    }
    bytes.push(b'\n');
    writer
        .write_all(&bytes)
        .map_err(|error| format!("cannot write Pi RPC command: {}", io_error_text(&error)))?;
    writer
        .flush()
        .map_err(|error| format!("cannot flush Pi RPC command: {}", io_error_text(&error)))?;
    Ok(())
}

/// Split the child's stdout only on LF and forward valid JSON lines. Malformed
/// or empty lines are ignored; exactly one `Closed` event is emitted at EOF or
/// read failure so callers never hang waiting for a dead session.
fn read_framed_records<R: BufRead>(mut reader: R, mut emit: impl FnMut(PiTransportEvent)) {
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => {
                emit(PiTransportEvent::Closed(
                    "pi rpc stdout closed".to_string(),
                ));
                break;
            }
            Ok(_) => {
                if buf.last() == Some(&b'\n') {
                    buf.pop();
                    if buf.last() == Some(&b'\r') {
                        buf.pop();
                    }
                } else if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                if buf.is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_slice::<Value>(&buf) {
                    emit(PiTransportEvent::Record(value));
                }
            }
            Err(error) => {
                emit(PiTransportEvent::Closed(format!(
                    "pi rpc stdout read failed: {}",
                    io_error_text(&error)
                )));
                break;
            }
        }
    }
}

struct EventQueue {
    events: Mutex<VecDeque<PiTransportEvent>>,
    ready: Condvar,
}

impl EventQueue {
    fn new() -> Self {
        Self {
            events: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
        }
    }

    fn push(&self, event: PiTransportEvent) {
        let mut events = lock(&self.events);
        events.push_back(event);
        drop(events);
        self.ready.notify_one();
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<PiTransportEvent> {
        let start = Instant::now();
        let mut events = lock(&self.events);
        loop {
            if let Some(event) = events.pop_front() {
                return Some(event);
            }
            let elapsed = start.elapsed();
            if elapsed >= timeout {
                return None;
            }
            let wait = timeout - elapsed;
            let (next, _) = self
                .ready
                .wait_timeout(events, wait)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            events = next;
        }
    }
}

struct StderrTail {
    tail: Vec<u8>,
    done: bool,
}

type StderrShared = Arc<(Mutex<StderrTail>, Condvar)>;

fn drain_stderr(mut stderr: ChildStderr, state: StderrShared) {
    let mut buf = [0u8; 1024];
    loop {
        match stderr.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => {
                let mut guard = lock(&state.0);
                guard.tail.extend_from_slice(&buf[..read]);
                let len = guard.tail.len();
                if len > MAX_STDERR_TAIL_BYTES {
                    guard.tail.drain(0..len - MAX_STDERR_TAIL_BYTES);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    {
        let mut guard = lock(&state.0);
        guard.done = true;
    }
    state.1.notify_all();
}

fn finalize_closed_reason(base: &str, stderr: &StderrShared, token: &str) -> String {
    let (mutex, condvar) = &**stderr;
    let mut guard = lock(mutex);
    let deadline = Instant::now() + STDOUT_CLOSE_STDERR_WAIT;
    while !guard.done {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let (next, _) = condvar
            .wait_timeout(guard, deadline - now)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard = next;
    }
    let mut tail = String::from_utf8_lossy(&guard.tail).into_owned();
    drop(guard);

    let mut reason = base.to_string();
    if !token.is_empty() {
        reason = reason.replace(token, "[redacted]");
        tail = tail.replace(token, "[redacted]");
    }
    let tail = tail.replace('\r', " ").replace('\n', " ");
    let tail = tail.trim();
    if !tail.is_empty() {
        reason.push_str("; stderr: ");
        reason.push_str(tail);
    }
    bounded_text(&reason, MAX_CLOSED_REASON_CHARS)
}

struct Running {
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
    reader: Mutex<Option<JoinHandle<()>>>,
    stderr: Mutex<Option<JoinHandle<()>>>,
}

impl Running {
    fn has_exited(&self) -> bool {
        let mut guard = lock(&self.child);
        match guard.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(_) => true,
            },
            None => true,
        }
    }
}

fn close_stdin(running: &Running) {
    match running.stdin.try_lock() {
        Ok(mut guard) => {
            let _ = guard.take();
        }
        Err(std::sync::TryLockError::Poisoned(poisoned)) => {
            let _ = poisoned.into_inner().take();
        }
        Err(std::sync::TryLockError::WouldBlock) => {}
    }
}

fn wait_child_exit(running: &Running, bound: Duration) -> bool {
    let deadline = Instant::now() + bound;
    loop {
        {
            let mut guard = lock(&running.child);
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(_)) => {
                        *guard = None;
                        return true;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        *guard = None;
                        return true;
                    }
                },
                None => return true,
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(SHUTDOWN_POLL);
    }
}

fn take_handle(slot: &Mutex<Option<JoinHandle<()>>>) -> Option<JoinHandle<()>> {
    lock(slot).take()
}

fn join_bounded(handle: Option<JoinHandle<()>>, bound: Duration) {
    let Some(handle) = handle else {
        return;
    };
    let deadline = Instant::now() + bound;
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            // Dropping the handle detaches the thread; pipes are closed so it
            // will exit quickly rather than keeping shutdown blocked forever.
            return;
        }
        thread::sleep(SHUTDOWN_POLL);
    }
    let _ = handle.join();
}

fn shutdown_running(running: &Running) {
    close_stdin(running);
    if !wait_child_exit(running, SHUTDOWN_GRACE) {
        {
            let mut guard = lock(&running.child);
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
            }
        }
        if !wait_child_exit(running, SHUTDOWN_GRACE) {
            let mut guard = lock(&running.child);
            let _ = guard.take();
        }
    }
    join_bounded(take_handle(&running.reader), SHUTDOWN_JOIN_BOUND);
    join_bounded(take_handle(&running.stderr), SHUTDOWN_JOIN_BOUND);
}

pub(crate) struct PiProcessTransport {
    config: PiLaunchConfig,
    state: Mutex<Option<Arc<Running>>>,
    events: Arc<EventQueue>,
    closed: Arc<AtomicBool>,
    ids: RequestIdCounter,
}

impl PiProcessTransport {
    pub(crate) fn new(config: PiLaunchConfig) -> Self {
        Self {
            config,
            state: Mutex::new(None),
            events: Arc::new(EventQueue::new()),
            closed: Arc::new(AtomicBool::new(false)),
            ids: RequestIdCounter::new(),
        }
    }

    fn ensure_started(&self) -> Result<Arc<Running>, String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("pi transport is closed".to_string());
        }
        let mut state = lock(&self.state);
        if let Some(running) = state.as_ref() {
            if running.has_exited() {
                self.closed.store(true, Ordering::SeqCst);
                return Err("pi transport is closed".to_string());
            }
            return Ok(Arc::clone(running));
        }

        let data_dir = plain_path(&self.config.data_dir);
        for dir in [
            data_dir.join("anvi").join("pi").join("sessions"),
            data_dir.join("anvi").join("pi").join("tmp"),
            data_dir
                .join("anvi")
                .join("workspaces")
                .join("workspace-default")
                .join("files"),
        ] {
            fs::create_dir_all(&dir).map_err(|error| {
                format!(
                    "cannot prepare Pi runtime directory {}: {}",
                    dir.display(),
                    io_error_text(&error)
                )
            })?;
        }
        install_host_extension(&data_dir)?;
        let mut command = build_command(&self.config)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("cannot start bundled Pi: {}", io_error_text(&error)))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let (Some(stdin), Some(stdout), Some(stderr_pipe)) = (stdin, stdout, stderr_pipe) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("bundled Pi did not expose stdio pipes".to_string());
        };

        let stderr_state: StderrShared = Arc::new((
            Mutex::new(StderrTail {
                tail: Vec::new(),
                done: false,
            }),
            Condvar::new(),
        ));
        let stderr_handle = {
            let state = Arc::clone(&stderr_state);
            match thread::Builder::new()
                .name("anvi-pi-rpc-stderr".to_string())
                .spawn(move || drain_stderr(stderr_pipe, state))
            {
                Ok(handle) => handle,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "cannot start Pi stderr drain: {}",
                        io_error_text(&error)
                    ));
                }
            }
        };

        let reader_handle = {
            let queue = Arc::clone(&self.events);
            let closed = Arc::clone(&self.closed);
            let reader_stderr = Arc::clone(&stderr_state);
            let token = self.config.bridge_token.clone();
            match thread::Builder::new()
                .name("anvi-pi-rpc-reader".to_string())
                .spawn(move || {
                    let reader = BufReader::new(stdout);
                    read_framed_records(reader, |event| match event {
                        PiTransportEvent::Record(value) => {
                            queue.push(PiTransportEvent::Record(value));
                        }
                        PiTransportEvent::Closed(base) => {
                            closed.store(true, Ordering::SeqCst);
                            let reason = finalize_closed_reason(&base, &reader_stderr, &token);
                            queue.push(PiTransportEvent::Closed(reason));
                        }
                    });
                    closed.store(true, Ordering::SeqCst);
                })
            {
                Ok(handle) => handle,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    join_bounded(Some(stderr_handle), SHUTDOWN_JOIN_BOUND);
                    return Err(format!(
                        "cannot start Pi stdout reader: {}",
                        io_error_text(&error)
                    ));
                }
            }
        };

        let running = Arc::new(Running {
            stdin: Mutex::new(Some(stdin)),
            child: Mutex::new(Some(child)),
            reader: Mutex::new(Some(reader_handle)),
            stderr: Mutex::new(Some(stderr_handle)),
        });
        *state = Some(Arc::clone(&running));
        Ok(running)
    }

    fn existing_running(&self) -> Result<Arc<Running>, String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("pi transport is closed".to_string());
        }
        let state = lock(&self.state);
        let Some(running) = state.as_ref() else {
            return Err("pi transport is not started".to_string());
        };
        if running.has_exited() {
            self.closed.store(true, Ordering::SeqCst);
            return Err("pi transport is closed".to_string());
        }
        Ok(Arc::clone(running))
    }

    fn write_command(&self, running: &Running, value: &Value) -> Result<(), String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("pi transport is closed".to_string());
        }
        let mut stdin_guard = lock(&running.stdin);
        let Some(stdin) = stdin_guard.as_mut() else {
            return Err("pi transport is closed".to_string());
        };
        match write_json_line(stdin, value) {
            Ok(()) => Ok(()),
            Err(error) => {
                // A failed pipe write means the child is unusable; fail closed
                // so callers do not keep sending into a dead process.
                self.closed.store(true, Ordering::SeqCst);
                Err(bounded_text(&error, MAX_ERROR_CHARS))
            }
        }
    }

    fn shutdown_inner(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let running = {
            let mut state = lock(&self.state);
            state.take()
        };
        if let Some(running) = running {
            shutdown_running(&running);
        }
    }
}

impl PiTransport for PiProcessTransport {
    fn prompt(&self, message: &str, images: &[Value]) -> Result<(), String> {
        let running = self.ensure_started()?;
        let id = self.ids.next_id()?;
        let command = build_value_command(&id, "prompt", Some(message), images);
        self.write_command(&running, &command)
    }

    fn steer(&self, message: &str, images: &[Value]) -> Result<(), String> {
        let running = self.existing_running()?;
        let id = self.ids.next_id()?;
        let command = build_value_command(&id, "steer", Some(message), images);
        self.write_command(&running, &command)
    }

    fn abort(&self) -> Result<(), String> {
        let running = self.existing_running()?;
        let id = self.ids.next_id()?;
        let command = build_value_command(&id, "abort", None, &[]);
        self.write_command(&running, &command)
    }

    fn respond_ui(&self, response: Value) -> Result<(), String> {
        if !response.is_object() {
            return Err("pi rpc ui response must be a JSON object".to_string());
        }
        let running = self.existing_running()?;
        self.write_command(&running, &response)
    }

    fn recv_timeout(&self, timeout: Duration) -> Option<PiTransportEvent> {
        self.events.recv_timeout(timeout)
    }

    fn is_closed(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return true;
        }
        let running = {
            let state = lock(&self.state);
            state.as_ref().map(Arc::clone)
        };
        if let Some(running) = running {
            if running.has_exited() {
                self.closed.store(true, Ordering::SeqCst);
                return true;
            }
        }
        false
    }

    fn shutdown(&self) {
        self.shutdown_inner();
    }
}

impl Drop for PiProcessTransport {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    fn test_dir(name: &str) -> PathBuf {
        let unique = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "anvil-pi-transport-{name}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp test dir");
        dir
    }

    fn fixture_bundle(root: &Path, data_dir: &Path) -> BundledPi {
        BundledPi {
            root: root.to_path_buf(),
            node: root.join("node"),
            cli: root.join("cli.js"),
            pi_ai: root.join("pi-ai"),
            subagent_source: root.join("subagent"),
            package_dir: root.join("pi"),
            subagents: root.join("pi-subagents"),
            subagents_entry: root.join("pi-subagents").join("index.js"),
            subagents_license_file: root.join("pi-subagents").join("LICENSE"),
            pi_license: "MIT".into(),
            subagents_version: "0.91.0".into(),
            subagents_license: "MIT".into(),
            agent_dir: data_dir.to_path_buf(),
            skill_root: data_dir.join("skill"),
            node_version: "24.16.0".into(),
            pi_version: "1.11.0".into(),
            target: "win-x64".into(),
        }
    }

    fn extension_values(args: &[String]) -> Vec<String> {
        args.windows(2)
            .filter(|pair| pair[0] == "--extension")
            .map(|pair| pair[1].clone())
            .collect()
    }

    #[test]
    fn launch_command_uses_full_pi_rpc_capabilities_and_anvi_session() {
        let dir = test_dir("launch");
        let data_dir = dir.join("data");
        let extensions_dir = data_dir.join("extensions");
        fs::create_dir_all(extensions_dir.join("subagent")).expect("legacy extension dir");
        fs::write(extensions_dir.join("subagent").join("index.ts"), "// legacy")
            .expect("legacy extension file");
        fs::create_dir_all(extensions_dir.join("custom-ext")).expect("custom extension dir");
        fs::write(extensions_dir.join("custom-ext").join("index.ts"), "// custom")
            .expect("custom extension file");
        fs::create_dir_all(extensions_dir.join("anvil-shell")).expect("shell extension dir");
        fs::write(extensions_dir.join("anvil-shell").join("index.ts"), "// shell")
            .expect("shell extension file");
        fs::write(extensions_dir.join("standalone.ts"), "// standalone")
            .expect("standalone extension file");
        fs::create_dir_all(data_dir.join("configured")).expect("configured extension dir");
        fs::write(data_dir.join("configured").join("settings-ext.ts"), "// settings")
            .expect("settings extension file");
        fs::write(data_dir.join("configured").join("excluded.ts"), "// excluded")
            .expect("excluded extension file");
        let settings = json!({
            "extensions": [
                "configured/settings-ext.ts",
                "+configured/settings-ext.ts",
                "-configured/excluded.ts",
                "!extensions/subagent/index.ts"
            ]
        });
        fs::write(
            data_dir.join("settings.json"),
            serde_json::to_vec(&settings).expect("settings json"),
        )
        .expect("settings file");

        let bundle_root = dir.join("bundle");
        fs::create_dir_all(bundle_root.join("pi")).expect("package dir");
        fs::create_dir_all(bundle_root.join("pi-subagents")).expect("subagents dir");
        let subagents_entry = bundle_root.join("pi-subagents").join("index.js");
        fs::write(&subagents_entry, "// pi-subagents").expect("subagents entry");

        let bundle = Arc::new(fixture_bundle(&bundle_root, &data_dir));
        let config = PiLaunchConfig {
            bundle: Arc::clone(&bundle),
            data_dir: data_dir.clone(),
            bridge_url: "http://127.0.0.1:43123/tool".into(),
            bridge_token: "test-bridge-token".into(),
        };
        let host_extension = install_host_extension(&data_dir).expect("install extension");
        let command = build_command(&config).expect("build command");

        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let has_pair = |flag: &str, value: &str| {
            args.windows(2)
                .any(|pair| pair[0] == flag && pair[1] == value)
        };
        assert!(has_pair("--mode", "rpc"), "{args:?}");
        assert!(has_pair("--session-id", "anvi-main"), "{args:?}");
        let expected_session_dir = data_dir
            .join("anvi")
            .join("pi")
            .join("sessions")
            .to_string_lossy()
            .into_owned();
        assert!(has_pair("--session-dir", &expected_session_dir), "{args:?}");
        assert!(args.iter().any(|arg| arg == "--no-approve"), "{args:?}");
        assert!(has_pair("--exclude-tools", "ask_question"), "{args:?}");
        assert!(has_pair("--append-system-prompt", ANVI_PERSONA), "{args:?}");
        assert!(args.iter().any(|arg| arg == "--no-extensions"), "{args:?}");

        let extensions = extension_values(&args);
        let extension_text = |path: &Path| path.to_string_lossy().into_owned();
        for builtin in [
            "builtin:mcp",
            "builtin:llama.cpp",
            "builtin:codemode",
            "builtin:tool-search",
        ] {
            assert!(has_pair("--extension", builtin), "missing {builtin}: {args:?}");
        }
        for expected in [
            extension_text(&subagents_entry),
            extension_text(&host_extension),
            extension_text(&extensions_dir.join("custom-ext")),
            extension_text(&extensions_dir.join("anvil-shell")),
            extension_text(&extensions_dir.join("standalone.ts")),
            extension_text(&data_dir.join("configured").join("settings-ext.ts")),
        ] {
            assert!(
                has_pair("--extension", &expected),
                "missing extension {expected}: {args:?}"
            );
        }
        let legacy_path = extension_text(&extensions_dir.join("subagent"));
        let legacy_entry = extension_text(&extensions_dir.join("subagent").join("index.ts"));
        for extension in &extensions {
            let lower = extension.to_ascii_lowercase();
            assert_ne!(extension, &legacy_path, "{args:?}");
            assert_ne!(extension, &legacy_entry, "{args:?}");
            assert!(
                !lower.contains("extensions/subagent")
                    && !lower.contains("extensions\\subagent"),
                "legacy subagent extension must not be passed: {extension}"
            );
        }
        assert!(
            !extensions
                .iter()
                .any(|extension| extension.contains("excluded.ts")),
            "excluded settings extension must not be passed: {extensions:?}"
        );
        let mut unique = HashSet::new();
        for extension in &extensions {
            assert!(
                unique.insert(extension.to_ascii_lowercase()),
                "duplicate --extension value {extension}: {args:?}"
            );
        }
        assert_eq!(
            args.iter().filter(|arg| arg.as_str() == "--extension").count(),
            extensions.len(),
            "every extension value follows an --extension flag: {args:?}"
        );
        for forbidden in [
            "--no-tools",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            "--no-mcp",
            "--no-session",
            "--system-prompt",
            "--offline",
        ] {
            assert!(
                !args.iter().any(|arg| arg == forbidden),
                "forbidden flag {forbidden} in {args:?}"
            );
        }
        assert!(
            !args
                .iter()
                .any(|arg| arg.contains("tool_calls") || arg.contains("JSON envelope")),
            "legacy JSON envelope text must not be passed: {args:?}"
        );
        assert!(
            extensions_dir.join("subagent").join("index.ts").is_file(),
            "legacy extension files must not be deleted"
        );
        assert!(ANVI_PERSONA.chars().count() <= 700);
        assert!(ANVI_PERSONA.contains("Anvi"));
        assert!(ANVI_PERSONA.contains("anvil_*"));

        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect();
        let env_value = |key: &str| {
            envs.iter()
                .rev()
                .find(|(name, _)| name == key)
                .and_then(|(_, value)| value.clone())
        };
        let expected_data_dir = data_dir.to_string_lossy().into_owned();
        let expected_package_dir = bundle.package_dir.to_string_lossy().into_owned();
        let expected_temp_root = data_dir
            .join("anvi")
            .join("pi")
            .join("tmp")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            env_value("PI_CODING_AGENT_DIR").as_deref(),
            Some(expected_data_dir.as_str())
        );
        assert_eq!(
            env_value("PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT").as_deref(),
            Some(expected_package_dir.as_str())
        );
        assert_eq!(
            env_value("PI_PACKAGE_DIR").as_deref(),
            Some(expected_package_dir.as_str())
        );
        assert_eq!(
            env_value("PI_SUBAGENTS_TEMP_ROOT").as_deref(),
            Some(expected_temp_root.as_str())
        );
        assert_eq!(
            env_value("ANVIL_HOST_BRIDGE_URL").as_deref(),
            Some(config.bridge_url.as_str())
        );
        assert_eq!(
            env_value("ANVIL_HOST_BRIDGE_TOKEN").as_deref(),
            Some(config.bridge_token.as_str())
        );
        let expected_workspace = data_dir
            .join("anvi")
            .join("workspaces")
            .join("workspace-default")
            .join("files");
        assert_eq!(command.get_current_dir(), Some(expected_workspace.as_path()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_only_data_dir_without_settings_starts_without_conflict() {
        let dir = test_dir("legacy-only");
        let data_dir = dir.join("data");
        let legacy_dir = data_dir.join("extensions").join("subagent");
        fs::create_dir_all(&legacy_dir).expect("legacy dir");
        let legacy_file = legacy_dir.join("index.ts");
        fs::write(&legacy_file, "// legacy subagent").expect("legacy file");

        let bundle_root = dir.join("bundle");
        fs::create_dir_all(bundle_root.join("pi")).expect("package dir");
        fs::create_dir_all(bundle_root.join("pi-subagents")).expect("subagents dir");
        let subagents_entry = bundle_root.join("pi-subagents").join("index.js");
        fs::write(&subagents_entry, "// pi-subagents").expect("subagents entry");
        let bundle = Arc::new(fixture_bundle(&bundle_root, &data_dir));
        let config = PiLaunchConfig {
            bundle,
            data_dir: data_dir.clone(),
            bridge_url: "http://127.0.0.1:43123/tool".into(),
            bridge_token: "test-bridge-token".into(),
        };
        let host_extension = install_host_extension(&data_dir).expect("install extension");
        let command = build_command(&config).expect("legacy-only launch builds");
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|arg| arg == "--no-extensions"), "{args:?}");
        let extensions: Vec<String> = extension_values(&args)
            .into_iter()
            .map(|value| value.to_ascii_lowercase())
            .collect();
        assert!(
            !extensions.iter().any(|extension| extension.contains("subagent")
                && !extension.ends_with("pi-subagents\\index.js")
                && !extension.ends_with("pi-subagents/index.js")),
            "legacy subagent must not load: {extensions:?}"
        );
        assert!(
            args.windows(2).any(|pair| {
                pair[0] == "--extension"
                    && pair[1] == host_extension.to_string_lossy()
            }),
            "{args:?}"
        );
        assert!(fs::read_to_string(&legacy_file).expect("legacy intact").contains("legacy"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_settings_json_is_ignored_without_failing_launch() {
        let dir = test_dir("malformed-settings");
        let data_dir = dir.join("data");
        fs::create_dir_all(data_dir.join("extensions").join("custom-ext")).expect("ext dir");
        fs::write(
            data_dir.join("extensions").join("custom-ext").join("index.js"),
            "// custom",
        )
        .expect("extension file");
        fs::write(data_dir.join("settings.json"), "{not json").expect("malformed settings");

        let bundle_root = dir.join("bundle");
        fs::create_dir_all(bundle_root.join("pi")).expect("package dir");
        fs::create_dir_all(bundle_root.join("pi-subagents")).expect("subagents dir");
        fs::write(bundle_root.join("pi-subagents").join("index.js"), "// subagents")
            .expect("subagents entry");
        let bundle = Arc::new(fixture_bundle(&bundle_root, &data_dir));
        let config = PiLaunchConfig {
            bundle,
            data_dir: data_dir.clone(),
            bridge_url: "http://127.0.0.1:43123/tool".into(),
            bridge_token: "test-bridge-token".into(),
        };
        install_host_extension(&data_dir).expect("install extension");
        let command = build_command(&config).expect("malformed settings must not fail launch");
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let extensions = extension_values(&args);
        for builtin in [
            "builtin:mcp",
            "builtin:llama.cpp",
            "builtin:codemode",
            "builtin:tool-search",
        ] {
            assert!(extensions.iter().any(|value| value == builtin), "{args:?}");
        }
        assert!(
            extensions
                .iter()
                .any(|value| value.ends_with("custom-ext")),
            "{args:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_builtin_settings_and_retired_extension_names_are_respected() {
        let dir = test_dir("disabled-retired");
        let data_dir = dir.join("data");
        let extensions_dir = data_dir.join("extensions");
        fs::create_dir_all(extensions_dir.join("SUBAGENT")).expect("legacy dir");
        fs::write(extensions_dir.join("SUBAGENT").join("index.ts"), "// legacy")
            .expect("legacy file");
        fs::create_dir_all(extensions_dir.join("anvil-background")).expect("retired dir");
        fs::write(extensions_dir.join("anvil-background").join("index.ts"), "// retired")
            .expect("retired file");
        fs::create_dir_all(extensions_dir.join("anvil-host")).expect("legacy host dir");
        fs::write(extensions_dir.join("anvil-host").join("index.ts"), "// host")
            .expect("legacy host file");
        fs::write(extensions_dir.join("SubAgent.ts"), "// legacy file")
            .expect("legacy file");
        fs::write(extensions_dir.join(".hidden.ts"), "// hidden").expect("hidden file");
        fs::create_dir_all(extensions_dir.join("manifest-ext")).expect("manifest dir");
        fs::write(
            extensions_dir.join("manifest-ext").join("package.json"),
            serde_json::to_vec(&json!({"pi": {"extensions": ["./entry.js"]}}))
                .expect("manifest json"),
        )
        .expect("manifest file");
        fs::write(extensions_dir.join("manifest-ext").join("entry.js"), "// manifest")
            .expect("manifest entry");
        fs::write(
            data_dir.join("settings.json"),
            serde_json::to_vec(&json!({"extensions": ["-builtin:tool-search"]}))
                .expect("settings json"),
        )
        .expect("settings file");

        let bundle_root = dir.join("bundle");
        fs::create_dir_all(bundle_root.join("pi")).expect("package dir");
        fs::create_dir_all(bundle_root.join("pi-subagents")).expect("subagents dir");
        fs::write(bundle_root.join("pi-subagents").join("index.js"), "// subagents")
            .expect("subagents entry");
        let bundle = Arc::new(fixture_bundle(&bundle_root, &data_dir));
        let config = PiLaunchConfig {
            bundle,
            data_dir: data_dir.clone(),
            bridge_url: "http://127.0.0.1:43123/tool".into(),
            bridge_token: "test-bridge-token".into(),
        };
        install_host_extension(&data_dir).expect("install extension");
        let command = build_command(&config).expect("build command");
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let extensions = extension_values(&args);
        assert!(!extensions.iter().any(|value| value == "builtin:tool-search"));
        assert!(
            extensions
                .iter()
                .any(|value| value.ends_with("manifest-ext")),
            "{args:?}"
        );
        let legacy_host = extensions_dir
            .join("anvil-host")
            .to_string_lossy()
            .into_owned();
        for extension in &extensions {
            let lower = extension.to_ascii_lowercase();
            assert!(!lower.contains("subagent.ts"), "{extension}");
            assert!(!lower.contains("hidden.ts"), "{extension}");
            assert!(!lower.contains("anvil-background"), "{extension}");
            assert_ne!(extension, &legacy_host, "{extension}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_host_extension_writes_asset_inside_anvi_dir_and_is_idempotent() {
        let dir = test_dir("install");
        let data_dir = dir.join("data");
        fs::create_dir_all(&data_dir).expect("data dir");
        let expected = data_dir
            .join("anvi")
            .join("extensions")
            .join("anvil-host")
            .join("index.js");

        let first = install_host_extension(&data_dir).expect("first install");
        assert_eq!(first, expected);
        let content = fs::read_to_string(&expected).expect("installed asset");
        assert_eq!(
            content,
            include_str!("../../assets/anvil-host/index.js"),
            "installed extension must equal the compiled asset"
        );
        let host_entries: Vec<String> = fs::read_dir(expected.parent().expect("host dir"))
            .expect("host dir list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            host_entries,
            vec!["index.js".to_string()],
            "atomic install leaves no temp files"
        );

        let second = install_host_extension(&data_dir).expect("second install");
        assert_eq!(second, first);
        assert_eq!(fs::read_to_string(&expected).expect("asset after second"), content);

        let top_entries: Vec<String> = fs::read_dir(&data_dir)
            .expect("data dir list")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(top_entries, vec!["anvi".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn install_host_extension_refuses_symlink_components_and_target() {
        use std::os::unix::fs::symlink;

        let dir = test_dir("symlink");
        let data_dir = dir.join("data");
        let extensions_dir = data_dir.join("anvi").join("extensions");
        fs::create_dir_all(&extensions_dir).expect("extensions dir");
        let outside = dir.join("outside");
        fs::create_dir_all(&outside).expect("outside dir");
        symlink(&outside, extensions_dir.join("anvil-host")).expect("component symlink");
        let error = install_host_extension(&data_dir).expect_err("symlink component refused");
        assert!(error.contains("symlink"), "{error}");
        assert!(!outside.join("index.js").exists());

        fs::remove_file(extensions_dir.join("anvil-host")).expect("remove symlink");
        let host_dir = extensions_dir.join("anvil-host");
        fs::create_dir_all(&host_dir).expect("host dir");
        let outside_target = dir.join("outside-target.js");
        fs::write(&outside_target, "do-not-overwrite").expect("outside target");
        symlink(&outside_target, host_dir.join("index.js")).expect("target symlink");
        let error = install_host_extension(&data_dir).expect_err("symlink target refused");
        assert!(error.contains("symlink"), "{error}");
        assert_eq!(
            fs::read_to_string(&outside_target).expect("outside unchanged"),
            "do-not-overwrite"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rpc_framing_splits_only_on_lf_and_ignores_malformed_lines() {
        let first = "{\"type\":\"message\",\"text\":\"line\u{2028}sep\u{2029}end\"}";
        let mut bytes = Vec::new();
        bytes.extend_from_slice(first.as_bytes());
        bytes.push(b'\n');
        bytes.extend_from_slice(b"{not valid json\n");
        bytes.push(b'\n');
        bytes.extend_from_slice(b"\"second\"\r\n");

        let mut events = Vec::new();
        read_framed_records(Cursor::new(bytes), |event| events.push(event));

        let records: Vec<&Value> = events
            .iter()
            .filter_map(|event| match event {
                PiTransportEvent::Record(value) => Some(value),
                PiTransportEvent::Closed(_) => None,
            })
            .collect();
        assert_eq!(records.len(), 2, "malformed and empty lines are ignored");
        assert_eq!(
            records[0].get("text").and_then(Value::as_str),
            Some("line\u{2028}sep\u{2029}end"),
            "U+2028/U+2029 must not split the record"
        );
        assert_eq!(records[1], &json!("second"), "CRLF line ending is stripped");

        let closed: Vec<&String> = events
            .iter()
            .filter_map(|event| match event {
                PiTransportEvent::Closed(reason) => Some(reason),
                PiTransportEvent::Record(_) => None,
            })
            .collect();
        assert_eq!(closed.len(), 1, "exactly one Closed event on EOF");
        assert!(!closed[0].is_empty());
        assert!(closed[0].chars().count() <= MAX_CLOSED_REASON_CHARS);
    }

    #[test]
    fn command_writer_emits_single_lf_terminated_json_line() {
        let ids = RequestIdCounter::new();
        let id1 = ids.next_id().expect("id1");
        let id2 = ids.next_id().expect("id2");
        assert_eq!(id1, "req-1");
        assert_eq!(id2, "req-2");
        assert_ne!(id1, id2);

        let mut out = Vec::new();
        let prompt = build_value_command(&id1, "prompt", Some("hello\nworld"), &[]);
        write_json_line(&mut out, &prompt).expect("write prompt");
        assert_eq!(out.iter().filter(|byte| **byte == b'\n').count(), 1);
        assert_eq!(out.last(), Some(&b'\n'));
        let parsed: Value = serde_json::from_slice(&out[..out.len() - 1]).expect("parse prompt");
        assert_eq!(parsed.get("id").and_then(Value::as_str), Some("req-1"));
        assert_eq!(parsed.get("type").and_then(Value::as_str), Some("prompt"));
        assert_eq!(
            parsed.get("message").and_then(Value::as_str),
            Some("hello\nworld")
        );
        assert!(parsed.get("images").is_none());

        let images = vec![json!({"type": "image", "data": "abc", "mimeType": "image/png"})];
        let mut out2 = Vec::new();
        let steer = build_value_command(&id2, "steer", Some("again"), &images);
        write_json_line(&mut out2, &steer).expect("write steer");
        assert_eq!(out2.iter().filter(|byte| **byte == b'\n').count(), 1);
        assert_eq!(out2.last(), Some(&b'\n'));
        let parsed2: Value = serde_json::from_slice(&out2[..out2.len() - 1]).expect("parse steer");
        assert_eq!(parsed2.get("type").and_then(Value::as_str), Some("steer"));
        assert_eq!(parsed2.get("images"), Some(&Value::Array(images)));

        let id3 = ids.next_id().expect("id3");
        assert_eq!(id3, "req-3");
        let abort = build_value_command(&id3, "abort", None, &[]);
        let mut out3 = Vec::new();
        write_json_line(&mut out3, &abort).expect("write abort");
        assert_eq!(out3.iter().filter(|byte| **byte == b'\n').count(), 1);
        let parsed3: Value = serde_json::from_slice(&out3[..out3.len() - 1]).expect("parse abort");
        assert_eq!(parsed3.get("type").and_then(Value::as_str), Some("abort"));
        assert!(parsed3.get("message").is_none());
        assert!(parsed3.get("images").is_none());
    }

    #[test]
    fn unstarted_transport_shutdown_is_idempotent_and_missing_bridge_env_fails_closed() {
        let dir = test_dir("unstarted");
        let data_dir = dir.join("data");
        let bundle = Arc::new(fixture_bundle(&dir.join("bundle"), &data_dir));
        let transport = PiProcessTransport::new(PiLaunchConfig {
            bundle: Arc::clone(&bundle),
            data_dir: data_dir.clone(),
            bridge_url: "http://127.0.0.1:9/tool".into(),
            bridge_token: "token".into(),
        });
        assert!(!transport.is_closed());
        assert!(
            !data_dir.join("anvi").exists(),
            "new must not create directories or spawn a process"
        );
        assert!(transport.steer("hi", &[]).is_err());
        assert!(transport.abort().is_err());
        assert!(transport
            .respond_ui(json!({"type": "extension_ui_response", "id": "1", "cancelled": true}))
            .is_err());

        transport.shutdown();
        transport.shutdown();
        assert!(transport.is_closed());
        assert!(
            !data_dir.join("anvi").exists(),
            "shutdown of an unstarted transport must not spawn a process"
        );
        let error = transport.prompt("hi", &[]).expect_err("closed transport fails");
        assert!(!error.is_empty());
        assert!(error.chars().count() <= MAX_ERROR_CHARS);

        let missing_bridge = PiProcessTransport::new(PiLaunchConfig {
            bundle: Arc::clone(&bundle),
            data_dir: dir.join("missing-bridge-data"),
            bridge_url: String::new(),
            bridge_token: String::new(),
        });
        let error = missing_bridge
            .prompt("hi", &[])
            .expect_err("missing bridge env fails closed");
        assert!(error.contains("bridge"), "{error}");
        assert!(error.chars().count() <= MAX_ERROR_CHARS);
        missing_bridge.shutdown();

        let missing_entry_data = dir.join("missing-entry-data");
        let missing_bundle = Arc::new(fixture_bundle(
            &dir.join("missing-bundle"),
            &missing_entry_data,
        ));
        let missing_entry = PiProcessTransport::new(PiLaunchConfig {
            bundle: missing_bundle,
            data_dir: missing_entry_data,
            bridge_url: "http://127.0.0.1:9/tool".into(),
            bridge_token: "token".into(),
        });
        let error = missing_entry
            .prompt("hi", &[])
            .expect_err("missing pi-subagents entry fails closed");
        assert!(error.contains("pi-subagents"), "{error}");
        assert!(error.chars().count() <= MAX_ERROR_CHARS);
        missing_entry.shutdown();

        let _ = fs::remove_dir_all(&dir);
    }
}
