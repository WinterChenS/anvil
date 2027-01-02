//! Pi-native Anvi turn runtime: projects Pi RPC events onto the existing
//! timeline/stream/task snapshot contract. Pi owns the agent loop; this module
//! only translates events and never parses a JSON envelope or echoes prompts,
//! secrets or raw thinking into logs/messages.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::pi_transport::{PiTransport, PiTransportEvent};
use super::{
    BusyOperation, QueuedInput, Superbot, actions, attachments, store,
};

pub(super) const MAX_STREAM_REPLY_CHARS: usize = 16_000;
pub(super) const MAX_STREAM_EVENTS_PER_CALL: usize = 2_048;
pub(super) const MAX_SYSTEM_ERROR_CHARS: usize = 800;
pub(super) const MAX_TASK_DETAIL_CHARS: usize = 600;
pub(super) const PI_UI_DIALOG_METHODS: [&str; 4] = ["select", "confirm", "input", "editor"];

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGE_BLOCKS: usize = 8;
const MAX_TASK_TITLE_CHARS: usize = 140;
const ABORT_SETTLE_BOUND: Duration = Duration::from_secs(2);
const RECV_POLL: Duration = Duration::from_millis(25);

static STREAM_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct TurnState {
    turn_id: String,
    /// Current user message id or turn id used as the stream messageId.
    message_id: String,
    stream_id: String,
    stream_text: String,
    stream_chars: usize,
    stream_events: usize,
    stream_active: bool,
    replying: bool,
    aborted_sent: bool,
    abort_deadline: Option<Instant>,
    error_reported: bool,
    /// toolCallId -> snapshot task id for Pi subagent tool calls.
    task_ids: HashMap<String, String>,
    /// Whether the original subagent tool args requested async execution.
    task_async: HashMap<String, bool>,
    last_assistant_message_id: Option<String>,
}

impl TurnState {
    fn new(input: &QueuedInput) -> Self {
        let turn_id = format!("turn-{}-{}", input.at, next_stream_sequence());
        let message_id = input
            .message_id
            .clone()
            .unwrap_or_else(|| turn_id.clone());
        Self {
            turn_id,
            message_id,
            stream_id: next_stream_id(input.at),
            stream_text: String::new(),
            stream_chars: 0,
            stream_events: 0,
            stream_active: false,
            replying: false,
            aborted_sent: false,
            abort_deadline: None,
            error_reported: false,
            task_ids: HashMap::new(),
            task_async: HashMap::new(),
            last_assistant_message_id: None,
        }
    }

    fn spontaneous(at: i64) -> Self {
        let turn_id = format!("turn-{at}-{}", next_stream_sequence());
        Self {
            message_id: turn_id.clone(),
            turn_id,
            stream_id: next_stream_id(at),
            stream_text: String::new(),
            stream_chars: 0,
            stream_events: 0,
            stream_active: false,
            replying: false,
            aborted_sent: false,
            abort_deadline: None,
            error_reported: false,
            task_ids: HashMap::new(),
            task_async: HashMap::new(),
            last_assistant_message_id: None,
        }
    }

    fn start_stream(&mut self, at: i64) {
        self.stream_id = next_stream_id(at);
        self.stream_text.clear();
        self.stream_chars = 0;
        self.stream_events = 0;
        self.replying = false;
        self.stream_active = true;
    }
}

fn next_stream_sequence() -> u64 {
    STREAM_SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1
}

fn next_stream_id(at: i64) -> String {
    format!("stream-{at}-{}", next_stream_sequence())
}

/// Poll the cached idle Pi transport from the worker thread only. Pure
/// chatter is handled without starting a turn; the first event that belongs to
/// an agent run opens a spontaneous turn that reuses the normal projection
/// pipeline without sending a prompt.
pub(super) fn poll_idle(superbot: &Arc<Superbot>) {
    if superbot.native_shutdown_requested() {
        return;
    }
    let Some(transport) = superbot.cached_pi_transport() else {
        return;
    };
    let at = anvil_session::clock::unix_millis();
    let mut chatter = 0usize;
    loop {
        if chatter >= MAX_STREAM_EVENTS_PER_CALL {
            return;
        }
        let event = match transport.recv_timeout(Duration::ZERO) {
            Some(event) => event,
            None => return,
        };
        match event {
            PiTransportEvent::Closed(reason) => {
                // An idle Pi process closing between turns must not leak stale
                // records into the next user turn; reset so it starts fresh.
                superbot.reset_pi_transport();
                if !superbot.native_shutdown_requested() {
                    superbot.backend.log(&bounded_system(&format!(
                        "superbot: Pi 空闲会话已断开：{reason}"
                    )));
                }
                return;
            }
            PiTransportEvent::Record(value) => {
                if !idle_event_starts_turn(&value) {
                    handle_idle_chatter(superbot, transport.as_ref(), &value, at);
                    chatter = chatter.saturating_add(1);
                    continue;
                }
                run_spontaneous_turn(superbot, transport, value, at);
                return;
            }
        }
    }
}

