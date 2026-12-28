//! Host-side extraction of login credentials supplied in the initial user
//! message.
//!
//! The user sometimes opens a task with a URL plus a labelled account and
//! password in chat. The raw message must never reach the timeline, queue,
//! prompt, persisted `superbot/state.json`, snapshots, logs or error strings:
//! this pure module extracts one unambiguous URL/credential triple, builds
//! the exact encrypted-store payload shape, and returns a sanitized text in
//! which the credential values are replaced by [`INLINE_CREDENTIAL_MARKER`].
//!
//! Detection is conservative and fail-closed: a valid `http`/`https` URL and
//! both a labelled account and a labelled password are required; labels must
//! carry a colon/equals or whitespace separator, labels inside URL spans are
//! ignored, the canonical origin uses the same canonicalizer as credential
//! requests and observations, quoted values are supported, and ambiguous or
//! missing parts leave the text unchanged.

use serde_json::{Map, Value, json};

use super::credential;

/// Safe replacement written in place of every extracted credential value.
pub(crate) const INLINE_CREDENTIAL_MARKER: &str = "[凭证已通过安全存储提供]";
pub(crate) const MAX_INLINE_ACCOUNT_CHARS: usize = 512;
pub(crate) const MAX_INLINE_PASSWORD_CHARS: usize = 4096;

const ACCOUNT_LABELS: &[&str] = &[
    "账号",
    "帐号",
    "账户",
    "用户名",
    "邮箱",
    "account",
    "username",
    "email",
    "login",
];
const PASSWORD_LABELS: &[&str] = &["密码", "password", "passwd", "pwd"];

/// Quote pairs accepted around a credential value.
const QUOTE_PAIRS: &[(char, char)] = &[
    ('"', '"'),
    ('\'', '\''),
    ('“', '”'),
    ('‘', '’'),
    ('「', '」'),
];

/// Characters that terminate an unquoted credential value in line prose.
const VALUE_TERMINATORS: &[char] = &[
    '\n', '\r', ' ', '\t', '"', '\'', '`', '<', '>', '(', ')', '[', ']', ',', ';', '，', '。',
    '；', '、', '！', '？', '（', '）', '【', '】', '「', '」', '“', '”', '‘', '’', '《', '》',
];

/// Trailing prose punctuation trimmed from an unquoted value.
const TRAILING_PUNCTUATION: &[char] = &[
    '.', '。', '，', '；', '、', '！', '？', ',', ';', '）', '】', '」', '”', '’',
];

/// Extracted inline credential. Deliberately not `Serialize`; a redacting
/// `Debug` implementation prevents accidental value output in logs/tests.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct InlineCredential {
    /// Canonical `http`/`https` origin used for encrypted storage.
    pub(crate) site: String,
    /// Host[:port] shown in user-facing text.
    pub(crate) display_site: String,
    pub(crate) account: String,
    pub(crate) password: String,
    /// Original text with only the extracted values replaced by the marker.
    pub(crate) sanitized_text: String,
}

impl std::fmt::Debug for InlineCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineCredential")
            .field("site", &self.site)
            .field("display_site", &self.display_site)
            .field("account", &"<redacted>")
            .field("password", &"<redacted>")
            .field("sanitized_text", &self.sanitized_text)
            .finish()
    }
}

#[derive(Debug, Clone)]
struct UrlCandidate {
    site: String,
    display_site: String,
    start: usize,
    end: usize,
}

#[derive(Debug, Clone)]
struct ValueMatch {
    /// Byte offset of the matched label.
    label_start: usize,
    /// Replacement span (includes surrounding quotes for quoted values).
    span_start: usize,
    span_end: usize,
    value: String,
}

fn inside_span(position: usize, spans: &[(usize, usize)]) -> bool {
    spans
        .iter()
        .any(|(start, end)| position >= *start && position < *end)
}

