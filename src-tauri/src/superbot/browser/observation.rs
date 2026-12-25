//! 紧凑、有界、带来源隔离的页面观察。
//!
//! 页面文本是不可信资料：进入模型提示前会去掉控制字符、替换尖括号，避免
//! 页面伪造 `</untrusted_page_data>` 之类的围栏逃逸；同时检测密码输入框和
//! 验证码/人机验证元素，交由宿主立即移交用户。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use serde_json::{Value, json};

use super::Limits;
use super::plan::contains_captcha_keyword;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RefEntry {
    pub id: String,
    pub tag: String,
    pub role: String,
    pub name: String,
    pub text: String,
    pub kind: String,
}

/// Page document + snapshot identity captured from the runtime's post_state.
/// Host actions bind to this guard so a new document or reassigned snapshot
/// cannot be mistaken for the observation the planner acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PageGuard {
    pub document_id: String,
    pub snapshot_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Observation {
    pub url: String,
    pub title: String,
    pub focused: String,
    pub text_summary: String,
    pub refs: Vec<RefEntry>,
    pub has_password: bool,
    pub has_captcha: bool,
    pub document_id: String,
    pub snapshot_id: String,
}

/// 去掉控制字符、替换尖括号并截断，防止页面文本逃逸资料围栏。
pub(super) fn sanitize_page_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut last_space = false;
    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        let mapped = match ch {
            '<' => '‹',
            '>' => '›',
            '\u{0000}'..='\u{0008}' | '\u{000b}' | '\u{000c}' | '\u{000e}'..='\u{001f}' | '\u{007f}' => ' ',
            '\r' | '\n' | '\t' => ' ',
            other => other,
        };
        if mapped == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        out.push(mapped);
        count += 1;
    }
    // Defensive: no literal fence label from page content can break the fence.
    out.replace("untrusted_page_data", "untrusted-page-data")
        .replace("UNTRUSTED_PAGE_DATA", "UNTRUSTED-PAGE-DATA")
}

fn string_at(value: &Value, key: &str, max_chars: usize) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(|text| sanitize_page_text(text, max_chars))
        .unwrap_or_default()
}

impl Observation {
    fn set_flags(&mut self) {
        self.has_password = self.refs.iter().any(|entry| {
            entry.kind.eq_ignore_ascii_case("password")
                || (entry.tag.eq_ignore_ascii_case("input")
                    && (entry.name.to_lowercase().contains("密码")
                        || entry.name.to_lowercase().contains("password")
                        || entry.text.to_lowercase().contains("密码")
                        || entry.text.to_lowercase().contains("password")))
        });
        self.has_captcha = self.refs.iter().any(|entry| {
            contains_captcha_keyword(&entry.name) || contains_captcha_keyword(&entry.text)
        });
    }

    fn from_snapshot_items(&mut self, items: &[Value], limits: &Limits) {
        let max_refs = limits.max_refs.max(1);
        let mut refs = Vec::new();
        for item in items {
            if refs.len() >= max_refs {
                break;
            }
            let id = string_at(item, "ref", 24);
            if id.is_empty() {
                continue;
            }
            refs.push(RefEntry {
                id,
                tag: string_at(item, "tag", 20),
                role: string_at(item, "role", 30),
                name: string_at(item, "name", 80),
                text: string_at(item, "text", 160),
                kind: string_at(item, "type", 24),
            });
        }
        self.refs = refs;
        self.set_flags();
    }

    fn from_post_state(&mut self, post_state: &Value) {
        self.url = string_at(post_state, "url", 512);
        self.title = string_at(post_state, "title", 160);
        self.document_id = string_at(post_state, "documentId", 64);
        self.snapshot_id = match post_state.get("snapshotId") {
            Some(Value::String(text)) => sanitize_page_text(text, 32),
            Some(Value::Number(number)) => sanitize_page_text(&number.to_string(), 32),
            _ => String::new(),
        };
        self.focused = match post_state.get("focused") {
            Some(Value::Object(object)) => {
                let tag = string_at(&Value::Object(object.clone()), "tag", 16);
                let role = string_at(&Value::Object(object.clone()), "role", 20);
                let name = string_at(&Value::Object(object.clone()), "name", 60);
                let reference = string_at(&Value::Object(object.clone()), "ref", 20);
                let parts: Vec<String> = [tag, role, name, reference]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect();
                sanitize_page_text(&parts.join(" "), 120)
            }
            Some(Value::String(text)) => sanitize_page_text(text, 120),
            _ => String::new(),
        };
        self.text_summary = string_at(post_state, "textSummary", 400);
    }

