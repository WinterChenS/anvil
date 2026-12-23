//! Split long DingTalk replies into numbered, char-safe message parts.

/// Default per-message character limit for DingTalk text replies.
pub const DEFAULT_MAX_CHARS: usize = 2000;

fn is_sentence_punctuation(c: char) -> bool {
    matches!(c, '。' | '！' | '？' | '；' | '.' | '!' | '?' | ';' | '\n')
}

/// Pick the preferred break inside the window: blank line, newline, sentence
/// punctuation, then hard cut.
fn find_break(window: &[char]) -> Option<usize> {
    if window.len() >= 2 {
        for idx in (0..window.len() - 1).rev() {
            if window[idx] == '\n' && window[idx + 1] == '\n' {
                return Some(idx + 2);
            }
        }
    }
    if let Some(idx) = window.iter().rposition(|&c| c == '\n') {
        return Some(idx + 1);
    }
    if let Some(idx) = window
        .iter()
        .rposition(|&c| is_sentence_punctuation(c) && c != '\n')
    {
        return Some(idx + 1);
    }
    None
}

fn split_segments(text: &str, budget: usize) -> Vec<String> {
    let chars: Vec<char> = text.trim().chars().collect();
    let budget = budget.max(1);
    let mut segments = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        while idx < chars.len() && chars[idx].is_whitespace() {
            idx += 1;
        }
        if idx >= chars.len() {
            break;
        }
        let remaining = chars.len() - idx;
        let take = if remaining <= budget {
            remaining
        } else {
            let window = &chars[idx..idx + budget];
            find_break(window).unwrap_or(budget)
        };
        let take = take.clamp(1, remaining);
        let chunk: String = chars[idx..idx + take].iter().collect();
        let trimmed = chunk.trim_end();
        if !trimmed.is_empty() {
            segments.push(trimmed.to_string());
        }
        idx += take;
    }
    segments
}