fn idle_event_starts_turn(value: &Value) -> bool {
    matches!(
        value.get("type").and_then(Value::as_str).unwrap_or(""),
        "agent_start"
            | "turn_start"
            | "message_start"
            | "message_update"
            | "message_end"
            | "tool_execution_start"
            | "tool_execution_update"
            | "tool_execution_end"
            | "compaction_start"
            | "compaction_end"
            | "auto_retry_start"
            | "auto_retry_end"
            | "error"
    )
}

fn handle_idle_chatter(
    superbot: &Superbot,
    transport: &dyn PiTransport,
    value: &Value,
    at: i64,
) {
    match value.get("type").and_then(Value::as_str).unwrap_or("") {
        "extension_ui_request" | "extension_error" => {
            let mut state = TurnState::spontaneous(at);
            let _ = apply_event(superbot, transport, &mut state, value.clone(), at);
        }
        "response" => {
            if value.get("success").and_then(Value::as_bool) == Some(false) {
                let command = value.get("command").and_then(Value::as_str).unwrap_or("");
                let error = non_empty_value_text(value.get("error"))
                    .unwrap_or_else(|| "unknown error".to_string());
                superbot.backend.log(&bounded_system(&format!(
                    "superbot: Pi 空闲响应失败：command={command} {error}"
                )));
            }
        }
        // entry_appended, queue_update, session, thinking_level_changed,
        // summarization_* and agent_settled carry no projection while idle.
        _ => {}
    }
}

fn run_spontaneous_turn(
    superbot: &Arc<Superbot>,
    transport: Arc<dyn PiTransport>,
    first: Value,
    at: i64,
) {
    let mut state = TurnState::spontaneous(at);
    {
        let mut inner = superbot.lock();
        if superbot.shutdown.load(Ordering::SeqCst) || !inner.config.enabled {
            return;
        }
        inner.in_reasoning = true;
    }
    superbot.set_busy_operation(Some(BusyOperation::Thinking));
    let mut pending_event = Some(first);
    loop {
        let host_shutdown = superbot.shutdown.load(Ordering::SeqCst);
        let disabled = !superbot.lock().config.enabled;
        if host_shutdown || disabled {
            if !state.aborted_sent {
                let _ = transport.abort();
                state.aborted_sent = true;
            }
            finish_spontaneous(superbot, &mut state, true);
            return;
        }
        if superbot.agent_cancel.load(Ordering::SeqCst) && !state.aborted_sent {
            let _ = transport.abort();
            state.aborted_sent = true;
            state.abort_deadline = Some(Instant::now() + ABORT_SETTLE_BOUND);
        }
        if !state.aborted_sent && superbot.has_pending_steer() {
            for steer in superbot.take_pending_steer() {
                let (text, images) =
                    build_prompt_and_images(superbot, &steer.text, &steer.attachments);
                if let Err(error) = transport.steer(&text, &images) {
                    superbot.backend.log(&bounded_system(&format!(
                        "superbot: Pi 未接受补充：{error}"
                    )));
                }
            }
        }
        if state.aborted_sent {
            let expired = state
                .abort_deadline
                .map(|deadline| Instant::now() >= deadline)
                .unwrap_or(true);
            if expired {
                finish_spontaneous(superbot, &mut state, true);
                return;
            }
        }
        let event = if let Some(value) = pending_event.take() {
            Some(PiTransportEvent::Record(value))
        } else {
            let wait_started = Instant::now();
            let event = transport.recv_timeout(RECV_POLL);
            if event.is_none() && wait_started.elapsed() < Duration::from_millis(1) {
                // Scripted transports may return immediately; keep the worker
                // responsive to stop/shutdown/steer without busy-spinning.
                std::thread::sleep(Duration::from_millis(2));
            }
            event
        };
        match event {
            None => continue,
            Some(PiTransportEvent::Closed(reason)) => {
                finish_spontaneous(superbot, &mut state, true);
                if !state.aborted_sent && !superbot.native_shutdown_requested() {
                    superbot.append_native_system(
                        bounded_system(&format!("superbot: Pi 会话已断开：{reason}")),
                        at,
                    );
                }
                return;
            }
            Some(PiTransportEvent::Record(value)) => {
                if apply_event(superbot, transport.as_ref(), &mut state, value, at) {
                    // User stop/abort during an idle spontaneous turn must
                    // leave a fresh transport for the next user message.
                    let reset_transport = state.aborted_sent;
                    finish_spontaneous(superbot, &mut state, reset_transport);
                    return;
                }
            }
        }
    }
}