/// Word boundary for ASCII labels and ASCII credential values glued to a
/// label: a preceding ASCII alphanumeric or `_` disqualifies the match, while
/// Chinese prose before a Chinese label is fine.
fn preceding_boundary_ok(text: &str, start: usize) -> bool {
    match text[..start].chars().next_back() {
        None => true,
        Some(prev) => !(prev.is_ascii_alphanumeric() || matches!(prev, '_' | '-' | '.')),
    }
}

fn url_char_ok(ch: char) -> bool {
    if ch.is_control() || ch.is_whitespace() || !ch.is_ascii() {
        return false;
    }
    !matches!(
        ch,
        '"' | '\'' | '`' | '<' | '>' | '[' | ']' | '{' | '}' | '\\'
    )
}

/// Scan `http://`/`https://` spans in order. A span stops at whitespace,
/// non-ASCII text (for example an adjacent Chinese label) and common
/// delimiters; the canonical origin must be a valid bound-checked http/https
/// origin. Labels inside URL spans are excluded later.
fn find_url_candidates(text: &str) -> Vec<UrlCandidate> {
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0usize;
    while from < text.len() {
        let rest = &lower[from..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let rel = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let start = from + rel;
        if !preceding_boundary_ok(text, start) {
            from = start + 1;
            continue;
        }
        let mut end = start;
        for (offset, ch) in text[start..].char_indices() {
            if !url_char_ok(ch) {
                break;
            }
            end = start + offset + ch.len_utf8();
        }
        while end > start {
            let Some(last) = text[start..end].chars().next_back() else {
                break;
            };
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?') {
                end -= last.len_utf8();
            } else {
                break;
            }
        }
        if end > start
            && let Some((site, display_site)) = credential::canonical_origin(&text[start..end])
        {
            out.push(UrlCandidate {
                site,
                display_site,
                start,
                end,
            });
            from = end;
            continue;
        }
        from = start + 7;
    }
    out
}

