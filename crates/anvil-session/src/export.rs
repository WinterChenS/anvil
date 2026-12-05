//! Exporting a conversation: three formats, one confined directory, no
//! half-written files.
//!
//! Rules that the acceptance case asserts by name:
//!
//! * **The text is the same in every format.** HTML is escaped, Markdown keeps
//!   the words raw, JSON carries the same strings; what changes is the envelope,
//!   never the content.
//! * **The path is chosen by the application, not the caller.** The file name is
//!   sanitised and written under one root; a name with a separator is refused
//!   rather than joined.
//! * **Overwriting needs an explicit yes.** An existing file is an error until
//!   the caller says so.
//! * **A failed export leaves nothing behind.** The bytes go to a `.part` file
//!   that is renamed into place, so a crash mid-write cannot leave a truncated
//!   document that looks complete.
//! * **Tool arguments are private by default.** They routinely hold paths,
//!   tokens and file bodies; the caller has to ask for them.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::model::{EventKind, Role, SessionSummary};
use crate::model::{Message, Run, RunEvent};
use crate::rail::label_for;

/// The formats the dialog offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Html,
    Markdown,
    Json,
}

impl ExportFormat {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Markdown => "markdown",
            Self::Json => "json",
        }
    }

    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Markdown => "md",
            Self::Json => "json",
        }
    }

    #[must_use]
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "html" => Some(Self::Html),
            "markdown" | "md" => Some(Self::Markdown),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

/// What the caller decided about content and overwriting.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub format: ExportFormat,
    /// Tool arguments are private by default; this is the explicit opt-in.
    #[serde(default)]
    pub include_tools: bool,
    /// Thinking is part of what the model produced, so it is kept unless the
    /// caller says otherwise.
    #[serde(default = "yes")]
    pub include_thinking: bool,
    /// Overwriting an existing export is an explicit act.
    #[serde(default)]
    pub overwrite: bool,
}

fn yes() -> bool {
    true
}

/// What one export did.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReport {
    /// Absolute path of the written file.
    pub path: String,
    /// Directory the path was confined to.
    pub root: String,
    pub file_name: String,
    pub bytes: u64,
    /// SHA-256 of the file's bytes, so two exports can be compared.
    pub sha256: String,
    pub format: String,
    pub messages: usize,
    pub runs: usize,
    /// Tool rows written; `0` when arguments were excluded.
    pub tool_rows: usize,
    pub tools_included: bool,
}

/// Counts of what the document contains.
#[derive(Debug, Clone, Default)]
pub struct RenderStats {
    pub messages: usize,
    pub runs: usize,
    pub tool_rows: usize,
    /// Rounds that carried reasoning, so the dialog can report what it kept.
    pub thinking_turns: usize,
}

/// One tool call as the export shows it.
struct ToolRow {
    tool: String,
    label: String,
    ok: Option<bool>,
    /// Pretty-printed arguments. Present only when the caller opted into tools:
    /// arguments routinely hold paths, tokens and file bodies.
    args: Option<String>,
    /// The tool's own output, same rule as `args`.
    output: Option<String>,
}

/// One round of the conversation, with the activity that produced the answer.
struct Turn {
    at: String,
    /// Whose message opens the round. Merged rounds are the reader's.
    role: Role,
    run: Option<Run>,
    prompt: Option<Message>,
    reply: Option<Message>,
    thinking: String,
    tools: Vec<ToolRow>,
    notes: Vec<String>,
}

/// Build the rounds the document is made of.
///
/// Messages and events are separate ledgers with separate sequence counters, so
/// they cannot be merged by `seq`. `run_id` is the join that does work: every
/// user message names the run it started, and every event names the run that
/// produced it. A run whose prompt never became a message (a failed start) is
/// still kept, with the prompt the ledger recorded.
fn turns(
    messages: &[Message],
    runs: &[Run],
    events: &[RunEvent],
    options: &ExportOptions,
) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    let mut by_run: std::collections::HashMap<String, usize> = std::collections::HashMap::new();

    for message in messages {
        match message.role {
            Role::User => {
                if let Some(run_id) = &message.run_id {
                    by_run.insert(run_id.clone(), out.len());
                }
                out.push(Turn {
                    at: message.created_at.clone(),
                    role: Role::User,
                    run: None,
                    prompt: Some(message.clone()),
                    reply: None,
                    thinking: String::new(),
                    tools: Vec::new(),
                    notes: Vec::new(),
                });
            }
            Role::Assistant => {
                if let Some(index) = message
                    .run_id
                    .as_ref()
                    .and_then(|run_id| by_run.get(run_id))
                {
                    out[*index].reply = Some(message.clone());
                    continue;
                }
                out.push(Turn {
                    at: message.created_at.clone(),
                    role: Role::Assistant,
                    run: None,
                    prompt: None,
                    reply: Some(message.clone()),
                    thinking: String::new(),
                    tools: Vec::new(),
                    notes: Vec::new(),
                });
            }
            // A system or tool row is transcript content too; it is kept where
            // it sits, as a stand-alone block.
            Role::System | Role::Tool => out.push(Turn {
                at: message.created_at.clone(),
                role: message.role,
                run: None,
                prompt: Some(message.clone()),
                reply: None,
                thinking: String::new(),
                tools: Vec::new(),
                notes: Vec::new(),
            }),
        }
    }

    for run in runs {
        match by_run.get(&run.id) {
            Some(index) => out[*index].run = Some(run.clone()),
            None => out.push(Turn {
                at: run.started_at.clone(),
                role: Role::Assistant,
                run: Some(run.clone()),
                prompt: None,
                reply: None,
                thinking: String::new(),
                tools: Vec::new(),
                notes: Vec::new(),
            }),
        }
    }

    let run_ids: Vec<Option<String>> = out
        .iter()
        .map(|turn| turn.run.as_ref().map(|run| run.id.clone()))
        .collect();
    for (index, turn) in out.iter_mut().enumerate() {
        let Some(run_id) = run_ids[index].clone() else {
            continue;
        };
        if options.include_thinking {
            turn.thinking = thinking(&run_id, events);
        }
        if options.include_tools {
            turn.tools = tool_rows(&run_id, events);
        }
        for event in events.iter().filter(|event| event.run_id == run_id) {
            match event.kind {
                EventKind::Error => {
                    if let Some(text) = first_text(&event.payload, &["message", "error", "reason"]) {
                        turn.notes.push(text);
                    }
                }
                EventKind::Compacted => turn.notes.push("上下文已压缩".to_string()),
                EventKind::Aborted => turn.notes.push("本轮被中止".to_string()),
                _ => {}
            }
        }
    }
    out
}