fn finish_spontaneous(superbot: &Superbot, state: &mut TurnState, reset_transport: bool) {
    clear_stream(superbot, state);
    superbot.set_busy_operation(None);
    {
        let mut inner = superbot.lock();
        while let Some(steer) = inner.pending_steer.pop_front() {
            inner.queue_user.push_back(QueuedInput {
                text: steer.text,
                at: steer.at,
                attachments: steer.attachments,
                message_id: Some(steer.message_id),
            });
        }
        inner.in_reasoning = false;
    }
    if reset_transport {
        superbot.reset_pi_transport();
    }
    superbot.wake_worker.notify_all();
    superbot.emit();
}

pub(crate) fn run_turn(superbot: &Arc<Superbot>, input: &QueuedInput) {
    superbot.agent_cancel.store(false, Ordering::SeqCst);
    superbot.set_busy_operation(Some(BusyOperation::Thinking));

    let (prompt, images) = build_prompt_and_images(superbot, &input.text, &input.attachments);
    let transport = match superbot.ensure_pi_transport() {
        Ok(transport) => transport,
        Err(error) => {
            superbot.append_native_system(
                bounded_system(&format!("superbot: Pi 会话不可用：{error}")),
                input.at,
            );
            superbot.set_busy_operation(None);
            return;
        }
    };
    if let Err(error) = transport.prompt(&prompt, &images) {
        superbot.append_native_system(
            bounded_system(&format!("superbot: Pi 会话不可用：{error}")),
            input.at,
        );
        superbot.set_busy_operation(None);
        superbot.reset_pi_transport();
        return;
    }

    let mut state = TurnState::new(input);
    loop {
        if superbot.agent_cancel.load(Ordering::SeqCst) && !state.aborted_sent {
            let _ = transport.abort();
            state.aborted_sent = true;
            state.abort_deadline = Some(Instant::now() + ABORT_SETTLE_BOUND);
        }

        let host_shutdown = superbot.shutdown.load(Ordering::SeqCst);
        let disabled = !superbot.lock().config.enabled;
        if host_shutdown || disabled {
            if !state.aborted_sent {
                let _ = transport.abort();
                state.aborted_sent = true;
            }
            finish_turn(superbot, &mut state);
            superbot.reset_pi_transport();
            return;
        }

        if !state.aborted_sent && superbot.has_pending_steer() {
            for steer in superbot.take_pending_steer() {
                let (text, images) =
                    build_prompt_and_images(superbot, &steer.text, &steer.attachments);
                if let Err(error) = transport.steer(&text, &images) {
                    superbot.backend.log(&bounded_system(&format!(
                        "superbot: Pi 未接受补充：{error}"
                    )));
                }
            }
        }

        if state.aborted_sent {
            let expired = state
                .abort_deadline
                .map(|deadline| Instant::now() >= deadline)
                .unwrap_or(true);
            if expired {
                finish_turn(superbot, &mut state);
                superbot.reset_pi_transport();
                return;
            }
        }

        match transport.recv_timeout(RECV_POLL) {
            None => continue,
            Some(PiTransportEvent::Closed(reason)) => {
                finish_turn(superbot, &mut state);
                superbot.reset_pi_transport();
                if !state.aborted_sent && !superbot.native_shutdown_requested() {
                    superbot.append_native_system(
                        bounded_system(&format!("superbot: Pi 会话已断开：{reason}")),
                        input.at,
                    );
                }
                return;
            }
            Some(PiTransportEvent::Record(value)) => {
                if apply_event(superbot, transport.as_ref(), &mut state, value, input.at) {
                    finish_turn(superbot, &mut state);
                    return;
                }
            }
        }
    }
}

fn finish_turn(superbot: &Superbot, state: &mut TurnState) {
    clear_stream(superbot, state);
    superbot.set_busy_operation(None);
}

fn clear_stream(superbot: &Superbot, state: &mut TurnState) {
    if !state.stream_active {
        return;
    }
    superbot.emit_stream(json!({
        "streamId": state.stream_id,
        "turnId": state.turn_id,
        "messageId": state.message_id,
        "text": "",
        "delta": "",
        "done": true,
    }));
    state.stream_active = false;
    state.stream_text.clear();
    state.stream_chars = 0;
    state.stream_events = 0;
    state.replying = false;
}

