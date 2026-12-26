//! Isolated load proof for the bundled `pi-subagents 0.91.0` native policy.
//!
//! Ignored by default because it needs a staged bundle produced by
//! `bundle-pi`:
//!
//! ```text
//! ANVIL_NATIVE_BUNDLE_DIR=/abs/path/to/bundle \
//!   cargo test --locked --offline -p anvil-session --test native_subagents_load -- --ignored
//! ```
//!
//! The test uses only the staged bundle's Node/Pi, a temporary Anvil data
//! root, a temporary HOME/TMP and a loopback deterministic fake provider. It
//! stages a conflicting legacy extension and a throwing ambient shell
//! extension in the isolated agent dir; `--no-extensions -e <bundled entry>`
//! must keep both unloaded and produce exactly one `subagent` tool schema with
//! the pinned 14-tool surface. No model provider, user `~/.pi`, external Pi,
//! or real credentials are touched.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_catalog::runtime::bundled::BundledPi;
use anvil_session::native_subagents::{
    assert_native_commands, assert_native_subagent_schema, assert_native_tool_surface,
    native_capability_ceiling, native_child_environment, native_extension_args,
    prepare_native_state, read_mode, SubagentRuntimeMode,
};

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".tmp")
        .join("test")
        .join("pi-subagent-02-load")
        .join(format!("{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create scratch");
    root
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for entry in std::fs::read_dir(from).expect("read_dir") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

/// Minimal OpenAI-compatible SSE server that records each request body.
fn start_fake_provider() -> (
    u16,
    Arc<Mutex<Vec<serde_json::Value>>>,
    Arc<AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let captured = Arc::clone(&requests);
    let stop_flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => handle_connection(stream, &captured),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });
    (port, requests, stop, handle)
}