/// Reasoning is streamed as deltas; the export wants the paragraph.
fn thinking(run_id: &str, events: &[RunEvent]) -> String {
    let mut out = String::new();
    for event in events {
        if event.run_id != run_id || event.kind != EventKind::Thinking {
            continue;
        }
        if let Some(delta) = event.payload.get("delta").and_then(serde_json::Value::as_str) {
            out.push_str(delta);
        }
    }
    out.trim().to_string()
}

/// Pair every tool call in one run with its result, in ledger order.
fn tool_rows(run_id: &str, events: &[RunEvent]) -> Vec<ToolRow> {
    let mut rows: Vec<ToolRow> = Vec::new();
    for event in events.iter().filter(|event| event.run_id == run_id) {
        match event.kind {
            EventKind::ToolCall => {
                let tool = event
                    .payload
                    .get("tool")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let args = event
                    .payload
                    .get("args")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                rows.push(ToolRow {
                    label: label_for(&tool, &args),
                    args: (!args.is_null())
                        .then(|| serde_json::to_string_pretty(&args).unwrap_or_default()),
                    tool,
                    ok: None,
                    output: None,
                });
            }
            EventKind::ToolResult => {
                let tool = event
                    .payload
                    .get("tool")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                // Results can arrive out of order; the name is what pairs them.
                let index = rows
                    .iter()
                    .rposition(|row| row.ok.is_none() && row.tool == tool);
                if let Some(index) = index {
                    rows[index].ok = event
                        .payload
                        .get("ok")
                        .and_then(serde_json::Value::as_bool);
                    let mut output = first_text(&event.payload, &["output"]).unwrap_or_default();
                    let images = event
                        .payload
                        .get("images")
                        .and_then(serde_json::Value::as_array)
                        .map_or(0, Vec::len);
                    if images > 0 {
                        if !output.is_empty() {
                            output.push('\n');
                        }
                        output.push_str(&format!("[{images} 张图片]"));
                    }
                    if !output.is_empty() {
                        rows[index].output = Some(output);
                    }
                }
            }
            _ => {}
        }
    }
    rows
}

/// The first non-empty string among `keys`.
fn first_text(payload: &serde_json::Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = payload.get(key).and_then(serde_json::Value::as_str)
            && !text.trim().is_empty()
        {
            return Some(text.to_string());
        }
    }
    None
}

/// Render one conversation. Returns the file name to use, the bytes and counts.
#[must_use]
pub fn render(
    session: &SessionSummary,
    messages: &[Message],
    runs: &[Run],
    events: &[RunEvent],
    options: &ExportOptions,
) -> (String, String, RenderStats) {
    let turns = turns(messages, runs, events, options);
    let stats = RenderStats {
        messages: messages.len(),
        runs: runs.len(),
        tool_rows: turns.iter().map(|turn| turn.tools.len()).sum(),
        thinking_turns: turns
            .iter()
            .filter(|turn| !turn.thinking.trim().is_empty())
            .count(),
    };
    let file_name = format!(
        "{}.{}",
        sanitize(&format!("{}-{}", session.title, &session.id)),
        options.format.extension()
    );
    let content = match options.format {
        ExportFormat::Html => html(session, &turns, &stats),
        ExportFormat::Markdown => markdown(session, &turns, &stats),
        ExportFormat::Json => json(session, messages, runs, events, &turns, &stats, options),
    };
    (file_name, content, stats)
}