/// Translate one Pi RPC record. Returns `true` only when the record settles the
/// current Anvi turn (prompt rejection or `agent_settled`).
fn apply_event(
    superbot: &Superbot,
    transport: &dyn PiTransport,
    state: &mut TurnState,
    value: Value,
    at: i64,
) -> bool {
    match value.get("type").and_then(Value::as_str).unwrap_or("") {
        "message_start" => {
            if message_role(&value) == Some("assistant") {
                state.start_stream(at);
            }
            false
        }
        "message_update" => {
            let Some(event) = value.get("assistantMessageEvent") else {
                return false;
            };
            if event.get("type").and_then(Value::as_str) != Some("text_delta") {
                return false;
            }
            let Some(delta) = event.get("delta").and_then(Value::as_str) else {
                return false;
            };
            if delta.is_empty() || state.aborted_sent {
                return false;
            }
            if !state.stream_active {
                state.start_stream(at);
            }
            if state.stream_events >= MAX_STREAM_EVENTS_PER_CALL {
                return false;
            }
            let mut appended = String::new();
            for ch in delta.chars() {
                if state.stream_chars >= MAX_STREAM_REPLY_CHARS {
                    break;
                }
                state.stream_text.push(ch);
                appended.push(ch);
                state.stream_chars += 1;
            }
            if appended.is_empty() {
                return false;
            }
            if !state.replying {
                state.replying = true;
                superbot.set_busy_operation(Some(BusyOperation::Replying));
            }
            state.stream_events += 1;
            superbot.emit_stream(json!({
                "streamId": state.stream_id,
                "turnId": state.turn_id,
                "messageId": state.message_id,
                "text": state.stream_text,
                "delta": appended,
                "done": false,
            }));
            false
        }
        "message_end" => {
            let message = value.get("message").unwrap_or(&value);
            if message_role(&value) == Some("custom") {
                handle_custom_message(superbot, &value, message);
                return false;
            }
            if message_role(&value) != Some("assistant") {
                return false;
            }
            clear_stream(superbot, state);
            let stop_reason = message.get("stopReason").and_then(Value::as_str);
            let error_detail = non_empty_value_text(message.get("errorMessage"))
                .or_else(|| non_empty_value_text(message.get("error")));
            if stop_reason == Some("error") || error_detail.is_some() {
                if !state.error_reported {
                    state.error_reported = true;
                    // User stop/disable/shutdown must finish quietly even if Pi
                    // reports an abort-related error record.
                    if !state.aborted_sent && !superbot.native_shutdown_requested() {
                        let detail = error_detail
                            .unwrap_or_else(|| "provider error".to_string());
                        superbot.append_native_system(
                            bounded_system(&format!("superbot: 模型推理失败：{detail}")),
                            at,
                        );
                    }
                }
                return false;
            }
            let text = assistant_text_from_message(message);
            if !text.is_empty()
                && let Some(id) = superbot.append_native_assistant(&text, at)
            {
                state.last_assistant_message_id = Some(id);
            }
            false
        }
        "response" => {
            let command = value.get("command").and_then(Value::as_str).unwrap_or("");
            let success = value
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if success {
                return false;
            }
            let error = non_empty_value_text(value.get("error"))
                .unwrap_or_else(|| "unknown error".to_string());
            match command {
                "prompt" => {
                    superbot.append_native_system(
                        bounded_system(&format!("superbot: Pi 拒绝消息：{error}")),
                        at,
                    );
                    true
                }
                "steer" => {
                    superbot.backend.log(&bounded_system(&format!(
                        "superbot: Pi 拒绝补充：{error}"
                    )));
                    false
                }
                _ => false,
            }
        }
        "tool_execution_start" => {
            let tool_name = value
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("");
            let call_id = value
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = value.get("args").cloned().unwrap_or(Value::Null);
            if !state.aborted_sent && !superbot.native_shutdown_requested() {
                superbot.set_busy_operation(Some(busy_for_tool(tool_name)));
            }
            if !state.aborted_sent
                && !superbot.native_shutdown_requested()
                && !call_id.is_empty()
                && matches!(tool_name, "subagent" | "subagent_workflow")
            {
                let title = subagent_title(tool_name, &args);
                let detail = subagent_detail(&args);
                let anchor = state.last_assistant_message_id.clone();
                let task_id =
                    superbot.upsert_native_task(None, &title, "running", &detail, at, anchor);
                state.task_ids.insert(call_id.to_string(), task_id);
                let async_requested = args.get("async").and_then(Value::as_bool) == Some(true)
                    || args
                        .get("runInBackground")
                        .and_then(Value::as_bool)
                        == Some(true);
                state
                    .task_async
                    .insert(call_id.to_string(), async_requested);
            }
            false
        }
        "tool_execution_update" => {
            let call_id = value
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(task_id) = state.task_ids.get(call_id).cloned() {
                let partial = value
                    .get("partialResult")
                    .or_else(|| value.get("result"))
                    .unwrap_or(&Value::Null);
                let detail = extract_result_text(partial);
                if !detail.trim().is_empty() {
                    superbot.upsert_native_task(Some(task_id.as_str()), "", "running", &detail, at, None);
                }
            }
            false
        }
        "tool_execution_end" => {
            let call_id = value
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let result = value.get("result").unwrap_or(&Value::Null);
            let is_error = value
                .get("isError")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || result
                    .get("isError")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            if let Some(task_id) = state.task_ids.get(call_id).cloned() {
                let detail_text = extract_result_text(result);
                if is_error {
                    let error_text = result_error_text(result);
                    let raw = if !error_text.trim().is_empty() {
                        error_text
                    } else if !detail_text.trim().is_empty() {
                        detail_text
                    } else {
                        non_empty_value_text(value.get("error"))
                            .unwrap_or_else(|| "工具执行失败".to_string())
                    };
                    superbot.upsert_native_task(Some(task_id.as_str()), "", "failed", &raw, at, None);
                    state.task_ids.remove(call_id);
                    state.task_async.remove(call_id);
                } else {
                    let async_marker = state
                        .task_async
                        .get(call_id)
                        .copied()
                        .unwrap_or(false)
                        || result_indicates_async(result);
                    let status = if async_marker { "running" } else { "completed" };
                    let raw = if !detail_text.trim().is_empty() {
                        detail_text
                    } else if async_marker {
                        "后台运行中".to_string()
                    } else {
                        "工具执行完成".to_string()
                    };
                    superbot.upsert_native_task(Some(task_id.as_str()), "", status, &raw, at, None);
                    if status != "running" {
                        state.task_ids.remove(call_id);
                        state.task_async.remove(call_id);
                    }
                }
            }
            if state.aborted_sent || superbot.native_shutdown_requested() {
                superbot.set_busy_operation(None);
            } else {
                superbot.set_busy_operation(Some(BusyOperation::Thinking));
            }
            false
        }
        "agent_settled" => {
            clear_stream(superbot, state);
            superbot.set_busy_operation(None);
            true
        }
        "compaction_start" => {
            if !state.aborted_sent && !superbot.native_shutdown_requested() {
                superbot.set_busy_operation(Some(BusyOperation::Thinking));
            }
            false
        }
        "compaction_end" => {
            let aborted = value
                .get("aborted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if aborted {
                superbot
                    .backend
                    .log("superbot: Pi 上下文压缩已中止");
            } else {
                let result = value.get("result").unwrap_or(&Value::Null);
                let summary = result
                    .get("summary")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("summary").and_then(Value::as_str))
                    .unwrap_or("");
                if !summary.trim().is_empty() {
                    superbot.record_native_compaction(summary, at);
                }
                if let Some(error) = non_empty_value_text(result.get("error"))
                    .or_else(|| non_empty_value_text(value.get("error")))
                {
                    superbot.backend.log(&bounded_system(&format!(
                        "superbot: Pi 上下文压缩失败：{error}"
                    )));
                }
            }
            if !state.aborted_sent && !superbot.native_shutdown_requested() {
                superbot.set_busy_operation(Some(BusyOperation::Thinking));
            } else {
                superbot.set_busy_operation(None);
            }
            false
        }
        "auto_retry_start" => {
            let attempt = value.get("attempt").and_then(Value::as_u64);
            let max_attempts = value.get("maxAttempts").and_then(Value::as_u64);
            match (attempt, max_attempts) {
                (Some(attempt), Some(max_attempts)) => {
                    superbot.backend.log(&bounded_system(&format!(
                        "superbot: Pi 自动重试 {attempt}/{max_attempts}"
                    )));
                }
                _ => {
                    superbot
                        .backend
                        .log("superbot: Pi 自动重试");
                }
            }
            false
        }
        "auto_retry_end" => {
            let success = value
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if !success
                && !state.error_reported
                && !state.aborted_sent
                && !superbot.native_shutdown_requested()
            {
                let detail = non_empty_value_text(value.get("finalError"))
                    .or_else(|| non_empty_value_text(value.get("errorMessage")))
                    .or_else(|| non_empty_value_text(value.get("error")))
                    .unwrap_or_else(|| "重试失败".to_string());
                superbot.append_native_system(
                    bounded_system(&format!("superbot: 模型推理失败：{detail}")),
                    at,
                );
                state.error_reported = true;
            }
            false
        }
        "extension_ui_request" => {
            let method = value.get("method").and_then(Value::as_str).unwrap_or("");
            match method {
                "notify" => {
                    if let Some(message) = non_empty_value_text(value.get("message")) {
                        superbot
                            .backend
                            .log(&bounded_system(&format!("superbot: Pi 通知：{message}")));
                    }
                }
                "setStatus" | "setWidget" | "setTitle" | "set_editor_text" => {}
                _ if PI_UI_DIALOG_METHODS.contains(&method) => {
                    let id = value.get("id").cloned().unwrap_or(Value::Null);
                    let id_text = match &id {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    let response = json!({
                        "type": "extension_ui_response",
                        "id": id,
                        "cancelled": true,
                    });
                    match transport.respond_ui(response) {
                        Ok(()) => superbot.backend.log(&bounded_system(&format!(
                            "superbot: Pi 扩展对话框已 fail-closed 取消：method={method} id={id_text}"
                        ))),
                        Err(error) => superbot.backend.log(&bounded_system(&format!(
                            "superbot: Pi 扩展对话框响应失败：{error}"
                        ))),
                    }
                }
                _ => {}
            }
            false
        }
        "extension_error" => {
            if let Some(error) = non_empty_value_text(value.get("error"))
                .or_else(|| non_empty_value_text(value.get("message")))
            {
                superbot
                    .backend
                    .log(&bounded_system(&format!("superbot: Pi 扩展错误：{error}")));
            }
            false
        }
        "error" => {
            if !state.error_reported
                && !state.aborted_sent
                && !superbot.native_shutdown_requested()
                && let Some(error) = non_empty_value_text(value.get("message"))
                    .or_else(|| non_empty_value_text(value.get("error")))
            {
                superbot.append_native_system(
                    bounded_system(&format!("superbot: Pi 错误：{error}")),
                    at,
                );
                state.error_reported = true;
            }
            false
        }
        // Lifecycle and metadata records that carry no timeline projection:
        // agent_start, turn_start, turn_end, agent_end, queue_update,
        // thinking_level_changed, session_info_changed, entry_appended,
        // session, summarization_* and unknown future record types.
        _ => false,
    }
}

