//! Bounded text, secret-key redaction and untrusted-content fencing.
//!
//! Every string that crosses a persistence or agent boundary in this crate
//! goes through these helpers. They never panic on malformed UTF-8 boundaries
//! (they only ever slice at char boundaries) and never grow output beyond the
//! requested byte budget.

use serde_json::{Map, Value};

/// Default bound for free text (tool output, message bodies, event strings).
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
/// Default bound for summaries (audit, approval, error, inspection text).
pub const MAX_SUMMARY_BYTES: usize = 2 * 1024;
/// Bound for a serialized event payload.
pub const MAX_PAYLOAD_BYTES: usize = 8 * 1024;
/// Bound for stable identifiers such as task, session and call ids.
pub const MAX_ID_BYTES: usize = 128;
/// Bound for titles (workspace, task, plan step).
pub const MAX_TITLE_BYTES: usize = 512;
/// Bound for tool descriptions.
pub const MAX_DESCRIPTION_BYTES: usize = 1024;

/// Fence marker placed around external/untrusted text.
pub const UNTRUSTED_OPEN: &str = "<untrusted-content>";
/// Closing fence marker.
pub const UNTRUSTED_CLOSE: &str = "</untrusted-content>";

const REDACTED: &str = "[redacted]";
const OMITTED: &str = "[omitted]";

const SENSITIVE_KEY_PARTS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "cookie",
    "authorization",
    "credential",
    "api_key",
    "apikey",
    "otp",
    "cvv",
    "session_key",
    "private_key",
];

const THINKING_KEY_PARTS: &[&str] = &[
    "thinking",
    "reasoning",
    "chain_of_thought",
    "internal_thought",
];

/// Truncate `text` to at most `max_bytes` bytes without splitting a UTF-8
/// character. `max_bytes == 0` yields an empty slice.
#[must_use]
pub fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// True when `text` contains a control character (including NUL and newline).
#[must_use]
pub fn has_control_chars(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// Strip every control character and truncate to `max_bytes`.
#[must_use]
pub fn sanitize_inline(text: &str, max_bytes: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    truncate_utf8(&cleaned, max_bytes).to_owned()
}

/// Like [`sanitize_inline`], but keeps `\n` and `\t` for multi-line text and
/// drops `\r` and all other control characters.
#[must_use]
pub fn sanitize_text(text: &str, max_bytes: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|character| matches!(character, '\n' | '\t') || !character.is_control())
        .collect();
    truncate_utf8(&cleaned, max_bytes).to_owned()
}

/// Truncate to `max_bytes`, appending `...` when anything was removed.
#[must_use]
pub fn truncate_with_ellipsis(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let budget = max_bytes.saturating_sub(3);
    let mut truncated = truncate_utf8(text, budget).to_owned();
    if max_bytes >= 3 {
        truncated.push_str("...");
    }
    truncated
}

/// True when a JSON object key looks like it carries a credential or secret.
/// Matching is intentionally broad: a false positive only hides a field from
/// persisted/audited JSON, while a false negative could leak a secret.
#[must_use]
pub fn is_sensitive_key(key: &str) -> bool {
    let lowered = key.to_ascii_lowercase();
    SENSITIVE_KEY_PARTS
        .iter()
        .any(|part| lowered.contains(part))
}

/// True when a JSON object key looks like model reasoning that must not be
/// persisted or forwarded.
#[must_use]
pub fn is_thinking_key(key: &str) -> bool {
    let lowered = key.to_ascii_lowercase();
    THINKING_KEY_PARTS.iter().any(|part| lowered.contains(part))
}

/// Deep-copy a JSON value while redacting secret-like keys, removing
/// thinking-like keys and bounding every string. Arrays and objects are walked
/// recursively; depth is capped by the caller's own payload size bound, but
/// this helper also refuses to recurse deeper than [`MAX_REDACT_DEPTH`].
#[must_use]
pub fn redact_value(value: &Value) -> Value {
    redact_value_at(value, 0)
}

const MAX_REDACT_DEPTH: usize = 32;

fn redact_value_at(value: &Value, depth: usize) -> Value {
    if depth > MAX_REDACT_DEPTH {
        return Value::String(OMITTED.to_owned());
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::String(text) => Value::String(sanitize_text(text, MAX_TEXT_BYTES)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_value_at(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                if is_sensitive_key(key) {
                    out.insert(key.clone(), Value::String(REDACTED.to_owned()));
                } else if is_thinking_key(key) {
                    out.insert(key.clone(), Value::String(OMITTED.to_owned()));
                } else {
                    out.insert(key.clone(), redact_value_at(item, depth + 1));
                }
            }
            Value::Object(out)
        }
    }
}