    /// 从一次 bridge 成功/失败响应构造观察。
    pub(super) fn from_reply(reply: &Value, limits: &Limits) -> Self {
        let mut observation = Self::default();
        if let Some(post_state) = reply.get("post_state").filter(|value| value.is_object()) {
            observation.from_post_state(post_state);
        }
        if let Some(Value::Array(items)) = reply.get("value") {
            observation.from_snapshot_items(items, limits);
        } else if let Some(Value::String(text)) = reply.get("value") {
            observation.text_summary = sanitize_page_text(text, 400);
        }
        observation
    }

    /// 用最新响应更新观察；快照响应会重置 refs，其余保持 refs 但刷新状态。
    pub(super) fn apply_reply(&mut self, reply: &Value, limits: &Limits) {
        if let Some(post_state) = reply.get("post_state").filter(|value| value.is_object()) {
            self.from_post_state(post_state);
        }
        if let Some(Value::Array(items)) = reply.get("value") {
            self.from_snapshot_items(items, limits);
        } else if let Some(Value::String(text)) = reply.get("value") {
            self.text_summary = sanitize_page_text(text, 400);
        }
    }

    pub(super) fn requires_handoff(&self) -> Option<String> {
        super::plan::observation_handoff_reason(self)
    }

    pub(super) fn summary_line(&self) -> String {
        let title = if self.title.is_empty() {
            self.url.as_str()
        } else {
            self.title.as_str()
        };
        let mut line = sanitize_page_text(title, 160);
        if !self.text_summary.is_empty() {
            line.push_str(" · ");
            line.push_str(&sanitize_page_text(&self.text_summary, 400));
        }
        line.chars().take(160).collect()
    }

    pub(super) fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.url.hash(&mut hasher);
        self.title.hash(&mut hasher);
        self.focused.hash(&mut hasher);
        self.text_summary.hash(&mut hasher);
        for entry in &self.refs {
            entry.id.hash(&mut hasher);
            entry.tag.hash(&mut hasher);
            entry.role.hash(&mut hasher);
            entry.name.hash(&mut hasher);
            entry.text.hash(&mut hasher);
            entry.kind.hash(&mut hasher);
        }
        self.has_password.hash(&mut hasher);
        self.has_captcha.hash(&mut hasher);
        self.document_id.hash(&mut hasher);
        self.snapshot_id.hash(&mut hasher);
        hasher.finish()
    }

    /// Host-side guard for dedicated page actions; only present when both the
    /// document and snapshot identities were reported by the page runtime.
    pub(super) fn page_guard(&self) -> Option<PageGuard> {
        if self.document_id.is_empty() || self.snapshot_id.is_empty() {
            return None;
        }
        Some(PageGuard {
            document_id: self.document_id.clone(),
            snapshot_id: self.snapshot_id.clone(),
        })
    }

    /// 供模型提示使用的紧凑 JSON，带长度上限且字段均已净化。
    pub(super) fn compact_json(&self, max_chars: usize) -> String {
        let max_chars = max_chars.max(160);
        let mut refs = self.refs.clone();
        let mut text_summary = self.text_summary.clone();
        loop {
            // Re-sanitize every field here as defense in depth: even an
            // observation built or updated outside `from_reply` can never
            // escape the untrusted page fence or inject control characters.
            let value = json!({
                "source": "untrusted_page_data",
                "url": sanitize_page_text(&self.url, 512),
                "title": sanitize_page_text(&self.title, 160),
                "focused": sanitize_page_text(&self.focused, 120),
                "textSummary": sanitize_page_text(&text_summary, 400),
                "passwordField": self.has_password,
                "captcha": self.has_captcha,
                "refs": refs.iter().map(|entry| json!({
                    "ref": sanitize_page_text(&entry.id, 24),
                    "tag": sanitize_page_text(&entry.tag, 20),
                    "role": sanitize_page_text(&entry.role, 30),
                    "name": sanitize_page_text(&entry.name, 80),
                    "text": sanitize_page_text(&entry.text, 160),
                    "type": sanitize_page_text(&entry.kind, 24),
                })).collect::<Vec<_>>(),
            });
            let text = value.to_string();
            if text.chars().count() <= max_chars {
                return text;
            }
            if !refs.is_empty() {
                refs.pop();
                continue;
            }
            if text_summary.chars().count() > 40 {
                let keep = text_summary.chars().count() / 2;
                text_summary = text_summary.chars().take(keep).collect();
                continue;
            }
            let minimal = json!({
                "source": "untrusted_page_data",
                "url": sanitize_page_text(&self.url, 200),
                "title": sanitize_page_text(&self.title, 80),
                "truncated": true,
            });
            let mut text = minimal.to_string();
            if text.chars().count() > max_chars {
                text = text.chars().take(max_chars).collect();
            }
            return text;
        }
    }
}