fn handle_custom_message(superbot: &Superbot, envelope: &Value, message: &Value) {
    let custom_type = message
        .get("customType")
        .and_then(Value::as_str)
        .or_else(|| envelope.get("customType").and_then(Value::as_str))
        .unwrap_or("");
    let details = message
        .get("details")
        .or_else(|| envelope.get("details"))
        .or_else(|| message.get("data"))
        .or_else(|| envelope.get("data"));
    let runs = details
        .and_then(|details| details.get("runs"))
        .and_then(Value::as_array)
        .or_else(|| message.get("runs").and_then(Value::as_array))
        .or_else(|| envelope.get("runs").and_then(Value::as_array));
    let is_notify = custom_type.eq_ignore_ascii_case("subagent-notify")
        || details
            .and_then(|details| details.get("runs"))
            .is_some_and(Value::is_array)
        || message.get("runs").is_some_and(Value::is_array)
        || envelope.get("runs").is_some_and(Value::is_array);
    if !is_notify {
        return;
    }
    let Some(runs) = runs else {
        return;
    };
    for run in runs {
        let Some(run_id) = run
            .get("runId")
            .and_then(Value::as_str)
            .or_else(|| run.get("run_id").and_then(Value::as_str))
            .map(str::trim)
            .filter(|run_id| !run_id.is_empty())
        else {
            continue;
        };
        let status = run.get("status").and_then(Value::as_str).unwrap_or("");
        let summary = run_completion_summary(run);
        superbot.settle_native_task_by_run(run_id, status, &summary);
    }
}