/// Parse the separator immediately after a label: `:`/`：`/`=` (optionally
/// surrounded by whitespace) or a whitespace separator. Returns the byte
/// index where the value begins.
fn parse_separator(text: &str, label_end: usize) -> Option<usize> {
    let mut pos = label_end;
    let mut skipped_whitespace = false;
    while let Some(ch) = text[pos..].chars().next() {
        if ch.is_whitespace() && ch != '\n' && ch != '\r' {
            pos += ch.len_utf8();
            skipped_whitespace = true;
        } else {
            break;
        }
    }
    let mut explicit = false;
    if let Some(ch) = text[pos..].chars().next()
        && matches!(ch, ':' | '：' | '=')
    {
        pos += ch.len_utf8();
        explicit = true;
    }
    if !explicit && !skipped_whitespace {
        let Some(ch) = text[pos..].chars().next() else {
            return None;
        };
        if !ch.is_whitespace() {
            return None;
        }
    }
    if explicit || !skipped_whitespace {
        while let Some(ch) = text[pos..].chars().next() {
            if ch.is_whitespace() {
                pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }
    Some(pos)
}

fn has_label_with_separator_at(
    text: &str,
    lower: &str,
    position: usize,
    excluded: &[(usize, usize)],
) -> bool {
    if position >= text.len()
        || inside_span(position, excluded)
        || !preceding_boundary_ok(text, position)
    {
        return false;
    }
    for label in ACCOUNT_LABELS.iter().chain(PASSWORD_LABELS) {
        if lower[position..].starts_with(label)
            && parse_separator(text, position + label.len()).is_some()
        {
            return true;
        }
    }
    false
}

fn value_accepted(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || value.contains('\0') {
        return false;
    }
    // A host-sanitized message must never be re-processed as a new credential.
    if trimmed.contains(INLINE_CREDENTIAL_MARKER) || trimmed.contains("凭证已通过安全存储提供")
    {
        return false;
    }
    true
}

fn parse_value_after_label(
    text: &str,
    lower: &str,
    label_start: usize,
    label_end: usize,
    excluded: &[(usize, usize)],
) -> Option<ValueMatch> {
    let value_start = parse_separator(text, label_end)?;
    if value_start >= text.len() {
        return None;
    }
    let first = text[value_start..].chars().next()?;
    if let Some((open, close)) = QUOTE_PAIRS.iter().copied().find(|(open, _)| *open == first) {
        let inner_start = value_start + open.len_utf8();
        let rest = &text[inner_start..];
        let close_rel = rest.find(close)?;
        let inner = &text[inner_start..inner_start + close_rel];
        if inner.contains('\0') || inner.contains('\n') || inner.contains('\r') {
            return None;
        }
        if !value_accepted(inner) {
            return None;
        }
        let span_end = inner_start + close_rel + close.len_utf8();
        return Some(ValueMatch {
            label_start,
            span_start: value_start,
            span_end,
            value: inner.to_string(),
        });
    }
    if has_label_with_separator_at(text, lower, value_start, excluded) {
        return None;
    }
    let mut end = value_start;
    for (offset, ch) in text[value_start..].char_indices() {
        if ch == '\0' {
            return None;
        }
        let position = value_start + offset;
        if VALUE_TERMINATORS.contains(&ch) {
            break;
        }
        if has_label_with_separator_at(text, lower, position, excluded) {
            break;
        }
        end = position + ch.len_utf8();
    }
    loop {
        let Some(last) = text[value_start..end].chars().next_back() else {
            break;
        };
        if TRAILING_PUNCTUATION.contains(&last) {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    let value = &text[value_start..end];
    if !value_accepted(value) {
        return None;
    }
    Some(ValueMatch {
        label_start,
        span_start: value_start,
        span_end: end,
        value: value.to_string(),
    })
}

fn find_label_matches(
    text: &str,
    lower: &str,
    excluded: &[(usize, usize)],
    labels: &[&str],
    max_chars: usize,
) -> Vec<ValueMatch> {
    let mut matches = Vec::new();
    for label in labels {
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(label) {
            let start = from + rel;
            let end = start + label.len();
            from = end;
            if inside_span(start, excluded) || !preceding_boundary_ok(text, start) {
                continue;
            }
            let Some(found) = parse_value_after_label(text, lower, start, end, excluded) else {
                continue;
            };
            if found.value.chars().count() > max_chars {
                continue;
            }
            matches.push(found);
        }
    }
    matches.sort_by_key(|found| found.span_start);
    matches.dedup_by(|a, b| {
        a.span_start == b.span_start && a.span_end == b.span_end && a.value == b.value
    });
    matches
}

fn unique_value(matches: &[ValueMatch], max_chars: usize) -> Option<String> {
    let mut values: Vec<String> = Vec::new();
    for found in matches {
        let chars = found.value.chars().count();
        if chars == 0 || chars > max_chars || found.value.contains('\0') {
            continue;
        }
        if !values.iter().any(|value| value == &found.value) {
            values.push(found.value.clone());
        }
    }
    if values.len() == 1 {
        values.pop()
    } else {
        None
    }
}

fn choose_url(urls: &[UrlCandidate], earliest_label: usize) -> Option<usize> {
    let mut sites: Vec<&str> = urls.iter().map(|url| url.site.as_str()).collect();
    sites.sort();
    sites.dedup();
    if sites.len() <= 1 {
        return (!urls.is_empty()).then_some(0);
    }
    // Multiple distinct origins: only an unambiguous "credentials follow the
    // preceding URL" layout is accepted; otherwise fail closed.
    urls.iter().rposition(|url| url.end <= earliest_label)
}

/// Extract one unambiguous inline login credential from user text.
pub(crate) fn extract_inline_credential(text: &str) -> Option<InlineCredential> {
    if text.is_empty() {
        return None;
    }
    let urls = find_url_candidates(text);
    if urls.is_empty() {
        return None;
    }
    let exclusions: Vec<(usize, usize)> = urls.iter().map(|url| (url.start, url.end)).collect();
    let lower = text.to_ascii_lowercase();
    let accounts = find_label_matches(
        text,
        &lower,
        &exclusions,
        ACCOUNT_LABELS,
        MAX_INLINE_ACCOUNT_CHARS,
    );
    let passwords = find_label_matches(
        text,
        &lower,
        &exclusions,
        PASSWORD_LABELS,
        MAX_INLINE_PASSWORD_CHARS,
    );
    if accounts.is_empty() || passwords.is_empty() {
        return None;
    }
    let account = unique_value(&accounts, MAX_INLINE_ACCOUNT_CHARS)?;
    let password = unique_value(&passwords, MAX_INLINE_PASSWORD_CHARS)?;
    let earliest_label = accounts
        .iter()
        .map(|found| found.label_start)
        .chain(passwords.iter().map(|found| found.label_start))
        .min()?;
    let selected = urls.get(choose_url(&urls, earliest_label)?)?;

    let mut spans: Vec<(usize, usize)> = Vec::new();
    for found in accounts.iter().chain(passwords.iter()) {
        if found.value == account || found.value == password {
            spans.push((found.span_start, found.span_end));
        }
    }
    spans.sort_unstable();
    spans.dedup();
    let mut sanitized = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for (start, end) in spans {
        if start < cursor || end <= start || end > text.len() {
            continue;
        }
        sanitized.push_str(&text[cursor..start]);
        sanitized.push_str(INLINE_CREDENTIAL_MARKER);
        cursor = end;
    }
    sanitized.push_str(&text[cursor..]);

    Some(InlineCredential {
        site: selected.site.clone(),
        display_site: selected.display_site.clone(),
        account,
        password,
        sanitized_text: sanitized,
    })
}

/// Build the encrypted-store payload for the inline credential in the exact
/// schema [`super::browser::operator_credentials`] parses (`site`,
/// `requestId`, `savedAt`, `fields`). Errors never contain a value.
pub(crate) fn inline_credential_payload(
    site: &str,
    account: &str,
    password: &str,
    now_ms: i64,
) -> Result<String, String> {
    let trimmed_site = site.trim();
    let (canonical, _display) = credential::canonical_origin(trimmed_site)
        .filter(|(canonical, _)| canonical == trimmed_site)
        .ok_or_else(|| "superbot: 登录站点无效".to_string())?;
    if account.trim().is_empty()
        || account.chars().count() > MAX_INLINE_ACCOUNT_CHARS
        || account.contains('\0')
    {
        return Err("superbot: 消息中的账号无效".to_string());
    }
    if password.trim().is_empty()
        || password.chars().count() > MAX_INLINE_PASSWORD_CHARS
        || password.contains('\0')
    {
        return Err("superbot: 消息中的密码无效".to_string());
    }
    if now_ms < 0 {
        return Err("superbot: 凭证时间无效".to_string());
    }
    let mut fields = Map::new();
    fields.insert("account".to_string(), Value::String(account.to_string()));
    fields.insert("password".to_string(), Value::String(password.to_string()));
    let payload = json!({
        "site": canonical,
        "requestId": format!("inline-{now_ms}"),
        "savedAt": now_ms,
        "fields": fields,
    })
    .to_string();
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://test-aiimarketing-view.dajiaok.com/#/logManagement";
    const ACCOUNT: &str = "synthetic-admin-inline";
    const PASSWORD: &str = "SYNTHETIC-INLINE-SECRET-OC4F43C4";
    const PASSWORD_2: &str = "SYNTHETIC-INLINE-SECRET-ZB4POPRS";

    fn assert_sanitized(credential: &InlineCredential, expected_url: &str) {
        assert!(credential.sanitized_text.contains(INLINE_CREDENTIAL_MARKER));
        assert!(credential.sanitized_text.contains(expected_url));
        assert!(!credential.sanitized_text.contains(&credential.account));
        assert!(!credential.sanitized_text.contains(&credential.password));
        assert!(
            extract_inline_credential(&credential.sanitized_text).is_none(),
            "sanitized text must not be re-processed as a new credential"
        );
        let debug = format!("{credential:?}");
        assert!(!debug.contains(&credential.account));
        assert!(!debug.contains(&credential.password));
    }

    #[test]
    fn exact_user_url_account_password_pattern_extracts_and_sanitizes() {
        let text = format!("打开{URL} 账号：admin 密码：{PASSWORD}");
        let credential = extract_inline_credential(&text).expect("credential");
        assert_eq!(
            credential.site,
            "https://test-aiimarketing-view.dajiaok.com"
        );
        assert_eq!(
            credential.display_site,
            "test-aiimarketing-view.dajiaok.com"
        );
        assert_eq!(credential.account, "admin");
        assert_eq!(credential.password, PASSWORD);
        assert!(credential.sanitized_text.contains("账号："));
        assert!(credential.sanitized_text.contains("密码："));
        assert!(credential.sanitized_text.contains("打开"));
        assert_eq!(
            credential
                .sanitized_text
                .matches(INLINE_CREDENTIAL_MARKER)
                .count(),
            2
        );
        assert!(!credential.sanitized_text.contains("admin"));
        assert!(!credential.sanitized_text.contains(PASSWORD));
        assert!(extract_inline_credential(&credential.sanitized_text).is_none());
        let debug = format!("{credential:?}");
        assert!(!debug.contains("admin") && !debug.contains(PASSWORD));
    }

    #[test]
    fn supports_same_line_spaces_equals_and_newlines() {
        let same_line = format!("请打开 https://example.com/path 账号 admin 密码 {PASSWORD}");
        let credential = extract_inline_credential(&same_line).expect("same line");
        assert_eq!(credential.site, "https://example.com");
        assert_eq!(credential.account, "admin");
        assert_eq!(credential.password, PASSWORD);
        assert_sanitized(&credential, "https://example.com/path");

        let equals = format!("https://example.com/a?x=1#frag 账号=admin 密码={PASSWORD_2}");
        let credential = extract_inline_credential(&equals).expect("equals");
        assert_eq!(credential.site, "https://example.com");
        assert_eq!(credential.account, "admin");
        assert_eq!(credential.password, PASSWORD_2);

        let multiline =
            format!("打开 https://example.com/login#x\n账号：user\n密码：{PASSWORD}\n然后继续");
        let credential = extract_inline_credential(&multiline).expect("multiline");
        assert_eq!(credential.account, "user");
        assert_eq!(credential.password, PASSWORD);
        assert!(credential.sanitized_text.contains("\n然后继续"));
        assert_sanitized(&credential, "https://example.com/login#x");
    }

    #[test]
    fn supports_account_and_password_label_aliases_and_case_insensitivity() {
        let account_labels = [
            "账号",
            "帐号",
            "账户",
            "用户名",
            "邮箱",
            "account",
            "username",
            "email",
            "login",
        ];
        for label in account_labels {
            let text = format!("https://example.com  {label}：user-1 密码：{PASSWORD}");
            let credential = extract_inline_credential(&text)
                .unwrap_or_else(|| panic!("label {label} must parse"));
            assert_eq!(credential.account, "user-1");
            assert_eq!(credential.password, PASSWORD);
        }
        let password_labels = ["密码", "password", "passwd", "pwd"];
        for label in password_labels {
            let text = format!("https://example.com 账号：user-1 {label}：{PASSWORD}");
            let credential = extract_inline_credential(&text)
                .unwrap_or_else(|| panic!("label {label} must parse"));
            assert_eq!(credential.password, PASSWORD);
        }
        let mixed_case = format!(
            "Open https://Example.COM:8443/login#/x Account:  Admin-9  PASSWORD: {PASSWORD}"
        );
        let credential = extract_inline_credential(&mixed_case).expect("mixed case");
        assert_eq!(credential.site, "https://example.com:8443");
        assert_eq!(credential.display_site, "example.com:8443");
        assert_eq!(credential.account, "Admin-9");
        assert_eq!(credential.password, PASSWORD);
        assert_sanitized(&credential, "https://Example.COM:8443/login#/x");
    }

    #[test]
    fn strips_quotes_and_trailing_punctuation_while_preserving_surroundings() {
        let quoted =
            format!("打开 https://example.com/#/a 账号：“admin user”，密码：‘{PASSWORD}’。");
        let credential = extract_inline_credential(&quoted).expect("quoted");
        assert_eq!(credential.account, "admin user");
        assert_eq!(credential.password, PASSWORD);
        assert!(credential.sanitized_text.contains("，密码："));
        assert!(credential.sanitized_text.contains("。"));
        assert!(!credential.sanitized_text.contains("admin user"));
        assert!(!credential.sanitized_text.contains(PASSWORD));
        assert_sanitized(&credential, "https://example.com/#/a");

        let period =
            format!("Please open https://example.com/login. Account: admin. Password: {PASSWORD}.");
        let credential = extract_inline_credential(&period).expect("period");
        assert_eq!(credential.account, "admin");
        assert_eq!(credential.password, PASSWORD);
    }

    #[test]
    fn missing_parts_and_false_positives_leave_text_unchanged() {
        let cases = [
            "打开 https://example.com 看看",
            &format!("https://example.com 账号：admin"),
            &format!("https://example.com 密码：{PASSWORD}"),
            &format!("账号：admin 密码：{PASSWORD}"),
            "打开 https://example.com 账号密码是多少",
            &format!("打开 https://example.com/login?account=admin&password={PASSWORD}"),
            &format!("file:///example.com 账号：admin 密码：{PASSWORD}"),
            &format!("https://example.com 账号：admin 密码：{INLINE_CREDENTIAL_MARKER}"),
            &format!("https://example.com 账号：{INLINE_CREDENTIAL_MARKER} 密码：{PASSWORD}"),
            &format!("账号：a 密码：b https://a.example.test 账号：c 密码：{PASSWORD}"),
        ];
        for case in cases {
            assert!(
                extract_inline_credential(case).is_none(),
                "must not extract: {case}"
            );
        }
        let no_password = format!("https://example.com 账号：admin 密码：");
        assert!(extract_inline_credential(&no_password).is_none());
        let no_password_space = format!("https://example.com 账号：admin 密码： {PASSWORD}");
        assert_eq!(
            extract_inline_credential(&no_password_space)
                .expect("space separator after label")
                .password,
            PASSWORD
        );
    }

    #[test]
    fn bounds_nul_and_overlong_origin_fail_closed() {
        let long_account_ok = "a".repeat(MAX_INLINE_ACCOUNT_CHARS);
        let text = format!("https://example.com 账号：{long_account_ok} 密码：{PASSWORD}");
        assert_eq!(
            extract_inline_credential(&text)
                .expect("account at bound")
                .account,
            long_account_ok
        );
        let long_account = "a".repeat(MAX_INLINE_ACCOUNT_CHARS + 1);
        let text = format!("https://example.com 账号：{long_account} 密码：{PASSWORD}");
        assert!(extract_inline_credential(&text).is_none());

        let long_password_ok = "p".repeat(MAX_INLINE_PASSWORD_CHARS);
        let text = format!("https://example.com 账号：admin 密码：{long_password_ok}");
        assert_eq!(
            extract_inline_credential(&text)
                .expect("password at bound")
                .password,
            long_password_ok
        );
        let long_password = "p".repeat(MAX_INLINE_PASSWORD_CHARS + 1);
        let text = format!("https://example.com 账号：admin 密码：{long_password}");
        assert!(extract_inline_credential(&text).is_none());

        let text = format!("https://example.com 账号：admin\0 密码：{PASSWORD}");
        assert!(extract_inline_credential(&text).is_none());
        let text = format!("https://example.com 账号：admin 密码：{PASSWORD}\0");
        assert!(extract_inline_credential(&text).is_none());

        let long_host = format!(
            "https://{}.com 账号：admin 密码：{PASSWORD}",
            "a".repeat(200)
        );
        assert!(extract_inline_credential(&long_host).is_none());

        let long_path = format!(
            "https://example.com/{} 账号：admin 密码：{PASSWORD}",
            "p".repeat(220)
        );
        assert_eq!(
            extract_inline_credential(&long_path)
                .expect("long path keeps short origin")
                .site,
            "https://example.com"
        );
    }

    #[test]
    fn ambiguous_urls_pick_the_preceding_url_or_fail_closed() {
        let before = format!(
            "https://one.example.test 账号：admin 密码：{PASSWORD} 之后再看 https://two.example.test"
        );
        let credential = extract_inline_credential(&before).expect("preceding url");
        assert_eq!(credential.site, "https://one.example.test");
        let after = format!(
            "先看 https://one.example.test 再看 https://two.example.test 账号：admin 密码：{PASSWORD}"
        );
        assert_eq!(
            extract_inline_credential(&after)
                .expect("credentials follow the second url")
                .site,
            "https://two.example.test"
        );
        let before_urls = format!(
            "账号：admin 密码：{PASSWORD} 然后看 https://one.example.test 和 https://two.example.test"
        );
        assert!(extract_inline_credential(&before_urls).is_none());
        let repeated = format!(
            "https://same.example.test 看看 https://same.example.test 账号：admin 密码：{PASSWORD}"
        );
        assert_eq!(
            extract_inline_credential(&repeated)
                .expect("same origin")
                .site,
            "https://same.example.test"
        );
    }

    #[test]
    fn payload_schema_matches_saved_credential_parser_shape_without_errors_leaking_values() {
        let payload =
            inline_credential_payload("https://example.com", ACCOUNT, PASSWORD, 1_767_578_400_000)
                .expect("payload");
        let value: serde_json::Value = serde_json::from_str(&payload).expect("json");
        assert_eq!(value["site"], json!("https://example.com"));
        assert_eq!(value["requestId"], json!("inline-1767578400000"));
        assert_eq!(value["savedAt"], json!(1_767_578_400_000i64));
        assert_eq!(value["fields"]["account"], json!(ACCOUNT));
        assert_eq!(value["fields"]["password"], json!(PASSWORD));
        assert_eq!(value.as_object().map(|object| object.len()), Some(4));

        for (site, account, password, now) in [
            ("https://example.com/path", ACCOUNT, PASSWORD, 1i64),
            ("file:///example.com", ACCOUNT, PASSWORD, 1),
            ("https://example.com", "", PASSWORD, 1),
            ("https://example.com", ACCOUNT, "", 1),
            ("https://example.com", ACCOUNT, PASSWORD, -1),
        ] {
            let error = inline_credential_payload(site, account, password, now)
                .expect_err("invalid payload rejected");
            if !account.is_empty() {
                assert!(!error.contains(account));
            }
            if !PASSWORD.is_empty() {
                assert!(!error.contains(PASSWORD));
            }
        }
        let overlong_account = "a".repeat(MAX_INLINE_ACCOUNT_CHARS + 1);
        let error =
            inline_credential_payload("https://example.com", &overlong_account, PASSWORD, 1)
                .expect_err("oversized account rejected");
        assert!(!error.contains(&overlong_account) && !error.contains(PASSWORD));
        let nuls = "bad\0value";
        let error = inline_credential_payload("https://example.com", ACCOUNT, nuls, 1)
            .expect_err("nul rejected");
        assert!(!error.contains("bad") && !error.contains("value"));
    }
}