/// Split a long reply into chunks no longer than `max_chars` characters.
pub fn split_text(text: &str, max_chars: usize) -> Vec<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    if normalized.trim().is_empty() || max_chars == 0 {
        return Vec::new();
    }
    if normalized.chars().count() <= max_chars {
        return vec![normalized];
    }

    let mut budget = max_chars.saturating_sub(10).max(20).min(max_chars);
    let mut segments = split_segments(&normalized, budget);
    for _ in 0..16 {
        if segments.is_empty() {
            return Vec::new();
        }
        let count = segments.len();
        if count <= 1 {
            return segments;
        }
        let prefix_width = format!("（{}/{}）\n", count, count).chars().count();
        if segments
            .iter()
            .all(|segment| segment.chars().count() + prefix_width <= max_chars)
        {
            return segments
                .into_iter()
                .enumerate()
                .map(|(index, segment)| format!("（{}/{}）\n{}", index + 1, count, segment))
                .collect();
        }
        let next_budget = max_chars.saturating_sub(prefix_width).max(1);
        if next_budget >= budget {
            break;
        }
        budget = next_budget;
        segments = split_segments(&normalized, budget);
    }

    // Only reachable when max_chars is too small to fit a prefix plus content.
    let count = segments.len();
    let prefix_width = format!("（{}/{}）\n", count, count).chars().count();
    let content_max = max_chars.saturating_sub(prefix_width).max(1);
    segments
        .into_iter()
        .enumerate()
        .map(|(index, segment)| {
            let content: String = segment.chars().take(content_max).collect();
            format!("（{}/{}）\n{}", index + 1, count, content)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip_prefix(part: &str) -> &str {
        if let Some(rest) = part.strip_prefix('（') {
            if let Some(idx) = rest.find("）\n") {
                return &rest[idx + "）\n".len()..];
            }
        }
        part
    }

    fn non_whitespace(text: &str) -> String {
        text.chars().filter(|c| !c.is_whitespace()).collect()
    }

    fn joined_without_prefix(parts: &[String]) -> String {
        parts.iter().map(|p| strip_prefix(p)).collect()
    }

    #[test]
    fn split_text_splits_without_loss_and_keeps_limits() {
        let text = "段落一。\n\n".to_string() + &"A".repeat(120) + "\n\n" + &"😀".repeat(30);
        let parts = split_text(&text, 80);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 80));
        assert!(parts[0].starts_with(&format!("（1/{}）", parts.len())));
        assert!(parts.iter().all(|p| !p.ends_with('\u{2005}')));
        let joined: String = parts.iter().map(|p| strip_prefix(p)).collect();
        assert_eq!(non_whitespace(&joined), non_whitespace(&text));
        for (idx, part) in parts.iter().enumerate() {
            assert!(part.starts_with(&format!("（{}/{}）\n", idx + 1, parts.len())));
        }
    }

    #[test]
    fn split_text_handles_empty_short_and_crlf() {
        assert_eq!(DEFAULT_MAX_CHARS, 2000);
        assert!(split_text("", 2000).is_empty());
        assert!(split_text("  \r\n ", 2000).is_empty());
        assert_eq!(split_text("hello", 10), vec!["hello".to_string()]);
        assert_eq!(split_text("a\r\nb", 100), vec!["a\nb".to_string()]);
        assert_eq!(split_text("a\rb", 100), vec!["a\nb".to_string()]);
    }

    #[test]
    fn split_text_prefers_paragraph_then_line_then_sentence_breaks() {
        let paragraphs = "段落一。\n\n段落二内容。\n\n段落三内容。".to_string();
        let parts = split_text(&paragraphs, 18);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 18));
        assert_eq!(
            non_whitespace(&joined_without_prefix(&parts)),
            non_whitespace(&paragraphs)
        );
        // A paragraph boundary is preferred over cutting inside the sentence.
        let first_content = strip_prefix(&parts[0]);
        assert!(first_content.starts_with("段落一。"));
        assert!(first_content.ends_with('。'));
        assert!(!first_content.ends_with('\n'));

        let lines = "第一行内容\n第二行内容\n第三行内容\n第四行内容".to_string();
        let parts = split_text(&lines, 20);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 20));
        assert_eq!(
            non_whitespace(&joined_without_prefix(&parts)),
            non_whitespace(&lines)
        );
        for part in &parts {
            for line in strip_prefix(part).split('\n') {
                assert!(
                    ["第一行内容", "第二行内容", "第三行内容", "第四行内容"].contains(&line),
                    "line split at a line boundary: {line:?}"
                );
            }
        }
        assert!(strip_prefix(&parts[0]).starts_with("第一行内容"));

        let sentences = "一句一句话。".repeat(8);
        let parts = split_text(&sentences, 25);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 25));
        assert_eq!(
            non_whitespace(&joined_without_prefix(&parts)),
            non_whitespace(&sentences)
        );
        for part in &parts {
            let content = strip_prefix(part);
            assert!(content.ends_with('。'), "sentence break kept: {content:?}");
        }
    }

    #[test]
    fn split_text_hard_cuts_without_breaking_emoji_and_obeys_small_limits() {
        let emoji = "😀".repeat(50);
        let parts = split_text(&emoji, 30);
        assert!(parts.len() > 1);
        for part in &parts {
            assert!(part.chars().count() <= 30, "{part:?}");
            let content = strip_prefix(part);
            assert!(
                content.chars().all(|c| c == '😀'),
                "whole emoji only: {content:?}"
            );
        }
        let joined: String = parts.iter().map(|p| strip_prefix(p)).collect();
        assert_eq!(joined.chars().count(), 50);

        let text = "abcdefghij".repeat(5);
        let parts = split_text(&text, 20);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= 20));
        let joined: String = parts.iter().map(|p| strip_prefix(p)).collect();
        assert_eq!(joined, text);
    }
}