/// Render a message as HTML.
///
/// The runtime writes Markdown — headings, tables, fenced code — and an export
/// that shows it as literal asterisks is a transcript, not a snapshot. This is
/// a deliberately small renderer: the constructs the assistants actually emit,
/// everything escaped before a tag is emitted, and any URL that is not `http(s)`
/// or `mailto` left as text. Anything unrecognised falls through as a paragraph,
/// so the words are never lost to a parse failure.
fn html_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out = String::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let raw = lines[index];
        let line = raw.trim_end();

        // Fenced code: the body is copied verbatim, only escaped.
        if let Some(language) = fence_start(line) {
            flush_paragraph(&mut out, &mut paragraph);
            index += 1;
            let mut body: Vec<&str> = Vec::new();
            while index < lines.len() && !lines[index].trim_start().starts_with("```") {
                body.push(lines[index]);
                index += 1;
            }
            index += 1; // the closing fence
            out.push_str("<pre><code");
            if !language.is_empty() {
                let _ = write!(out, " class=\"language-{}\"", escape_html(&language));
            }
            out.push('>');
            out.push_str(&escape_html(&body.join("\n")));
            out.push_str("</code></pre>\n");
            continue;
        }

        if line.trim().is_empty() {
            flush_paragraph(&mut out, &mut paragraph);
            index += 1;
            continue;
        }

        if is_rule(line) {
            flush_paragraph(&mut out, &mut paragraph);
            out.push_str("<hr>\n");
            index += 1;
            continue;
        }

        if let Some((level, title)) = heading(line) {
            flush_paragraph(&mut out, &mut paragraph);
            let _ = writeln!(out, "<h{level}>{}</h{level}>", inline(title));
            index += 1;
            continue;
        }

        if line.trim_start().starts_with('>') {
            flush_paragraph(&mut out, &mut paragraph);
            let mut quoted: Vec<String> = Vec::new();
            while index < lines.len() && lines[index].trim_start().starts_with('>') {
                let text = lines[index].trim_start().trim_start_matches('>');
                quoted.push(inline(text.strip_prefix(' ').unwrap_or(text)));
                index += 1;
            }
            out.push_str("<blockquote>");
            out.push_str(&quoted.join("<br>"));
            out.push_str("</blockquote>\n");
            continue;
        }

        if let Some(kind) = list_marker(line) {
            flush_paragraph(&mut out, &mut paragraph);
            let tag = if kind == "ol" { "ol" } else { "ul" };
            let _ = writeln!(out, "<{tag}>");
            while index < lines.len() {
                let Some(next) = list_marker(lines[index]) else {
                    break;
                };
                if next != kind {
                    break;
                }
                let body = list_text(lines[index]);
                let _ = writeln!(out, "<li>{}</li>", inline(body));
                index += 1;
            }
            let _ = writeln!(out, "</{tag}>");
            continue;
        }

        // A table is a header row followed by a `---|---` separator.
        if line.contains('|') && index + 1 < lines.len() && is_table_separator(lines[index + 1]) {
            flush_paragraph(&mut out, &mut paragraph);
            out.push_str("<table>\n<thead><tr>");
            for cell in table_cells(line) {
                let _ = write!(out, "<th>{}</th>", inline(&cell));
            }
            out.push_str("</tr></thead>\n<tbody>\n");
            index += 2;
            while index < lines.len() && lines[index].contains('|') && !lines[index].trim().is_empty() {
                out.push_str("<tr>");
                for cell in table_cells(lines[index]) {
                    let _ = write!(out, "<td>{}</td>", inline(&cell));
                }
                out.push_str("</tr>\n");
                index += 1;
            }
            out.push_str("</tbody>\n</table>\n");
            continue;
        }

        paragraph.push(raw);
        index += 1;
    }
    flush_paragraph(&mut out, &mut paragraph);
    out
}

fn flush_paragraph(out: &mut String, paragraph: &mut Vec<&str>) {
    if paragraph.is_empty() {
        return;
    }
    out.push_str("<p>");
    for (index, line) in paragraph.iter().enumerate() {
        if index > 0 {
            out.push_str("<br>");
        }
        out.push_str(&inline(line));
    }
    out.push_str("</p>\n");
    paragraph.clear();
}

/// The language of an opening fence, if this line is one.
fn fence_start(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix("```")?;
    if rest.contains('`') {
        return None;
    }
    Some(rest.trim().split_whitespace().next().unwrap_or("").to_string())
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.chars().take_while(|ch| *ch == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = trimmed[level..].strip_prefix(' ')?;
    Some((level, rest))
}

fn is_rule(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= 3
        && (trimmed.chars().all(|ch| ch == '-')
            || trimmed.chars().all(|ch| ch == '*')
            || trimmed.chars().all(|ch| ch == '_'))
}

fn list_marker(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    for marker in ["- ", "* ", "+ "] {
        if trimmed.starts_with(marker) {
            return Some("ul");
        }
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && trimmed[digits..].starts_with(". ") {
        return Some("ol");
    }
    None
}

fn list_text(line: &str) -> &str {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")).or_else(|| trimmed.strip_prefix("+ ")) {
        return rest;
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    trimmed[digits..].strip_prefix(". ").unwrap_or(trimmed)
}

fn is_table_separator(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.contains('|')
        && trimmed
            .chars()
            .all(|ch| matches!(ch, '|' | '-' | ':' | ' ' | '\t'))
        && trimmed.contains('-')
}

fn table_cells(line: &str) -> Vec<String> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|cell| cell.trim().to_string())
        .collect()
}

/// Inline spans: code, links, bold, italic — in that order, with code protected
/// from the others while they are applied.
fn inline(text: &str) -> String {
    let escaped = escape_html(text);
    let mut code: Vec<String> = Vec::new();
    let mut protected = String::new();
    let mut rest = escaped.as_str();
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else {
            break;
        };
        protected.push_str(&rest[..open]);
        protected.push_str(&format!("\u{1}{}\u{1}", code.len()));
        code.push(after[..close].to_string());
        rest = &after[close + 1..];
    }
    protected.push_str(rest);

    let linked = links(&protected);
    let bold = wrap(&linked, "**", "strong");
    let italic = wrap(&bold, "*", "em");
    let mut out = italic;
    for (index, body) in code.iter().enumerate() {
        out = out.replace(&format!("\u{1}{index}\u{1}"), &format!("<code>{body}</code>"));
    }
    out
}

fn wrap(text: &str, marker: &str, tag: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find(marker) {
        let after = &rest[open + marker.len()..];
        let Some(close) = after.find(marker) else {
            break;
        };
        if close == 0 {
            out.push_str(&rest[..open + marker.len()]);
            rest = after;
            continue;
        }
        out.push_str(&rest[..open]);
        let _ = write!(out, "<{tag}>{}</{tag}>", &after[..close]);
        rest = &after[close + marker.len()..];
    }
    out.push_str(rest);
    out
}