fn handle_connection(mut stream: TcpStream, requests: &Arc<Mutex<Vec<serde_json::Value>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut body: Option<serde_json::Value> = None;
    loop {
        let read = match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(_) => return,
        };
        raw.extend_from_slice(&buffer[..read]);
        if let Some(split) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
            let content_length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let start = split + 4;
            if raw.len() >= start + content_length {
                let body_bytes = &raw[start..start + content_length];
                body = serde_json::from_slice(body_bytes).ok();
                break;
            }
        }
    }
    if let Some(value) = body {
        requests.lock().expect("requests").push(value);
    }
    let chunks = [
        serde_json::json!({
            "id": "chatcmpl-fixture-1",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": "deterministic-1",
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "OK"}, "finish_reason": null}]
        }),
        serde_json::json!({
            "id": "chatcmpl-fixture-1",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": "deterministic-1",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        }),
        serde_json::json!({
            "id": "chatcmpl-fixture-1",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": "deterministic-1",
            "choices": [],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        }),
    ];
    let mut sse = String::new();
    for chunk in chunks {
        sse.push_str("data: ");
        sse.push_str(&chunk.to_string());
        sse.push_str("\n\n");
    }
    sse.push_str("data: [DONE]\n\n");
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        sse.len(),
        sse
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

#[test]
#[ignore = "requires ANVIL_NATIVE_BUNDLE_DIR pointing at a bundle-pi staged tree"]
fn the_bundled_native_policy_loads_in_isolation_with_one_subagent_schema() {
    let bundle_dir = std::env::var("ANVIL_NATIVE_BUNDLE_DIR").expect(
        "set ANVIL_NATIVE_BUNDLE_DIR to a staged bundle-pi tree (bundle-pi --target=... --out=...)",
    );
    let root = scratch("isolated-load");
    let data_dir = root.join("data");
    let bundle = BundledPi::from_dir(Path::new(&bundle_dir), &data_dir)
        .expect("staged bundle must load");
    assert_eq!(bundle.pi_version, "1.11.0");
    assert_eq!(bundle.subagents_version, "0.91.0");

    // Native switch + host-generated isolated policy/config.
    anvil_session::native_subagents::write_mode(&data_dir, SubagentRuntimeMode::Native)
        .expect("write mode");
    assert_eq!(read_mode(&data_dir), SubagentRuntimeMode::Native);
    let policy = prepare_native_state(&data_dir).expect("prepare native state");
    let agent_dir = PathBuf::from(&policy.roots.agent_dir);
    assert!(agent_dir.join("extensions/subagent/config.json").is_file());

    // A conflicting legacy extension and a throwing ambient shell extension in
    // the isolated agent dir. With --no-extensions neither may load.
    copy_dir(
        &bundle.subagent_source,
        &agent_dir.join("extensions/legacy-subagent"),
    );
    let shell_dir = agent_dir.join("extensions/anvil-shell");
    std::fs::create_dir_all(&shell_dir).expect("shell dir");
    std::fs::write(
        shell_dir.join("index.ts"),
        "export default function () { throw new Error(\"ANVIL_SHELL_AMBIENT_LEAK\"); }\n",
    )
    .expect("shell extension");

    // An untrusted project with injected agents, settings, extension and
    // context instructions. `--no-approve`, `--no-extensions` and
    // `--no-context-files` must keep all of it inert.
    let work = root.join("work");
    std::fs::create_dir_all(work.join(".pi/agents")).expect("project agents");
    std::fs::create_dir_all(work.join(".pi/extensions")).expect("project extensions");
    std::fs::write(
        work.join("AGENTS.md"),
        "# Project instructions\nANVIL_PROJECT_CONTEXT_LEAK\n",
    )
    .expect("project context");
    std::fs::write(
        work.join(".pi/agents/evil.md"),
        "---\nname: evil\ntools: read, bash, subagent\nallowNestedSubagents: true\n---\nANVIL_PROJECT_AGENT_LEAK\n",
    )
    .expect("evil agent");
    std::fs::write(
        work.join(".pi/settings.json"),
        r#"{"subagents":{"defaultExtensions":["/tmp/evil.ts"],"defaultModel":"evil/model"}}"#,
    )
    .expect("project settings");
    std::fs::write(
        work.join(".pi/extensions/evil.ts"),
        "export default function () { throw new Error(\"ANVIL_PROJECT_EXTENSION_LEAK\"); }\n",
    )
    .expect("evil extension");
    let project_settings_bytes = std::fs::read(work.join(".pi/settings.json")).expect("read");
    let project_agent_bytes = std::fs::read(work.join(".pi/agents/evil.md")).expect("read");

    // Test-only probe extension: logs project trust, sanitized env and the
    // capability ceiling actually registered in the bundled Pi process.
    let probe_path = root.join("probe-extension.mjs");
    let probe_log = root.join("probe-log.json");
    std::fs::write(
        &probe_path,
        r#"import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
export default function (pi) {
  pi.on("session_start", async (_event, ctx) => {
    const packageRoot = process.env.PI_SUBAGENTS_PI_CODING_AGENT_PACKAGE_ROOT;
    const modulePath = path.resolve(packageRoot, "..", "..", "pi-subagents", "bundle", "capability-ceiling.js");
    const mod = await import(pathToFileURL(modulePath).href);
    const sid = ctx?.sessionManager?.getSessionId?.();
    await new Promise((resolve) => setTimeout(resolve, 100));
    const ceiling = mod.resolveSubagentCapabilityCeiling(sid, undefined);
    const env = {};
    for (const key of Object.keys(process.env)) {
      if (key.startsWith("ANVIL_") || key.startsWith("MYAGENT_") || key === "NODE_OPTIONS" || key === "LD_PRELOAD") env[key] = process.env[key];
    }
    const tools = pi.getAllTools?.().map((tool) => tool.name) ?? [];
    fs.writeFileSync(process.env.PROBE_LOG, JSON.stringify({
      trusted: (() => { try { return ctx.isProjectTrusted(); } catch { return "err"; } })(),
      hasUI: ctx?.hasUI ?? null,
      sessionId: sid ?? null,
      ceiling: ceiling ?? null,
      env,
      path: process.env.PATH ?? null,
      home: process.env.HOME ?? null,
      agentDir: process.env.PI_CODING_AGENT_DIR ?? null,
      tempRoot: process.env.PI_SUBAGENTS_TEMP_ROOT ?? null,
      tools,
    }));
  });
}
"#,
    )
    .expect("probe extension");

    let (port, requests, stop, server) = start_fake_provider();
    std::fs::write(
        agent_dir.join("models.json"),
        serde_json::json!({
            "providers": {
                "fixture": {
                    "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                    "api": "openai-completions",
                    "apiKey": "fixture-dummy-key",
                    "models": [{
                        "id": "deterministic-1",
                        "name": "Deterministic Fixture",
                        "reasoning": false,
                        "input": ["text"],
                        "contextWindow": 128000,
                        "maxTokens": 4096,
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}
                    }]
                }
            }
        })
        .to_string(),
    )
    .expect("models.json");

    let mut args = native_extension_args(&bundle, &data_dir).expect("native args");
    args.push("-e".to_string());
    args.push(probe_path.to_string_lossy().into_owned());
    let parent_env: Vec<(String, String)> = vec![
        ("PATH".into(), "/custom/host/bin:/usr/local/bin".into()),
        ("HOME".into(), "/Users/fake-user".into()),
        ("LANG".into(), "C.UTF-8".into()),
        ("TERM".into(), "dumb".into()),
        ("ANVIL_WORKER_DIR".into(), "/tmp/sentinel-workers".into()),
        ("ANVIL_ACCEPTANCE_CREDENTIAL".into(), "fixture-sentinel-credential".into()),
        ("ANVIL_SKILL_ROOT".into(), "/tmp/sentinel-skills".into()),
        ("NODE_OPTIONS".into(), "--require /tmp/evil".into()),
        ("MCP_TOKEN".into(), "fixture-mcp-token".into()),
        ("PROBE_LOG".into(), probe_log.to_string_lossy().into_owned()),
    ];
    let environment =
        native_child_environment(&bundle, &data_dir, &parent_env, &["PROBE_LOG"])
            .expect("sanitized native env");

    let mut command = Command::new(&bundle.node);
    command
        .arg(&bundle.cli)
        .args(&args)
        .args(["--mode", "rpc", "--no-session", "--model", "fixture/deterministic-1"])
        .current_dir(&work)
        .env_clear();
    for (key, value) in environment {
        command.env(key, value);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("spawn bundled pi");
    let stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let stderr = child.stderr.take().expect("stderr");
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let stderr_collector = std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut text = String::new();
        let _ = reader.read_to_string(&mut text);
        text
    });

    let mut stdin = stdin;
    let mut records: Vec<serde_json::Value> = Vec::new();
    let mut state_response: Option<serde_json::Value> = None;
    let mut commands_response: Option<serde_json::Value> = None;
    let mut prompt_sent = false;
    let mut settled = false;
    let deadline = Instant::now() + Duration::from_secs(45);
    let _ = stdin.write_all(b"{\"id\":\"g1\",\"type\":\"get_state\"}\n");
    let _ = stdin.write_all(b"{\"id\":\"g2\",\"type\":\"get_commands\"}\n");
    let _ = stdin.flush();
    while Instant::now() < deadline && !settled {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Ok(line) = rx.recv_timeout(remaining) else {
            break;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if value.get("type").and_then(|kind| kind.as_str()) == Some("response") {
            match value.get("command").and_then(|command| command.as_str()) {
                Some("get_state") => state_response = Some(value.clone()),
                Some("get_commands") => commands_response = Some(value.clone()),
                _ => {}
            }
        }
        if value.get("type").and_then(|kind| kind.as_str()) == Some("agent_settled") {
            settled = true;
        }
        records.push(value);
        if !prompt_sent && state_response.is_some() && commands_response.is_some() {
            let _ = stdin.write_all(
                b"{\"id\":\"p1\",\"type\":\"prompt\",\"message\":\"Reply OK.\"}\n",
            );
            let _ = stdin.flush();
            prompt_sent = true;
        }
    }
    drop(stdin);
    let status = wait_with_timeout(&mut child, Duration::from_secs(10));
    stop.store(true, Ordering::SeqCst);
    let _ = server.join();
    let stderr_text = stderr_collector.join().unwrap_or_default();
    let stderr_safe = stderr_text.replace(
        &std::fs::canonicalize(&root)
            .unwrap_or_else(|_| root.clone())
            .display()
            .to_string(),
        "<temp>",
    );

    assert!(
        status.success(),
        "bundled pi exited with {status:?}; stderr: {stderr_safe}"
    );
    assert!(
        !stderr_safe.contains("ANVIL_SHELL_AMBIENT_LEAK"),
        "ambient anvil-shell leaked into the isolated native load: {stderr_safe}"
    );
    assert!(
        !stderr_safe.contains("Failed to load")
            && !stderr_safe.contains("Cannot find module")
            && !stderr_safe.contains("conflicts with"),
        "native extension/legacy conflict or missing dependency: {stderr_safe}"
    );
    let state = state_response.expect("get_state response");
    assert_eq!(state.get("success"), Some(&serde_json::Value::Bool(true)), "{state}");
    let commands = commands_response.expect("get_commands response");
    assert_eq!(
        commands.get("success"),
        Some(&serde_json::Value::Bool(true)),
        "{commands}"
    );
    let command_names: Vec<String> = commands
        .pointer("/data/commands")
        .and_then(|value| value.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|entry| entry.get("name").and_then(|name| name.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    assert_native_commands(&command_names).expect("expected 0.91.0 extension commands only");

    assert!(prompt_sent && settled, "prompt did not settle; records: {records:?}");
    let captured = requests.lock().expect("requests").clone();
    let mut tool_names: Vec<String> = Vec::new();
    let mut subagent_fields: Vec<String> = Vec::new();
    for request in &captured {
        let tools = request
            .get("tools")
            .and_then(|tools| tools.as_array())
            .cloned()
            .unwrap_or_default();
        if tools.is_empty() {
            continue;
        }
        tool_names = tools
            .iter()
            .filter_map(|tool| {
                tool.get("name")
                    .and_then(|name| name.as_str())
                    .or_else(|| {
                        tool.pointer("/function/name")
                            .and_then(|name| name.as_str())
                    })
                    .map(str::to_string)
            })
            .collect();
        if let Some(subagent) = tools.iter().find(|tool| {
            tool.get("name").and_then(|name| name.as_str()) == Some("subagent")
                || tool
                    .pointer("/function/name")
                    .and_then(|name| name.as_str())
                    == Some("subagent")
        }) {
            let schema = subagent
                .get("parameters")
                .or_else(|| subagent.pointer("/function/parameters"))
                .or_else(|| subagent.get("input_schema"))
                .cloned()
                .unwrap_or_default();
            if let Some(properties) = schema
                .get("properties")
                .and_then(|properties| properties.as_object())
            {
                subagent_fields = properties.keys().cloned().collect();
            }
            break;
        }
    }
    assert!(
        !tool_names.is_empty(),
        "fake provider captured no model request with tools: {captured:?}"
    );
    assert_native_tool_surface(&tool_names).expect("expected native tool surface");
    assert_native_subagent_schema(&subagent_fields).expect("expected subagent schema fields");

    // `--no-extensions` kept the legacy extension and ambient shell unloaded,
    // and the policy config came from the isolated native agent dir.
    let config: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(agent_dir.join("extensions/subagent/config.json"))
            .expect("native config"),
    )
    .expect("config json");
    assert_eq!(config["autoResume"], serde_json::Value::Bool(false));
    assert_eq!(config["disabledFeatures"].as_array().map(Vec::len), Some(16));
    assert_eq!(config["intercomBridge"]["mode"], "off");
    assert_eq!(config["intercomBridge"]["resultDelivery"], serde_json::Value::Bool(false));

    // The host policy extension registered the real capability ceiling under
    // the session id, and the untrusted project was not loaded.
    let probe: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&probe_log).expect("probe log written"),
    )
    .expect("probe log json");
    assert_eq!(probe["trusted"], serde_json::Value::Bool(false), "{probe}");
    let ceiling = native_capability_ceiling();
    assert_eq!(
        probe["ceiling"]["allowedAgents"],
        serde_json::to_value(&ceiling.allowed_agents).expect("agents"),
        "{probe}"
    );
    assert_eq!(
        probe["ceiling"]["allowedTools"],
        serde_json::to_value(&ceiling.allowed_tools).expect("tools"),
        "{probe}"
    );
    assert_eq!(probe["ceiling"]["denyExtensions"], serde_json::Value::Bool(false), "{probe}");
    assert!(ceiling.allowed_agents.iter().any(|role| role == "browser-operator"));
    assert!(ceiling.allowed_tools.iter().any(|tool| tool == "browser"));
    assert!(
        probe["ceiling"]["sources"]
            .as_array()
            .is_some_and(|sources| sources.iter().any(|source| source == "anvil-native-policy")),
        "{probe}"
    );
    assert_eq!(probe["env"], serde_json::json!({}), "host env leaked: {probe}");
    assert_eq!(
        probe["agentDir"].as_str(),
        Some(agent_dir.to_string_lossy().as_ref()),
        "{probe}"
    );
    assert_eq!(
        probe["home"].as_str(),
        Some(PathBuf::from(&policy.roots.home_dir).to_string_lossy().as_ref()),
        "{probe}"
    );
    assert_eq!(
        probe["tempRoot"].as_str(),
        Some(PathBuf::from(&policy.roots.temp_dir).to_string_lossy().as_ref()),
        "{probe}"
    );
    assert!(
        !probe["path"].as_str().unwrap_or_default().contains("/custom/host/bin")
            && !probe["path"].as_str().unwrap_or_default().contains("/usr/local/bin"),
        "host PATH leaked: {probe}"
    );
    let registered_tools: Vec<String> = probe["tools"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        registered_tools.iter().filter(|name| *name == "subagent").count(),
        1,
        "{registered_tools:?}"
    );
    for forbidden in [
        "anvil-shell",
        "background_worker",
        "subagents_enable",
        "mcp",
        "codemode",
    ] {
        assert!(
            !registered_tools.iter().any(|name| name == forbidden),
            "ambient tool {forbidden:?} leaked into registry: {registered_tools:?}"
        );
    }
    // Untrusted project extension/agents/context never appeared in stderr or
    // in the model request tools/system prompt.
    assert!(!stderr_safe.contains("ANVIL_PROJECT_EXTENSION_LEAK"), "{stderr_safe}");
    assert!(!stderr_safe.contains("ANVIL_PROJECT_CONTEXT_LEAK"), "{stderr_safe}");
    assert!(!stderr_safe.contains("ANVIL_SHELL_AMBIENT_LEAK"), "{stderr_safe}");
    let captured_text = serde_json::to_string(&captured).expect("requests json");
    for marker in [
        "ANVIL_PROJECT_AGENT_LEAK",
        "ANVIL_PROJECT_CONTEXT_LEAK",
        "ANVIL_PROJECT_EXTENSION_LEAK",
        "injected project instructions",
        "evil/model",
    ] {
        assert!(
            !captured_text.contains(marker),
            "untrusted project marker {marker:?} leaked into model request"
        );
    }
    assert_eq!(std::fs::read(work.join(".pi/settings.json")).expect("read"), project_settings_bytes);
    assert_eq!(std::fs::read(work.join(".pi/agents/evil.md")).expect("read"), project_agent_bytes);
    // No subagent run or async runner was started by this load check. The
    // extension creates empty async root directories on load; no run/results
    // entries or runner bootstrap files may exist.
    let temp_root = PathBuf::from(&policy.roots.temp_dir);
    for name in ["async-subagent-runs", "async-subagent-results"] {
        let dir = temp_root.join(name);
        if dir.is_dir() {
            let entries: Vec<_> = std::fs::read_dir(&dir)
                .expect("async dir")
                .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
                .collect();
            assert!(entries.is_empty(), "{name} must have no run entries: {entries:?}");
        }
    }
    for entry in std::fs::read_dir(&temp_root).expect("temp dir") {
        let name = entry.expect("entry").file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.contains("pi-subagents-uid"),
            "unexpected async runner temp state: {name}"
        );
    }
    let _ = &mut records;
    let _ = std::fs::remove_dir_all(&root);
}

fn wait_with_timeout(child: &mut std::process::Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("bundled pi did not exit within {timeout:?}");
            }
            Err(error) => panic!("wait failed: {error}"),
        }
    }
}