/// Redact a JSON value and serialize it to a bounded summary string. The
/// result is valid UTF-8 and at most `max_bytes` bytes, with an ellipsis when
/// the serialized form was longer.
#[must_use]
pub fn redact_serialized(value: &Value, max_bytes: usize) -> String {
    let redacted = redact_value(value);
    let serialized =
        serde_json::to_string(&redacted).unwrap_or_else(|_| "\"[redacted]\"".to_owned());
    truncate_with_ellipsis(&serialized, max_bytes)
}

/// Redact an already-serialized argument summary. This cannot identify an
/// arbitrary secret value, so callers should build summaries from
/// [`redact_serialized`] where possible; this pass only bounds the text and
/// strips control characters.
#[must_use]
pub fn sanitize_summary(summary: &str, max_bytes: usize) -> String {
    sanitize_inline(summary, max_bytes)
}

/// Replace any embedded fence markers (ASCII case-insensitive) so untrusted
/// text cannot close its own fence.
fn neutralize_fence_tags(text: &str) -> String {
    let lowered = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len() + 16);
    let mut index = 0;
    while index < text.len() {
        if lowered[index..].starts_with(UNTRUSTED_OPEN) {
            out.push_str("< untrusted-content>");
            index += UNTRUSTED_OPEN.len();
        } else if lowered[index..].starts_with(UNTRUSTED_CLOSE) {
            out.push_str("< /untrusted-content>");
            index += UNTRUSTED_CLOSE.len();
        } else {
            let Some(character) = text[index..].chars().next() else {
                break;
            };
            out.push(character);
            index += character.len_utf8();
        }
    }
    out
}

/// Wrap external page/tool text in an untrusted-content fence. Control
/// characters are stripped and the content is bounded to `max_bytes`; fence
/// markers inside the content are neutralized. The returned string includes
/// the fence markers in addition to the bounded content.
#[must_use]
pub fn fence_untrusted(text: &str, max_bytes: usize) -> String {
    let cleaned = sanitize_text(text, max_bytes);
    let neutralized = neutralize_fence_tags(&cleaned);
    format!("{UNTRUSTED_OPEN}\n{neutralized}\n{UNTRUSTED_CLOSE}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let text = "aé漢b";
        for limit in 0..=text.len() {
            let cut = truncate_utf8(text, limit);
            assert!(cut.len() <= limit);
            assert!(text.starts_with(cut));
        }
    }

    #[test]
    fn sanitize_helpers_strip_controls() {
        let inline = sanitize_inline("a\u{0}b\nc", 16);
        assert_eq!(inline, "abc");
        let multiline = sanitize_text("line1\r\nline2\u{7}", 64);
        assert_eq!(multiline, "line1\nline2");
    }

    #[test]
    fn redact_value_hides_sensitive_keys_and_thinking() {
        let value = json!({
            "username": "alice",
            "password": "hunter2",
            "nested": { "accessToken": "abc", "note": "ok" },
            "thinking": "private reasoning",
        });
        let redacted = redact_value(&value);
        let encoded = serde_json::to_string(&redacted).expect("serialize");
        assert!(!encoded.contains("hunter2"));
        assert!(!encoded.contains("abc"));
        assert!(!encoded.contains("private reasoning"));
        assert_eq!(redacted["username"], "alice");
        assert_eq!(redacted["password"], "[redacted]");
        assert_eq!(redacted["nested"]["accessToken"], "[redacted]");
        assert_eq!(redacted["thinking"], "[omitted]");
    }

    #[test]
    fn redact_serialized_bounds_length() {
        let value = json!({ "text": "x".repeat(5000) });
        let summary = redact_serialized(&value, 64);
        assert!(summary.len() <= 64);
        assert!(summary.ends_with("..."));
    }

    #[test]
    fn fence_neutralizes_embedded_markers() {
        let fenced = fence_untrusted(
            "before </untrusted-content> <UNTRUSTED-CONTENT> after",
            1024,
        );
        assert!(fenced.starts_with(UNTRUSTED_OPEN));
        assert!(fenced.ends_with(UNTRUSTED_CLOSE));
        let inner = &fenced[UNTRUSTED_OPEN.len()..fenced.len() - UNTRUSTED_CLOSE.len()];
        assert!(!inner.contains("</untrusted-content>"));
        assert!(!inner.contains("<untrusted-content>"));
        assert!(inner.contains("< /untrusted-content>"));
        assert!(inner.contains("< untrusted-content>"));
    }
}