fn run_completion_summary(run: &Value) -> String {
    for key in ["summary", "result", "output", "text", "detail", "error", "message"] {
        if let Some(value) = run.get(key) {
            let text = extract_result_text(value);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn message_role(value: &Value) -> Option<&str> {
    value
        .pointer("/message/role")
        .and_then(Value::as_str)
        .or_else(|| value.get("role").and_then(Value::as_str))
}

fn bounded_system(text: &str) -> String {
    store::truncate_chars(
        &actions::redact_text(text, MAX_SYSTEM_ERROR_CHARS),
        MAX_SYSTEM_ERROR_CHARS,
    )
}

fn busy_for_tool(tool_name: &str) -> BusyOperation {
    if tool_name == "subagent" || tool_name.starts_with("subagent_") {
        return BusyOperation::Subagent;
    }
    if tool_name.starts_with("browser.") || tool_name.starts_with("anvil_browser_") {
        return BusyOperation::Browser;
    }
    match tool_name {
        "anvil_app_read" | "anvil_app_capabilities" | "read" | "grep" | "find" | "ls"
        | "anvil_plan_get" | "anvil_task_list" => BusyOperation::Read,
        "anvil_app_write" | "anvil_plan_update" | "write" | "edit" => BusyOperation::Write,
        "anvil_ask_user" => BusyOperation::Approval,
        "bash" | "powershell" => BusyOperation::Tool,
        _ => BusyOperation::Tool,
    }
}

fn non_empty_value_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let text = value_to_text(value);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn value_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        Value::Object(map) => {
            for key in ["message", "error", "errorMessage", "detail"] {
                if let Some(nested) = map.get(key) {
                    let text = value_to_text(nested);
                    if !text.trim().is_empty() {
                        return text;
                    }
                }
            }
            serde_json::to_string(value).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

fn assistant_text_from_message(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Array(blocks)) => content_blocks_text(blocks),
        _ => String::new(),
    }
}

fn content_blocks_text(blocks: &[Value]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        match block {
            Value::String(text) => parts.push(text.clone()),
            Value::Object(map) => {
                let kind = map.get("type").and_then(Value::as_str);
                if kind == Some("text") || kind.is_none() {
                    if let Some(text) = map.get("text").and_then(Value::as_str) {
                        parts.push(text.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    parts.join("\n").trim().to_string()
}

fn extract_result_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_string(),
        Value::Null => String::new(),
        Value::Array(blocks) => content_blocks_text(blocks),
        Value::Object(map) => {
            if let Some(content) = map.get("content") {
                let text = match content {
                    Value::String(text) => text.trim().to_string(),
                    Value::Array(blocks) => content_blocks_text(blocks),
                    _ => String::new(),
                };
                if !text.is_empty() {
                    return text;
                }
            }
            for key in ["result", "text", "message"] {
                if let Some(nested) = map.get(key) {
                    let text = extract_result_text(nested);
                    if !text.trim().is_empty() {
                        return text;
                    }
                }
            }
            serde_json::to_string(value).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

fn result_error_text(value: &Value) -> String {
    if let Value::Object(map) = value {
        for key in ["error", "errorMessage", "message"] {
            if let Some(error) = map.get(key) {
                let text = value_to_text(error);
                if !text.trim().is_empty() {
                    return text;
                }
            }
        }
    }
    String::new()
}

fn subagent_title(tool_name: &str, args: &Value) -> String {
    for key in ["label", "agent", "agents", "workflow"] {
        if let Some(value) = args.get(key) {
            let text = string_or_joined(value);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return store::truncate_chars(trimmed, MAX_TASK_TITLE_CHARS);
            }
        }
    }
    if tool_name == "subagent_workflow" {
        "子代理工作流".to_string()
    } else {
        "子代理".to_string()
    }
}

fn subagent_detail(args: &Value) -> String {
    for key in ["task", "tasks", "prompt"] {
        if let Some(value) = args.get(key) {
            let text = string_or_joined(value);
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    if args.is_null() {
        return String::new();
    }
    serde_json::to_string(args).unwrap_or_default()
}

fn string_or_joined(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => text.clone(),
                other => string_or_joined(other),
            })
            .filter(|text| !text.trim().is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(map) => {
            for key in ["label", "agent", "name", "task", "prompt", "description"] {
                if let Some(nested) = map.get(key) {
                    let text = string_or_joined(nested);
                    if !text.trim().is_empty() {
                        return text;
                    }
                }
            }
            serde_json::to_string(value).unwrap_or_default()
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Only structured Pi `details` fields can mark a subagent tool result as an
/// async launch; arbitrary human text like "background" must not keep a task
/// running forever.
fn result_indicates_async(value: &Value) -> bool {
    let Some(details) = value.get("details") else {
        return false;
    };
    details_indicate_async(details)
}

fn details_indicate_async(details: &Value) -> bool {
    match details {
        Value::Object(map) => {
            if map.get("async").and_then(Value::as_bool) == Some(true) {
                return true;
            }
            if map
                .get("mode")
                .and_then(Value::as_str)
                .is_some_and(|mode| mode.eq_ignore_ascii_case("async"))
            {
                return true;
            }
            for key in ["asyncId", "asyncDir"] {
                if map
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|marker| !marker.trim().is_empty())
                {
                    return true;
                }
            }
            if map
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| {
                    matches!(
                        status.to_ascii_lowercase().as_str(),
                        "async" | "running" | "started"
                    )
                })
            {
                return true;
            }
            map.values().any(details_indicate_async)
        }
        Value::Array(items) => items.iter().any(details_indicate_async),
        _ => false,
    }
}

fn build_prompt_and_images(
    superbot: &Superbot,
    text: &str,
    input_attachments: &[store::InputAttachment],
) -> (String, Vec<Value>) {
    let prepared = attachments::prepare_turn_attachments(input_attachments);
    let mut prompt = text.to_string();
    if !prepared.section.is_empty() {
        prompt.push_str("\n\n【用户附件】\n");
        prompt.push_str(&prepared.section);
    }
    let images = load_pi_images(superbot, &prepared.images);
    (prompt, images)
}

fn load_pi_images(superbot: &Superbot, paths: &[PathBuf]) -> Vec<Value> {
    let mut images: Vec<Value> = Vec::new();
    for path in paths {
        if images.len() >= MAX_IMAGE_BLOCKS {
            break;
        }
        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(_) => {
                superbot
                    .backend
                    .log("superbot: Pi 附件图片无法读取，已跳过");
                continue;
            }
        };
        if !metadata.is_file() || metadata.len() > MAX_IMAGE_BYTES as u64 {
            superbot
                .backend
                .log("superbot: Pi 附件图片超过读取上限，已跳过");
            continue;
        }
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(_) => {
                superbot
                    .backend
                    .log("superbot: Pi 附件图片无法读取，已跳过");
                continue;
            }
        };
        if bytes.len() > MAX_IMAGE_BYTES {
            superbot
                .backend
                .log("superbot: Pi 附件图片超过读取上限，已跳过");
            continue;
        }
        let Some(mime) = sniff_image_mime(&bytes) else {
            superbot
                .backend
                .log("superbot: Pi 附件图片格式不受支持，已跳过");
            continue;
        };
        images.push(json!({
            "type": "image",
            "data": encode_base64(&bytes),
            "mimeType": mime,
        }));
    }
    images
}

const BASE64_TABLE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(*chunk.get(1).unwrap_or(&0));
        let third = u32::from(*chunk.get(2).unwrap_or(&0));
        let combined = (first << 16) | (second << 8) | third;
        out.push(BASE64_TABLE[((combined >> 18) & 63) as usize] as char);
        out.push(BASE64_TABLE[((combined >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_TABLE[((combined >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_TABLE[(combined & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encoder_matches_standard_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64("你好".as_bytes()), "5L2g5aW9");
        assert_eq!(encode_base64(&[0x00, 0xFF, 0x80]), "AP+A");
    }

    #[test]
    fn image_mime_sniffing_handles_common_formats() {
        assert_eq!(sniff_image_mime(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff_image_mime(b"GIF89a...."), Some("image/gif"));
        assert_eq!(sniff_image_mime(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image_mime(b"BM\0\0"), Some("image/bmp"));
        assert_eq!(sniff_image_mime(b"not an image"), None);
    }

    #[test]
    fn result_indicates_async_requires_structured_details_fields() {
        assert!(result_indicates_async(&json!({"details": {"async": true}})));
        assert!(result_indicates_async(&json!({"details": {"mode": "async"}})));
        assert!(result_indicates_async(&json!({"details": {"asyncId": "a1"}})));
        assert!(result_indicates_async(&json!({"details": {"asyncDir": "/tmp/run"}})));
        assert!(result_indicates_async(&json!({"details": {"status": "async"}})));
        assert!(result_indicates_async(&json!({"details": {"status": "running"}})));
        assert!(result_indicates_async(&json!({"details": {"status": "started"}})));

        // Official sync subagent results carry mode=single and a runId without
        // any async markers; runId alone must not keep the task running forever.
        assert!(!result_indicates_async(&json!({
            "details": {"mode": "single", "runId": "r1"}
        })));
        assert!(!result_indicates_async(&json!({"details": {"runId": "r1"}})));
        assert!(!result_indicates_async(&json!({
            "content": [{"type": "text", "text": "started in background running runId asyncId"}]
        })));
        assert!(!result_indicates_async(&json!({"details": {"async": false}})));
        assert!(!result_indicates_async(&json!({"details": {"mode": "sync", "runId": "r1"}})));
        assert!(!result_indicates_async(&json!({"details": {"status": "completed"}})));
        assert!(!result_indicates_async(&json!({"details": {"asyncId": ""}})));
        assert!(!result_indicates_async(&json!({"details": {"asyncDir": "  "}})));
        assert!(!result_indicates_async(&json!({"runId": "root-level"})));
    }
}