/// Markdown links, with the scheme allowlisted. The input is already escaped,
/// so a `"` in a URL cannot break out of the attribute.
fn links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|offset| open + offset) else {
            out.push_str(&rest[..open + 1]);
            rest = &rest[open + 1..];
            continue;
        };
        let Some(end) = rest[close + 2..].find(')').map(|offset| close + 2 + offset) else {
            out.push_str(&rest[..open + 1]);
            rest = &rest[open + 1..];
            continue;
        };
        let label = &rest[open + 1..close];
        let url = &rest[close + 2..end];
        let allowed = url.starts_with("http://")
            || url.starts_with("https://")
            || url.starts_with("mailto:");
        if !allowed {
            out.push_str(&rest[..open + 1]);
            rest = &rest[open + 1..];
            continue;
        }
        out.push_str(&rest[..open]);
        let _ = write!(
            out,
            "<a href=\"{url}\" target=\"_blank\" rel=\"noreferrer noopener\">{label}</a>"
        );
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

const EXPORT_CSS: &str = r##"
*{box-sizing:border-box}
:root{color-scheme:light dark;--bg:#fff;--fg:#17181c;--muted:#6b7280;--line:#e6e8ec;--card:#f7f8fa;--accent:#3b6ef5;--ok:#1f7a3d;--bad:#b3261e;--mono:ui-monospace,SFMono-Regular,"SF Mono",Menlo,Consolas,monospace}
@media (prefers-color-scheme:dark){:root{--bg:#17181c;--fg:#e8eaf0;--muted:#9aa2b1;--line:#2b2e37;--card:#1e2027;--accent:#8aa9ff;--ok:#6fcf97;--bad:#ff8a80}}
html,body{margin:0;background:var(--bg);color:var(--fg)}
body{font:15px/1.75 -apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Hiragino Sans GB","Microsoft YaHei",sans-serif;padding:56px 24px 96px}
main{max-width:860px;margin:0 auto}
h1{font-size:26px;line-height:1.3;margin:0 0 10px;letter-spacing:-.01em}
.meta{margin:0;color:var(--muted);font-size:13px}
.meta code{font-family:var(--mono);font-size:12px}
.transcript{margin-top:36px;display:flex;flex-direction:column;gap:28px}
.turn{border:1px solid var(--line);border-radius:14px;background:var(--card);padding:20px 22px}
.turn>header{display:flex;align-items:baseline;gap:10px;margin-bottom:14px}
.turn>header h2{font-size:12px;letter-spacing:.08em;text-transform:uppercase;color:var(--muted);margin:0;font-weight:600}
.turn time{font-family:var(--mono);font-size:12px;color:var(--muted);margin-left:auto}
.msg{display:grid;grid-template-columns:62px minmax(0,1fr);gap:14px;padding:10px 0}
.who{font-size:12px;font-weight:600;color:var(--muted);padding-top:5px}
.text{white-space:pre-wrap;overflow-wrap:anywhere}
.text h1,.text h2,.text h3,.text h4{color:var(--fg);text-transform:none;letter-spacing:0;line-height:1.4;margin:16px 0 8px;font-weight:650}
.text h1{font-size:20px}.text h2{font-size:17px}.text h3{font-size:15.5px}.text h4{font-size:14.5px}
.text p{margin:0 0 10px}
.text p:last-child{margin-bottom:0}
.text ul,.text ol{margin:8px 0 12px;padding-left:22px}
.text li{margin:3px 0}
.text blockquote{margin:10px 0;padding:6px 12px;border-left:2px solid var(--accent);color:var(--muted)}
.text code{font-family:var(--mono);font-size:12.5px;background:color-mix(in oklab,var(--fg) 7%,transparent);border-radius:4px;padding:1px 5px}
.text pre code{background:transparent;padding:0}
.text table{border-collapse:collapse;margin:12px 0;width:100%;font-size:13.5px}
.text th,.text td{border:1px solid var(--line);padding:6px 10px;text-align:left;vertical-align:top}
.text th{background:color-mix(in oklab,var(--fg) 5%,transparent);font-weight:600}
.text hr{border:0;border-top:1px solid var(--line);margin:16px 0}
.text a{color:var(--accent)}
.user .text{background:color-mix(in oklab,var(--accent) 8%,transparent);border-radius:10px;padding:10px 14px}
.msg.system .text{color:var(--muted);font-size:13.5px}
details{margin:10px 0 10px 76px;border-left:2px solid var(--line);padding:2px 0 2px 14px}
summary{cursor:pointer;color:var(--muted);font-size:13px;font-weight:500}
summary::marker{color:var(--accent)}
details .body{margin-top:10px;white-space:pre-wrap;overflow-wrap:anywhere;font-size:14px}
pre{margin:8px 0 0;padding:10px 12px;background:color-mix(in oklab,var(--fg) 5%,transparent);border-radius:8px;font:12.5px/1.6 var(--mono);white-space:pre-wrap;overflow-wrap:anywhere}
.tool{border-left-color:var(--accent)}
.tool-head{display:flex;align-items:center;flex-wrap:wrap;gap:8px;font-size:13px}
.tool-head code{font-family:var(--mono);font-size:12.5px;font-weight:600}
.tool-head .label{color:var(--muted);overflow-wrap:anywhere}
.state{font-size:11px;border-radius:999px;padding:0 7px;border:1px solid var(--line);color:var(--muted)}
.state.ok{color:var(--ok)}.state.bad{color:var(--bad)}
.note{margin:8px 0 8px 76px;font-size:13px;color:var(--muted)}
footer{margin-top:44px;color:var(--muted);font-size:12px;text-align:center}
@media print{body{padding:0}.turn{break-inside:avoid;background:transparent}}
"##;

fn html(session: &SessionSummary, turns: &[Turn], stats: &RenderStats) -> String {
    let mut out = String::new();
    out.push_str("<!doctype html>\n<html lang=\"zh\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    let _ = writeln!(out, "<title>{}</title>", escape_html(&session.title));
    out.push_str("<style>");
    out.push_str(EXPORT_CSS);
    out.push_str("</style>\n</head>\n<body>\n<main>\n<header>\n");
    let _ = writeln!(out, "<h1>{}</h1>", escape_html(&session.title));
    let _ = writeln!(
        out,
        "<p class=\"meta\">{} · {} · {} 轮 · {} 条消息 · {} 次工具调用</p>",
        escape_html(&session.runtime_id),
        escape_html(&session.model),
        stats.runs,
        stats.messages,
        stats.tool_rows
    );
    let _ = writeln!(
        out,
        "<p class=\"meta\">创建 {} · 更新 {}</p>",
        escape_html(&session.created_at),
        escape_html(&session.updated_at)
    );
    if !session.project_path.trim().is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"meta\">项目 <code>{}</code></p>",
            escape_html(&session.project_path)
        );
    }
    out.push_str("</header>\n<section class=\"transcript\">\n");

    for (index, turn) in turns.iter().enumerate() {
        out.push_str("<article class=\"turn\">\n<header>");
        let _ = writeln!(out, "<h2>第 {} 轮</h2>", index + 1);
        let _ = writeln!(
            out,
            "<time datetime=\"{0}\">{0}</time></header>",
            escape_html(&turn.at)
        );

        if let Some(prompt) = prompt(turn) {
            let class = if turn.role == Role::User { "user" } else { "system" };
            let _ = writeln!(
                out,
                "<section class=\"msg {class}\"><div class=\"who\">{}</div><div class=\"text\">{}</div></section>",
                who(turn.role),
                html_text(prompt)
            );
        }

        if !turn.thinking.is_empty() {
            let _ = writeln!(
                out,
                "<details class=\"think\" open><summary>思考过程 · {} 字</summary><div class=\"body\">{}</div></details>",
                turn.thinking.chars().count(),
                escape_html(&turn.thinking)
            );
        }

        if !turn.tools.is_empty() {
            let _ = writeln!(
                out,
                "<details class=\"tool\" open><summary>工具调用 · {}</summary>",
                turn.tools.len()
            );
            for row in &turn.tools {
                let (state, class) = match row.ok {
                    Some(true) => ("完成", "ok"),
                    Some(false) => ("失败", "bad"),
                    None => ("无结果", ""),
                };
                let _ = writeln!(
                    out,
                    "<div class=\"tool-head\"><code>{}</code><span class=\"state {}\">{}</span><span class=\"label\">{}</span></div>",
                    escape_html(&row.tool),
                    class,
                    state,
                    escape_html(&row.label)
                );
                if let Some(args) = &row.args {
                    let _ = writeln!(out, "<pre>{}</pre>", escape_html(args));
                }
                if let Some(output) = &row.output {
                    let _ = writeln!(out, "<pre>{}</pre>", escape_html(output));
                }
            }
            out.push_str("</details>\n");
        }

        for note in &turn.notes {
            let _ = writeln!(out, "<p class=\"note\">{}</p>", escape_html(note));
        }

        if let Some(reply) = &turn.reply
            && !reply.text.trim().is_empty()
        {
            let _ = writeln!(
                out,
                "<section class=\"msg assistant\"><div class=\"who\">Anvil</div><div class=\"text\">{}</div></section>",
                html_text(&reply.text)
            );
        }
        out.push_str("</article>\n");
    }

    out.push_str("</section>\n");
    let _ = writeln!(
        out,
        "<footer>Anvil 导出的会话快照 · {} 轮对话</footer>",
        turns.len()
    );
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

/// Who the opening block belongs to. "Anvil" is the product name, not copy.
fn who(role: Role) -> &'static str {
    match role {
        Role::User => "你",
        Role::System => "系统",
        Role::Tool => "工具",
        Role::Assistant => "Anvil",
    }
}

/// The question a round started from: its message, or the run's own prompt when
/// the message was never written.
fn prompt(turn: &Turn) -> Option<&str> {
    turn.prompt
        .as_ref()
        .map(|message| message.text.as_str())
        .or_else(|| turn.run.as_ref().map(|run| run.prompt.as_str()))
        .filter(|text| !text.trim().is_empty())
}

fn markdown(session: &SessionSummary, turns: &[Turn], stats: &RenderStats) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", session.title);
    let _ = writeln!(
        out,
        "> {} · {} · {} 轮 · {} 条消息 · {} 次工具调用\n",
        session.runtime_id, session.model, stats.runs, stats.messages, stats.tool_rows
    );
    let _ = writeln!(
        out,
        "> 创建 {} · 更新 {}\n",
        session.created_at, session.updated_at
    );
    if !session.project_path.trim().is_empty() {
        let _ = writeln!(out, "> 项目 `{}`\n", session.project_path);
    }

    for (index, turn) in turns.iter().enumerate() {
        let _ = writeln!(out, "## 第 {} 轮 · {}\n", index + 1, turn.at);

        if let Some(prompt) = prompt(turn) {
            let _ = writeln!(out, "**{}**\n", who(turn.role));
            // Quoted so a message that itself starts with `#` cannot restructure
            // the document around it.
            for line in prompt.lines() {
                let _ = writeln!(out, "> {line}");
            }
            out.push('\n');
        }

        if !turn.thinking.is_empty() {
            out.push_str("<details>\n<summary>思考过程 · ");
            let _ = writeln!(out, "{} 字</summary>\n", turn.thinking.chars().count());
            out.push_str(&turn.thinking);
            out.push_str("\n\n</details>\n\n");
        }

        if !turn.tools.is_empty() {
            out.push_str("<details>\n<summary>工具调用 · ");
            let _ = writeln!(out, "{}</summary>\n", turn.tools.len());
            for row in &turn.tools {
                let state = match row.ok {
                    Some(true) => "完成",
                    Some(false) => "失败",
                    None => "无结果",
                };
                let _ = writeln!(out, "**`{}`** · {} · `{}`", row.tool, state, row.label);
                if let Some(args) = &row.args {
                    let marks = fence(args);
                    let _ = writeln!(out, "\n参数：\n\n{marks}json\n{args}\n{marks}\n");
                }
                if let Some(output) = &row.output {
                    let marks = fence(output);
                    let _ = writeln!(out, "\n输出：\n\n{marks}text\n{output}\n{marks}\n");
                }
                out.push('\n');
            }
            out.push_str("</details>\n\n");
        }

        for note in &turn.notes {
            let _ = writeln!(out, "> _{note}_\n");
        }

        if let Some(reply) = &turn.reply
            && !reply.text.trim().is_empty()
        {
            out.push_str("**Anvil**\n\n");
            out.push_str(&reply.text);
            out.push_str("\n\n");
        }
    }
    out
}

/// A fence longer than any backtick run in `text`, so the body cannot end it.
fn fence(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for ch in text.chars() {
        if ch == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(longest.max(2) + 1)
}

fn json(
    session: &SessionSummary,
    messages: &[Message],
    runs: &[Run],
    events: &[RunEvent],
    turns: &[Turn],
    stats: &RenderStats,
    options: &ExportOptions,
) -> String {
    let kept_events: Vec<serde_json::Value> = events
        .iter()
        .filter(|event| match event.kind {
            EventKind::Thinking => options.include_thinking,
            EventKind::ToolCall | EventKind::ToolResult => options.include_tools,
            _ => true,
        })
        .map(|event| {
            serde_json::json!({
                "seq": event.seq,
                "runId": event.run_id,
                "kind": event.kind.as_str(),
                "at": event.at,
                "payload": event.payload,
            })
        })
        .collect();

    let payload = serde_json::json!({
        "format": "anvil-session-export",
        "version": 2,
        "session": {
            "id": session.id,
            "title": session.title,
            "runtimeId": session.runtime_id,
            "model": session.model,
            "projectPath": session.project_path,
            "createdAt": session.created_at,
            "updatedAt": session.updated_at,
        },
        "options": {
            "includeTools": options.include_tools,
            "includeThinking": options.include_thinking,
        },
        "stats": {
            "messages": stats.messages,
            "turns": turns.len(),
            "runs": stats.runs,
            "toolCalls": stats.tool_rows,
            "thinkingTurns": stats.thinking_turns,
        },
        "turns": turns.iter().enumerate().map(|(index, turn)| serde_json::json!({
            "index": index + 1,
            "at": turn.at,
            "runId": turn.run.as_ref().map(|run| run.id.clone()),
            "status": turn.run.as_ref().map(|run| run.status.as_str()),
            "startedAt": turn.run.as_ref().map(|run| run.started_at.clone()),
            "endedAt": turn.run.as_ref().and_then(|run| run.ended_at.clone()),
            "error": turn.run.as_ref().and_then(|run| run.error.clone()),
            "prompt": prompt(turn),
            "thinking": (!turn.thinking.is_empty()).then(|| turn.thinking.clone()),
            "notes": turn.notes,
            "tools": turn.tools.iter().map(|row| serde_json::json!({
                "tool": row.tool,
                "label": row.label,
                "ok": row.ok,
                "args": row.args,
                "output": row.output,
            })).collect::<Vec<_>>(),
            "reply": turn.reply.as_ref().map(|message| serde_json::json!({
                "text": message.text,
                "createdAt": message.created_at,
            })),
        })).collect::<Vec<_>>(),
        "messages": messages.iter().map(|message| serde_json::json!({
            "seq": message.seq,
            "role": message.role.as_str(),
            "text": message.text,
            "createdAt": message.created_at,
            "runId": message.run_id,
            "meta": message.meta,
        })).collect::<Vec<_>>(),
        "runs": runs.iter().map(|run| serde_json::json!({
            "id": run.id,
            "status": run.status.as_str(),
            "prompt": run.prompt,
            "startedAt": run.started_at,
            "endedAt": run.ended_at,
            "error": run.error,
        })).collect::<Vec<_>>(),
        "events": kept_events,
    });
    format!(
        "{}\n",
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into())
    )
}

/// Write inside `root`, atomically, and only over an existing file when the
/// caller said so.
pub fn write(root: &Path, file_name: &str, content: &str, overwrite: bool) -> Result<PathBuf> {
    if file_name.trim().is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains("..")
        || file_name.starts_with('.')
    {
        return Err(Error::Rejected(format!(
            "export name {file_name:?} is not a plain file name"
        )));
    }
    std::fs::create_dir_all(root)?;
    let root = std::fs::canonicalize(root)?;
    let target = root.join(file_name);
    if target.exists() && !overwrite {
        return Err(Error::Rejected(format!(
            "{file_name} already exists; confirm the overwrite"
        )));
    }

    // The bytes land beside the target first, so an interrupted write leaves a
    // `.part` file rather than a document that looks finished.
    let temp = root.join(format!(".{file_name}.part"));
    let _ = std::fs::remove_file(&temp);
    if let Err(error) = std::fs::write(&temp, content) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    // Every step after the temporary write can fail (a target that is a
    // directory, a locked file, a full disk), and every one of them must take
    // the temporary file with it: a `.part` left behind is exactly the
    // half-written export this function exists to prevent.
    let renamed = (|| -> std::io::Result<()> {
        if target.exists() {
            // Windows refuses to rename onto an existing file; the overwrite was
            // already confirmed above, so removing first is the explicit act.
            std::fs::remove_file(&target)?;
        }
        std::fs::rename(&temp, &target)
    })();
    if let Err(error) = renamed {
        let _ = std::fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(target)
}

/// SHA-256 of the bytes, lowercase hex.
#[must_use]
pub fn digest(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let bytes = hasher.finalize();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// HTML escaping. Every character that can end a text node or an attribute is
/// replaced; the export never contains an executable `<script>`.
#[must_use]
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// A file name that survives every filesystem the app ships on.
fn sanitize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else if ch.is_whitespace() {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches(['-', '.']).to_string();
    if trimmed.is_empty() {
        "session".into()
    } else if trimmed.chars().count() > 80 {
        trimmed.chars().take(80).collect()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Role, RunStatus};

    fn root(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(".tmp")
            .join("test")
            .join("export")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn session() -> SessionSummary {
        SessionSummary {
            id: "pi-1".into(),
            runtime_id: "pi".into(),
            title: "Weekly <script>alert(1)</script> report".into(),
            status: crate::model::SessionStatus::Idle,
            native_id: "n1".into(),
            model: "auto/gpt-5.6-sol".into(),
            project_path: "D:\\work".into(),
            parent_id: String::new(),
            branch_at: 0,
            allow_tools: true,
            tools: vec!["write".into()],
            pinned: false,
            archived: false,
            message_count: 2,
            created_at: "2026-11-13T00:00:00Z".into(),
            updated_at: "2026-11-13T00:00:00Z".into(),
            preview: String::new(),
            ..Default::default()
        }
    }

    fn messages() -> Vec<Message> {
        vec![
            Message {
                id: "m1".into(),
                session_id: "pi-1".into(),
                run_id: Some("pi-1:r1".into()),
                role: Role::User,
                text: "check <b>this</b> & that".into(),
                seq: 1,
                created_at: "2026-11-13T00:00:00Z".into(),
                meta: None,
            },
            Message {
                id: "m2".into(),
                session_id: "pi-1".into(),
                run_id: Some("pi-1:r1".into()),
                role: Role::Assistant,
                text: "done: <script>alert(1)</script>".into(),
                seq: 2,
                created_at: "2026-11-13T00:00:01Z".into(),
                meta: None,
            },
        ]
    }

    fn runs() -> Vec<Run> {
        vec![Run {
            id: "pi-1:r1".into(),
            session_id: "pi-1".into(),
            status: RunStatus::Completed,
            started_at: "2026-11-13T00:00:00Z".into(),
            ended_at: Some("2026-11-13T00:00:01Z".into()),
            error: None,
            prompt: "check".into(),
        }]
    }

    fn events() -> Vec<RunEvent> {
        vec![
            RunEvent::new(
                "pi-1",
                "pi-1:r1",
                1,
                EventKind::ToolCall,
                serde_json::json!({
                    "tool": "write",
                    "args": { "path": "out/report.md", "secret": "sk-live-DEADBEEF" }
                }),
            ),
            RunEvent::new(
                "pi-1",
                "pi-1:r1",
                2,
                EventKind::ToolResult,
                serde_json::json!({ "tool": "write", "ok": true }),
            ),
        ]
    }

    fn options(format: ExportFormat) -> ExportOptions {
        ExportOptions {
            format,
            include_tools: false,
            include_thinking: true,
            overwrite: false,
        }
    }

    #[test]
    fn html_escapes_every_dangerous_character() {
        let (_, content, _) = render(
            &session(),
            &messages(),
            &runs(),
            &events(),
            &options(ExportFormat::Html),
        );
        assert!(content.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!content.contains("<script>"), "{content}");
        assert!(content.contains("&amp; that"));
    }

    #[test]
    fn the_snapshot_renders_the_markdown_the_model_wrote() {
        let html = html_text(
            "## 渠道 ROI\n\n本周 **2.41**，环比 +8.6%。\n\n             | 渠道 | 本周 |\n|---|---|\n| 搜索 | 3.12 |\n\n             ```js\nconst a = 1 < 2\n```\n\n[t](https://example.com)",
        );
        assert!(html.contains("<h2>渠道 ROI</h2>"), "{html}");
        assert!(html.contains("<strong>2.41</strong>"), "{html}");
        assert!(html.contains("<table>"), "{html}");
        assert!(html.contains("<td>3.12</td>"), "{html}");
        assert!(html.contains("class=\"language-js\""), "{html}");
        assert!(html.contains("const a = 1 &lt; 2"), "{html}");
        assert!(
            html.contains("href=\"https://example.com\""),
            "{html}"
        );
    }

    #[test]
    fn a_link_the_renderer_cannot_vouch_for_stays_text() {
        let html = html_text("[x](javascript:alert(1))");
        assert!(!html.contains("<a "), "{html}");
        assert!(html.contains("javascript:alert(1)"), "{html}");
    }

    #[test]
    fn markdown_and_json_keep_the_words_untouched() {
        let (_, md, _) = render(
            &session(),
            &messages(),
            &runs(),
            &events(),
            &options(ExportFormat::Markdown),
        );
        assert!(md.contains("done: <script>alert(1)</script>"));
        let (_, json, stats) = render(
            &session(),
            &messages(),
            &runs(),
            &events(),
            &options(ExportFormat::Json),
        );
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("json");
        assert_eq!(
            parsed["messages"][1]["text"],
            "done: <script>alert(1)</script>"
        );
        assert_eq!(stats.messages, 2);
        assert_eq!(stats.runs, 1);
    }

    #[test]
    fn tool_arguments_stay_private_unless_asked_for() {
        let (_, hidden, stats) = render(
            &session(),
            &messages(),
            &runs(),
            &events(),
            &options(ExportFormat::Json),
        );
        assert_eq!(stats.tool_rows, 0);
        assert!(!hidden.contains("DEADBEEF"), "{hidden}");
        let asked = ExportOptions {
            include_tools: true,
            ..options(ExportFormat::Json)
        };
        let (_, shown, stats) = render(&session(), &messages(), &runs(), &events(), &asked);
        assert_eq!(stats.tool_rows, 1);
        // The label is the path; the free-form arguments — which may hold a
        // token — only travel when the caller explicitly asked for tools.
        assert!(shown.contains("out/report.md"));
        assert!(shown.contains("DEADBEEF"), "opt-in includes the argument");
    }

    #[test]
    fn thinking_is_exported_unless_it_is_switched_off() {
        let mut all = events();
        all.insert(
            0,
            RunEvent::new(
                "pi-1",
                "pi-1:r1",
                7,
                EventKind::Thinking,
                serde_json::json!({ "delta": "先读" }),
            ),
        );
        all.insert(
            1,
            RunEvent::new(
                "pi-1",
                "pi-1:r1",
                8,
                EventKind::Thinking,
                serde_json::json!({ "delta": "文件" }),
            ),
        );
        let (_, md, stats) = render(
            &session(),
            &messages(),
            &runs(),
            &all,
            &options(ExportFormat::Markdown),
        );
        // Deltas are stitched back into the paragraph the model thought.
        assert!(md.contains("先读文件"), "{md}");
        assert_eq!(stats.thinking_turns, 1);
        let quiet = ExportOptions {
            include_thinking: false,
            ..options(ExportFormat::Markdown)
        };
        let (_, without, stats) = render(&session(), &messages(), &runs(), &all, &quiet);
        assert!(!without.contains("先读文件"));
        assert_eq!(stats.thinking_turns, 0);
    }

    #[test]
    fn tool_output_is_kept_and_a_body_cannot_end_its_own_fence() {
        let mut all = events();
        all.push(RunEvent::new(
            "pi-1",
            "pi-1:r1",
            9,
            EventKind::ToolCall,
            serde_json::json!({ "tool": "bash", "args": { "command": "node -e 1" } }),
        ));
        all.push(RunEvent::new(
            "pi-1",
            "pi-1:r1",
            10,
            EventKind::ToolResult,
            serde_json::json!({
                "tool": "bash",
                "ok": true,
                "output": "code://n```js\nconsole.log(1)\n```\n"
            }),
        ));
        let asked = ExportOptions {
            include_tools: true,
            ..options(ExportFormat::Markdown)
        };
        let (_, md, stats) = render(&session(), &messages(), &runs(), &all, &asked);
        assert_eq!(stats.tool_rows, 2);
        assert!(md.contains("console.log(1)"), "{md}");
        // The body uses three backticks inside; the fence must outlive them.
        assert!(md.contains("````text"), "{md}");

        let (_, html, _) = render(
            &session(),
            &messages(),
            &runs(),
            &all,
            &ExportOptions {
                include_tools: true,
                ..options(ExportFormat::Html)
            },
        );
        assert!(html.contains("<details class=\"tool\" open>"));
        assert!(html.contains("console.log(1)"));
    }

    #[test]
    fn the_file_name_is_plain_and_the_extension_follows_the_format() {
        let (name, _, _) = render(
            &session(),
            &messages(),
            &runs(),
            &events(),
            &options(ExportFormat::Markdown),
        );
        assert!(name.ends_with(".md"), "{name}");
        assert!(!name.contains('<'));
        assert!(!name.contains(' '));
    }

    #[test]
    fn an_existing_file_needs_an_explicit_overwrite() {
        let dir = root("overwrite");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("a.md"), "old").expect("seed");
        let error = write(&dir, "a.md", "new", false).expect_err("refused");
        assert_eq!(error.code(), "rejected");
        assert_eq!(
            std::fs::read_to_string(dir.join("a.md")).expect("read"),
            "old"
        );
        let path = write(&dir, "a.md", "new", true).expect("overwrite");
        assert_eq!(std::fs::read_to_string(path).expect("read"), "new");
    }

    #[test]
    fn a_name_with_a_separator_is_refused_instead_of_joined() {
        let dir = root("escape");
        for name in ["../outside.md", "sub/a.md", "a\\b.md", ".hidden"] {
            let error = write(&dir, name, "x", true).expect_err("refused");
            assert_eq!(error.code(), "rejected", "{name}");
        }
        assert!(!dir.parent().expect("parent").join("outside.md").exists());
    }

    #[test]
    fn a_failed_write_leaves_no_partial_file_behind() {
        let dir = root("partial");
        std::fs::create_dir_all(dir.parent().expect("parent")).expect("parent");
        // Making the root a file is enough to fail every write inside it.
        std::fs::write(&dir, "not a directory").expect("seed");
        assert!(write(&dir, "a.md", "x", true).is_err());
        assert!(!dir.join(".a.md.part").exists());
        std::fs::remove_file(&dir).expect("cleanup");
    }

    #[test]
    fn the_same_content_hashes_the_same_and_different_content_does_not() {
        assert_eq!(digest("abc"), digest("abc"));
        assert_ne!(digest("abc"), digest("abd"));
        assert_eq!(digest("abc").len(), 64);
    }
}
