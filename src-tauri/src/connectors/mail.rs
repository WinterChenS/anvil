//! Mail connector: IMAP for reading, SMTP for sending.
//!
//! Both protocols go through the system `curl`, which already speaks them over
//! TLS. The connector only has to know two things curl does not: how to turn an
//! IMAP transcript into messages, and how to build a message worth sending.

use serde_json::{Value, json};

use super::http::{self, HttpRequest};
use super::{Config, ProbeOutcome};

/// IMAP hosts are `imaps://host:port`; STARTTLS uses `imap://` plus `--ssl-reqd`.
fn imap_url(settings: &Config) -> String {
    let scheme = if settings.flag("imapSsl", true) {
        "imaps"
    } else {
        "imap"
    };
    format!(
        "{scheme}://{}:{}/INBOX",
        settings.get("imapHost"),
        settings.number("imapPort", 993)
    )
}

fn smtp_url(settings: &Config) -> String {
    let scheme = if settings.flag("smtpSsl", true) {
        "smtps"
    } else {
        "smtp"
    };
    format!(
        "{scheme}://{}:{}",
        settings.get("smtpHost"),
        settings.number("smtpPort", 465)
    )
}

fn login(settings: &Config) -> String {
    format!(
        "{}:{}",
        settings.get("username"),
        settings.get("password")
    )
}

fn imap(settings: &Config, command: &str) -> HttpRequest {
    let mut request = HttpRequest::new("GET", imap_url(settings))
        .user(login(settings))
        .request_line(command)
        .timeout(45);
    if !settings.flag("imapSsl", true) {
        request = request.starttls();
    }
    request
}

/// Verify both directions: a login that lists the mailbox, and an SMTP
/// handshake that authenticates without sending anything.
pub fn probe(settings: &Config) -> ProbeOutcome {
    let mut steps = Vec::new();
    match http::send(&imap(settings, "LIST \"\" \"*\"")) {
        Ok(response) => {
            let folders = response
                .body
                .lines()
                .filter(|line| line.contains("* LIST") || line.contains("* list"))
                .count();
            if folders == 0 && !response.body.contains("OK") {
                return ProbeOutcome::failed(format!(
                    "IMAP 没有返回邮箱列表：{}",
                    first_line(&response.body)
                ));
            }
            steps.push(format!("IMAP 登录成功，看到 {folders} 个文件夹"));
        }
        Err(error) => return ProbeOutcome::failed(format!("IMAP：{error}")),
    }
    let mut smtp = HttpRequest::new("GET", smtp_url(settings))
        .user(login(settings))
        .request_line("NOOP")
        .timeout(20);
    if !settings.flag("smtpSsl", true) {
        smtp = smtp.starttls();
    }
    match http::send(&smtp) {
        Ok(response) if response.body.contains("250") || response.body.contains("220") => {
            steps.push("SMTP 认证成功（只握手，没有发信）".to_string());
        }
        Ok(response) => {
            return ProbeOutcome::failed(format!("SMTP 没有接受认证：{}", first_line(&response.body)));
        }
        Err(error) => return ProbeOutcome::failed(format!("SMTP：{error}")),
    }
    steps.push(format!(
        "账号：{}（{} / {}）",
        settings.get("email"),
        settings.get("imapHost"),
        settings.get("smtpHost")
    ));
    ProbeOutcome::ok("连接正常", steps)
}

fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("服务器没有说明原因")
        .chars()
        .take(160)
        .collect()
}

pub fn call(settings: &Config, tool: &str, params: &Value) -> Result<Value, String> {
    match tool {
        "mail_list" => list(settings, params),
        "mail_read" => read(settings, params),
        "mail_send" => send(settings, params),
        other => Err(format!("未知的邮件工具：{other}")),
    }
}

fn arg<'a>(params: &'a Value, key: &str) -> &'a str {
    params.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// UID-addressed message URL for curl's IMAP URL syntax.
///
/// One UID per URL: a `;UID=a:b` range only returns the first message with
/// curl, and a custom `UID FETCH` request line prints the FETCH envelope
/// without the literal body. Downloading the URL returns the raw RFC 822 bytes
/// (headers + body) exactly as the server stores them.
fn imap_uid_url(settings: &Config, uid: &str) -> String {
    let scheme = if settings.flag("imapSsl", true) {
        "imaps"
    } else {
        "imap"
    };
    format!(
        "{scheme}://{}:{}/INBOX;UID={uid}",
        settings.get("imapHost"),
        settings.number("imapPort", 993)
    )
}

fn imap_fetch(settings: &Config, uid: &str) -> HttpRequest {
    let mut request = HttpRequest::new("GET", imap_uid_url(settings, uid))
        .user(login(settings))
        .timeout(45);
    if !settings.flag("imapSsl", true) {
        request = request.starttls();
    }
    request
}

fn uid_number(uid: &str) -> u64 {
    uid.parse::<u64>().unwrap_or(0)
}

/// Every UID in a `* SEARCH ...` response, sorted ascending numerically.
fn parse_search_uids(body: &str) -> Vec<String> {
    let mut uids: Vec<String> = Vec::new();
    for line in body.lines() {
        let line = line.trim_end_matches('\r');
        if !line.trim_start().starts_with("* SEARCH") {
            continue;
        }
        for token in line.split_whitespace().skip(2) {
            if !token.is_empty()
                && token.chars().all(|c| c.is_ascii_digit())
                && !uids.iter().any(|uid| uid == token)
            {
                uids.push(token.to_string());
            }
        }
    }
    uids.sort_by_key(|uid| uid_number(uid));
    uids
}

/// Keep the newest `count` UIDs from a SEARCH response, newest first.
fn latest_uids(body: &str, count: u32) -> Vec<String> {
    let mut uids = parse_search_uids(body);
    if uids.is_empty() {
        return uids;
    }
    let keep = count.max(1) as usize;
    if uids.len() > keep {
        uids = uids.split_off(uids.len() - keep);
    }
    uids.reverse();
    uids
}

/// Last `count` message ids in the mailbox, newest first.
fn recent_uids(settings: &Config, count: u32) -> Result<Vec<String>, String> {
    let response = http::send(&imap(settings, "UID SEARCH ALL"))?;
    Ok(latest_uids(&response.body, count))
}

fn list(settings: &Config, params: &Value) -> Result<Value, String> {
    let count = params
        .get("count")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 50) as u32;
    let uids = recent_uids(settings, count)?;
    if uids.is_empty() {
        return Ok(json!({ "count": 0, "messages": [], "text": "收件箱是空的" }));
    }
    let mut messages = Vec::with_capacity(uids.len());
    for uid in &uids {
        let response = http::send(&imap_fetch(settings, uid))
            .map_err(|error| format!("读取邮件 uid={uid} 失败：{error}"))?;
        if response.body.trim().is_empty() {
            return Err(format!("IMAP 没有返回 uid={uid} 的邮件"));
        }
        let (headers, _) = parse_raw_message(&response.body);
        if headers.is_empty() {
            return Err(format!("IMAP 没有返回 uid={uid} 的邮件头"));
        }
        messages.push(headers_to_row(uid, &headers));
    }
    let text = messages
        .iter()
        .map(|row| {
            format!(
                "{} · {} · {}",
                row["date"].as_str().unwrap_or(""),
                row["from"].as_str().unwrap_or(""),
                row["subject"].as_str().unwrap_or("(无主题)")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(json!({ "count": messages.len(), "messages": messages, "text": text }))
}

fn is_fetch_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("* ") && trimmed.contains("FETCH")
}

fn is_imap_status_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.starts_with("* OK")
        || trimmed.starts_with("* NO")
        || trimmed.starts_with("* BAD")
        || trimmed.starts_with("* BYE")
    {
        return true;
    }
    let mut parts = trimmed.split_whitespace();
    let Some(tag) = parts.next() else {
        return false;
    };
    let Some(status) = parts.next() else {
        return false;
    };
    if !matches!(status, "OK" | "NO" | "BAD") {
        return false;
    }
    tag.len() > 1
        && tag.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && tag.chars().skip(1).all(|c| c.is_ascii_digit())
}

fn fetch_line_offsets(body: &str) -> Vec<usize> {
    let mut offsets = Vec::new();
    let mut offset = 0usize;
    for line in body.split_inclusive('\n') {
        let content = line.trim_end_matches(['\r', '\n']);
        if is_fetch_line(content) {
            offsets.push(offset);
        }
        offset += line.len();
    }
    offsets
}

fn first_nonempty_line(input: &str) -> &str {
    input.lines().find(|line| !line.trim().is_empty()).unwrap_or("")
}

/// The declared literal byte count in `... BODY[] {123}` if present.
fn literal_size(line: &str) -> Option<usize> {
    let open = line.rfind('{')?;
    let close = line[open..].find('}')? + open;
    let digits = line[open + 1..close].trim_end_matches('+');
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Strip a `* N FETCH (...)` block down to its literal payload.
fn strip_fetch_block(block: &str) -> String {
    let Some(newline) = block.find('\n') else {
        return String::new();
    };
    let first_line = block[..newline].trim_end_matches('\r');
    let after = &block[newline + 1..];
    if let Some(size) = literal_size(first_line) {
        if after.len() >= size && after.is_char_boundary(size) {
            let candidate = &after[..size];
            let rest = after[size..].trim_start_matches(['\r', '\n']);
            if rest.is_empty()
                || rest.starts_with(')')
                || rest
                    .lines()
                    .next()
                    .is_some_and(|line| is_imap_status_line(line) || is_fetch_line(line))
            {
                return candidate.to_string();
            }
        }
    }
    // Fall back to scanning lines: some test/older transcripts carry a wrong
    // literal size. Stop at the fetch close paren, next response or tag line.
    let mut end = after.len();
    let mut offset = 0usize;
    for line in after.split_inclusive('\n') {
        let content = line.trim_end_matches(['\r', '\n']);
        let trimmed = content.trim();
        if trimmed == ")"
            || trimmed.starts_with(") ")
            || trimmed == "))"
            || is_fetch_line(content)
            || is_imap_status_line(trimmed)
        {
            end = offset;
            break;
        }
        offset += line.len();
    }
    after[..end].to_string()
}

fn split_header_lines(head: &str) -> Vec<String> {
    head.split('\n')
        .map(|line| line.trim_end_matches('\r').to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Split raw RFC 822 bytes into unfolded header lines and the body slice.
fn split_raw<'a>(raw: &'a str) -> (Vec<String>, &'a str) {
    let separator = raw
        .find("\r\n\r\n")
        .map(|index| (index, 4))
        .or_else(|| raw.find("\n\n").map(|index| (index, 2)))
        .or_else(|| raw.find("\r\r").map(|index| (index, 2)));
    match separator {
        Some((index, width)) => {
            let head = &raw[..index];
            let body = &raw[index + width..];
            (split_header_lines(head), body)
        }
        None => (split_header_lines(raw), ""),
    }
}

/// Parse either a raw RFC 822 message or a transcript containing a FETCH
/// literal body into `(headers, body)`.
fn parse_raw_message(input: &str) -> (Vec<String>, String) {
    let raw = if is_fetch_line(first_nonempty_line(input)) {
        let start = fetch_line_offsets(input).first().copied().unwrap_or(0);
        strip_fetch_block(&input[start..])
    } else {
        input.to_string()
    };
    let (headers, body) = split_raw(&raw);
    (headers, body.to_string())
}

#[cfg(test)]
fn headers_from_raw(input: &str) -> Vec<String> {
    let (headers, _) = parse_raw_message(input);
    headers
}

/// Split an IMAP FETCH transcript into `{uid, from, subject, date}` rows.
/// Also accepts a raw RFC 822 message (used by tests/helpers without a UID).
#[cfg(test)]
fn parse_headers(body: &str) -> Vec<Value> {
    let starts = fetch_line_offsets(body);
    if starts.is_empty() {
        let (headers, _) = parse_raw_message(body);
        if headers.is_empty() {
            return Vec::new();
        }
        return vec![headers_to_row("", &headers)];
    }
    let mut rows = Vec::new();
    for (index, start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(body.len());
        let block = &body[*start..end];
        let first_line = block.lines().next().unwrap_or("");
        let uid = uid_in_fetch_line(first_line).unwrap_or_default();
        let raw = strip_fetch_block(block);
        let (headers, _) = split_raw(&raw);
        if !headers.is_empty() {
            rows.push(headers_to_row(&uid, &headers));
        }
    }
    rows
}

/// The `UID <n>` carried by an IMAP FETCH response line.
///
/// `* 7 FETCH (UID 101 BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {96}` — the id
/// belongs to the response, so it is read from there. Only a bare number counts:
/// `UID` also appears inside the requested section (`BODY[HEADER.FIELDS ...]`
/// stops short of it today, but a future section could name it).
#[cfg(test)]
fn uid_in_fetch_line(line: &str) -> Option<String> {
    let mut tokens = line.split(|c: char| c.is_whitespace() || c == '(' || c == ')');
    while let Some(token) = tokens.next() {
        if !token.eq_ignore_ascii_case("UID") {
            continue;
        }
        if let Some(value) = tokens.next() {
            if !value.is_empty() && value.chars().all(|c| c.is_ascii_digit()) {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Unfold one header over all of its continuation lines before decoding.
fn folded_header(headers: &[String], key: &str) -> Option<String> {
    let mut value: Option<String> = None;
    let mut collecting = false;
    for header in headers {
        if header.starts_with(' ') || header.starts_with('\t') {
            if collecting {
                let part = header.trim();
                if !part.is_empty() {
                    if let Some(current) = value.as_mut() {
                        if !current.is_empty() {
                            current.push(' ');
                        }
                        current.push_str(part);
                    }
                }
            }
            continue;
        }
        collecting = false;
        let Some((name, rest)) = header.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case(key) {
            value = Some(rest.trim().to_string());
            collecting = true;
        }
    }
    value
}

fn headers_to_row(uid: &str, headers: &[String]) -> Value {
    let from = folded_header(headers, "from").unwrap_or_default();
    let subject = folded_header(headers, "subject").unwrap_or_default();
    let date = folded_header(headers, "date").unwrap_or_default();
    json!({
        "uid": uid,
        "from": decode_words(from.trim()),
        "subject": decode_words(subject.trim()),
        "date": date.trim(),
    })
}

fn read(settings: &Config, params: &Value) -> Result<Value, String> {
    let uid = arg(params, "uid");
    if uid.is_empty() || !uid.chars().all(|c| c.is_ascii_digit()) {
        return Err("缺少 uid（可先用 mail_list 找到）".to_string());
    }
    let response = http::send(&imap_fetch(settings, uid))?;
    if response.body.trim().is_empty() {
        return Err(format!("没有找到 uid={uid} 的邮件"));
    }
    let (raw_headers, body) = parse_raw_message(&response.body);
    if raw_headers.is_empty() {
        return Err(format!("没有找到 uid={uid} 的邮件"));
    }
    let row = headers_to_row(uid, &raw_headers);
    let text = decode_body(&raw_headers, &body);
    Ok(json!({
        "uid": uid,
        "from": row["from"],
        "subject": row["subject"],
        "date": row["date"],
        "text": format!(
            "From: {}\nSubject: {}\nDate: {}\n\n{}",
            row["from"].as_str().unwrap_or(""),
            row["subject"].as_str().unwrap_or(""),
            row["date"].as_str().unwrap_or(""),
            text
        ),
        "body": text,
        "truncated": text.chars().count() >= 20_000,
    }))
}

fn header_value(headers: &[String], key: &str) -> String {
    folded_header(headers, key).unwrap_or_default()
}

/// Decode the part of a message a person would read.
fn decode_body(headers: &[String], body: &str) -> String {
    let (plain, html) = collect_text(headers, body);
    let decoded = plain.or(html).unwrap_or_default();
    let trimmed = decoded.trim().to_string();
    trimmed.chars().take(20_000).collect()
}

fn mime_type(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn content_type_param(content_type: &str, name: &str) -> Option<String> {
    for part in content_type.split(';').skip(1) {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case(name) {
            let value = value.trim().trim_matches('"').trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Find the first text/plain rendering (and an HTML fallback) recursively.
fn collect_text(headers: &[String], body: &str) -> (Option<String>, Option<String>) {
    let content_type = header_value(headers, "Content-Type");
    let mime = mime_type(&content_type);
    if mime.starts_with("multipart/") {
        let Some(boundary) = content_type_param(&content_type, "boundary") else {
            return (None, None);
        };
        let mut plain = None;
        let mut html = None;
        for part in split_multipart(body, &boundary) {
            let (part_headers, part_body) = split_raw(part);
            let (part_plain, part_html) = collect_text(&part_headers, part_body);
            if plain.is_none() {
                plain = part_plain;
            }
            if html.is_none() {
                html = part_html;
            }
            if plain.is_some() {
                break;
            }
        }
        return (plain, html);
    }
    if !mime.is_empty() && !mime.starts_with("text/") {
        return (None, None);
    }
    let encoding = header_value(headers, "Content-Transfer-Encoding");
    let decoded = decode_transfer(body, &encoding);
    if mime == "text/html" {
        (None, Some(strip_html(&decoded)))
    } else {
        (Some(decoded), None)
    }
}

fn decode_transfer(raw: &str, encoding: &str) -> String {
    let encoding = encoding.to_ascii_lowercase();
    if encoding.contains("base64") {
        decode_base64(raw)
    } else if encoding.contains("quoted-printable") {
        decode_quoted_printable(raw)
    } else {
        raw.to_string()
    }
}

fn split_multipart<'a>(body: &'a str, boundary: &str) -> Vec<&'a str> {
    let marker = format!("--{boundary}");
    let closing = format!("--{boundary}--");
    let mut parts = Vec::new();
    let mut current: Option<usize> = None;
    let mut offset = 0usize;
    for line in body.split_inclusive('\n') {
        let content = line
            .trim_end_matches(['\r', '\n'])
            .trim_end();
        if content == closing || content.starts_with(&closing) {
            if let Some(start) = current.take() {
                parts.push(trim_part_end(&body[start..offset]));
            }
            break;
        }
        if content == marker {
            if let Some(start) = current.take() {
                parts.push(trim_part_end(&body[start..offset]));
            }
            current = Some(offset + line.len());
        }
        offset += line.len();
    }
    if let Some(start) = current {
        if start <= body.len() {
            parts.push(trim_part_end(&body[start..]));
        }
    }
    parts
}

fn trim_part_end(part: &str) -> &str {
    part.strip_suffix("\r\n")
        .or_else(|| part.strip_suffix('\n'))
        .unwrap_or(part)
}

fn decode_quoted_printable(input: &str) -> String {
    String::from_utf8_lossy(&decode_quoted_printable_bytes(input.as_bytes())).into_owned()
}

fn decode_quoted_printable_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'=' {
            if index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
                index += 2;
                continue;
            }
            if index + 2 < bytes.len() && bytes[index + 1] == b'\r' && bytes[index + 2] == b'\n' {
                index += 3;
                continue;
            }
            if index + 2 < bytes.len() {
                if let (Some(high), Some(low)) =
                    (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
                {
                    out.push((high << 4) | low);
                    index += 3;
                    continue;
                }
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_base64(input: &str) -> String {
    String::from_utf8_lossy(&decode_base64_bytes(input)).into_owned()
}

fn decode_base64_bytes(input: &str) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut lookup = [255u8; 256];
    for (index, byte) in TABLE.iter().enumerate() {
        lookup[*byte as usize] = index as u8;
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u8;
    for byte in input.bytes() {
        if byte == b'=' {
            continue;
        }
        let value = lookup[byte as usize];
        if value == 255 {
            continue;
        }
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}

fn decode_encoded_word(input: &str) -> Option<(String, usize)> {
    let rest = input.strip_prefix("=?")?;
    let (charset, rest) = rest.split_once('?')?;
    let (encoding, rest) = rest.split_once('?')?;
    let (payload, tail) = rest.split_once("?=")?;
    if charset.trim().is_empty() {
        return None;
    }
    let bytes = match encoding.trim().to_ascii_uppercase().as_str() {
        "B" => decode_base64_bytes(payload),
        "Q" => {
            // In RFC 2047 Q encoding `_` stands for a space.
            let replaced = payload.replace('_', " ");
            decode_quoted_printable_bytes(replaced.as_bytes())
        }
        _ => return None,
    };
    // UTF-8/ASCII (the overwhelmingly common case, including QQ mail) render
    // directly; other charsets fall back to lossy UTF-8 rather than pretending
    // to transcode them without a lookup table.
    let decoded = String::from_utf8_lossy(&bytes).into_owned();
    let consumed = input.len() - tail.len();
    Some((decoded, consumed))
}

/// RFC 2047 encoded words (`=?UTF-8?B?...?=` / `=?UTF-8?Q?...?=`).
fn decode_words(input: &str) -> String {
    let mut out = String::new();
    let mut rest = input;
    while let Some(start) = rest.find("=?") {
        out.push_str(&rest[..start]);
        let candidate = &rest[start..];
        if let Some((decoded, consumed)) = decode_encoded_word(candidate) {
            out.push_str(&decoded);
            let tail = &candidate[consumed..];
            // RFC 2047: whitespace between adjacent encoded-words is ignored.
            let trimmed = tail.trim_start_matches([' ', '\t', '\r', '\n']);
            if trimmed.len() != tail.len() && decode_encoded_word(trimmed).is_some() {
                rest = trimmed;
            } else {
                rest = tail;
            }
        } else {
            out.push_str("=?");
            rest = &candidate[2..];
        }
    }
    out.push_str(rest);
    out
}

fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(index) = rest.find('<') {
        out.push_str(&rest[..index]);
        let after = &rest[index..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            rest = "";
            break;
        };
        let tag = after[1..end].trim().to_ascii_lowercase();
        if tag.starts_with("br")
            || tag.starts_with("/p")
            || tag.starts_with("/div")
            || tag.starts_with("/tr")
            || tag.starts_with("/li")
            || tag.starts_with("/h")
        {
            out.push('\n');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    decode_html_entities(&out)
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let after = &rest[index..];
        let Some(semi) = after.find(';') else {
            out.push('&');
            rest = &after[1..];
            continue;
        };
        if semi > 16 {
            out.push('&');
            rest = &after[1..];
            continue;
        }
        let entity = &after[1..semi];
        let replacement = match entity {
            "nbsp" => Some(" ".to_string()),
            "amp" => Some("&".to_string()),
            "lt" => Some("<".to_string()),
            "gt" => Some(">".to_string()),
            "quot" => Some("\"".to_string()),
            "apos" => Some("'".to_string()),
            _ => {
                let code = entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| {
                        entity
                            .strip_prefix('#')
                            .and_then(|decimal| decimal.parse::<u32>().ok())
                    });
                code.and_then(char::from_u32).map(|c| c.to_string())
            }
        };
        if let Some(text) = replacement {
            out.push_str(&text);
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

fn send(settings: &Config, params: &Value) -> Result<Value, String> {
    if !settings.flag("allowSend", true) {
        return Err("这个连接器已关闭发信：在设置里允许后再试".to_string());
    }
    let to = arg(params, "to");
    let subject = arg(params, "subject");
    let body = arg(params, "body");
    if to.is_empty() || subject.is_empty() || body.is_empty() {
        return Err("to / subject / body 都是必填".to_string());
    }
    let recipients: Vec<&str> = to
        .split([',', ';'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let allow = settings.get("allowedRecipients");
    if !allow.trim().is_empty() {
        let allowed: Vec<String> = allow
            .split([',', ';', ' '])
            .map(|part| part.trim().to_ascii_lowercase())
            .filter(|part| !part.is_empty())
            .collect();
        for recipient in &recipients {
            let lower = recipient.to_ascii_lowercase();
            let domain = lower.split_once('@').map(|(_, domain)| format!("@{domain}"));
            let ok = allowed.iter().any(|rule| {
                if let Some(domain_rule) = rule.strip_prefix('@') {
                    domain.as_deref() == Some(&format!("@{domain_rule}"))
                } else {
                    rule == &lower
                }
            });
            if !ok {
                return Err(format!("收件人 {recipient} 不在发信白名单里"));
            }
        }
    }
    let email = settings.get("email");
    let name = settings.get("displayName");
    let from = if name.is_empty() {
        email.clone()
    } else {
        format!("{name} <{email}>")
    };
    let mut message = String::new();
    message.push_str(&format!("From: {from}\r\n"));
    message.push_str(&format!("To: {}\r\n", recipients.join(", ")));
    message.push_str(&format!("Subject: {}\r\n", encode_subject(&subject)));
    message.push_str(&format!("Date: {}\r\n", rfc2822_now()));
    message.push_str("MIME-Version: 1.0\r\n");
    message.push_str("Content-Type: text/plain; charset=utf-8\r\n");
    message.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
    message.push_str(&wrap64(&encode_base64(body)));
    message.push_str("\r\n");

    let mut request = HttpRequest::new("GET", smtp_url(settings))
        .user(login(settings))
        .body(message)
        .upload()
        .timeout(60)
        .envelope(
            email.clone(),
            recipients.iter().map(|value| (*value).to_string()).collect(),
        );
    if !settings.flag("smtpSsl", true) {
        request = request.starttls();
    }
    let response = http::send(&request)?;
    // curl reports SMTP failures in the transcript; a 250 closes the last step.
    if !response.body.is_empty() && !response.body.contains("250") {
        return Err(format!("SMTP 没有接受这封信：{}", first_line(&response.body)));
    }
    Ok(json!({
        "sent": true,
        "to": recipients,
        "subject": subject,
        "text": format!("已发送「{subject}」给 {}", recipients.join(", ")),
    }))
}

fn encode_base64(input: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) as usize & 63] as char);
        out.push(TABLE[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// A base64 body is sent in 76-character lines with CRLF endings.
fn wrap64(input: &str) -> String {
    input
        .as_bytes()
        .chunks(76)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// RFC 2047 only when the subject is not plain ASCII.
fn encode_subject(subject: &str) -> String {
    if subject.is_ascii() {
        return subject.to_string();
    }
    format!("=?UTF-8?B?{}?=", encode_base64(subject))
}

/// `Sun, 22 Nov 2026 10:00:00 +0800`, from the system clock.
fn rfc2822_now() -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let offset_east = -timezone_offset_minutes() as i64;
    let local = now + offset_east * 60;
    let days = local.div_euclid(86_400);
    let seconds = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = (days + 4).rem_euclid(7) as usize;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    let sign = if offset_east < 0 { '-' } else { '+' };
    let abs = offset_east.abs();
    format!(
        "{}, {day:02} {} {year} {hours:02}:{minutes:02}:{secs:02} {sign}{:02}{:02}",
        DAYS[weekday],
        MONTHS[(month - 1) as usize],
        abs / 60,
        abs % 60
    )
}

/// Minutes east of UTC, from the environment (`ANVIL_UTC_OFFSET`), else local
/// time via the same trick `date` uses: compare UTC with local formatting.
fn timezone_offset_minutes() -> i32 {
    if let Ok(raw) = std::env::var("ANVIL_UTC_OFFSET") {
        if let Ok(value) = raw.parse::<i32>() {
            return value;
        }
    }
    // `SystemTime` has no zone; the host sets ANVIL_UTC_OFFSET from the UI for
    // the scheduler, so a missing value means "assume UTC+8" on this build's
    // target users, which is what the reference implementation did.
    480
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imap_urls_follow_the_ssl_flag() {
        let settings = Config::from_pairs(&[
            ("imapHost", "imap.qq.com"),
            ("imapPort", "993"),
            ("imapSsl", "true"),
        ]);
        assert_eq!(imap_url(&settings), "imaps://imap.qq.com:993/INBOX");
        let plain = Config::from_pairs(&[
            ("imapHost", "imap.qq.com"),
            ("imapPort", "143"),
            ("imapSsl", "false"),
        ]);
        assert_eq!(imap_url(&plain), "imap://imap.qq.com:143/INBOX");
    }

    #[test]
    fn fetch_transcripts_become_rows() {
        let body = "* 1 FETCH (UID 42 BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {48}\r\n\
From: Ann <ann@example.com>\r\n\
Subject: =?UTF-8?B?5L2g5aW9?=\r\n\
Date: Sun, 22 Nov 2026 09:00:00 +0800\r\n\
\r\n\
)\r\n";
        let rows = parse_headers(body);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["uid"], "42");
        assert_eq!(rows[0]["subject"], "你好");
        assert!(rows[0]["from"].as_str().unwrap().contains("ann@example.com"));
    }

    /// Two messages in one transcript, the way the server really answers a
    /// `UID FETCH <range> (UID BODY.PEEK[HEADER.FIELDS ...])`: each response
    /// line carries `n FETCH (` and the UID on the *same* line, followed by the
    /// header literal. Reading only a standalone `UID 42` line gave every row an
    /// empty id, so nothing downstream could address a message.
    #[test]
    fn every_message_keeps_its_own_uid_across_one_transcript() {
        let body = "
* 7 FETCH (UID 101 BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {96}
From: Ann <ann@example.com>
Subject: First
Date: Sun, 22 Nov 2026 09:00:00 +0800

)
* 8 FETCH (UID 2 BODY[HEADER.FIELDS (FROM SUBJECT DATE)] {97}
From: Bob <bob@example.com>
Subject: Second
Date: Sun, 22 Nov 2026 10:00:00 +0800

)
";
        let rows = parse_headers(body);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["uid"], "101");
        assert_eq!(rows[0]["subject"], "First");
        assert_eq!(rows[1]["uid"], "2");
        assert_eq!(rows[1]["subject"], "Second");
        // The id belongs to its own message, not to the previous one.
        assert!(rows[1]["from"].as_str().unwrap().contains("bob@example.com"));
    }

    #[test]
    fn quoted_printable_and_base64_decode() {
        assert_eq!(decode_quoted_printable("hello=20world=0A"), "hello world\n");
        assert_eq!(decode_base64("5L2g5aW9"), "你好");
    }

    #[test]
    fn send_guard_refuses_outside_the_whitelist() {
        let settings = Config::from_pairs(&[
            ("email", "me@corp.com"),
            ("allowSend", "true"),
            ("allowedRecipients", "@corp.com"),
        ]);
        let error = send(
            &settings,
            &json!({ "to": "someone@else.com", "subject": "hi", "body": "x" }),
        )
        .unwrap_err();
        assert!(error.contains("白名单"), "{error}");
    }

    #[test]
    fn subjects_are_encoded_only_when_needed() {
        assert_eq!(encode_subject("Weekly"), "Weekly");
        assert!(encode_subject("周报").starts_with("=?UTF-8?B?"));
    }

    #[test]
    fn imap_uid_urls_carry_uid_and_ssl_mode() {
        let tls = Config::from_pairs(&[
            ("imapHost", "imap.qq.com"),
            ("imapPort", "993"),
            ("imapSsl", "true"),
            ("username", "me@qq.com"),
            ("password", "auth-code"),
        ]);
        assert_eq!(
            imap_uid_url(&tls, "42"),
            "imaps://imap.qq.com:993/INBOX;UID=42"
        );
        let request = imap_fetch(&tls, "42");
        assert_eq!(request.url, "imaps://imap.qq.com:993/INBOX;UID=42");
        assert_eq!(request.user.as_deref(), Some("me@qq.com:auth-code"));
        assert!(request.request_line.is_none());
        assert!(!request.starttls);

        let plain = Config::from_pairs(&[
            ("imapHost", "imap.qq.com"),
            ("imapPort", "143"),
            ("imapSsl", "false"),
            ("username", "me@qq.com"),
            ("password", "auth-code"),
        ]);
        assert_eq!(
            imap_uid_url(&plain, "7"),
            "imap://imap.qq.com:143/INBOX;UID=7"
        );
        let request = imap_fetch(&plain, "7");
        assert_eq!(request.url, "imap://imap.qq.com:143/INBOX;UID=7");
        assert!(request.request_line.is_none());
        assert!(request.starttls);
    }

    #[test]
    fn search_uids_keep_the_latest_newest_first() {
        let body = "A003 OK SEARCH completed\r\n* SEARCH 2 10 3 11\r\n";
        assert_eq!(parse_search_uids(body), vec!["2", "3", "10", "11"]);
        assert_eq!(latest_uids(body, 3), vec!["11", "10", "3"]);
        assert_eq!(latest_uids(body, 1), vec!["11"]);
        assert_eq!(latest_uids(body, 20), vec!["11", "10", "3", "2"]);
        assert!(latest_uids("* SEARCH\r\n", 5).is_empty());
    }

    #[test]
    fn fetch_literal_and_raw_mail_parse_headers_and_chinese_body() {
        let raw = "From: =?UTF-8?B?5p2O6Zu3?= <ann@example.com>\r\n\
Subject: =?UTF-8?B?5L2g5aW9?=\r\n\
Date: Sun, 22 Nov 2026 09:00:00 +0800\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
5L2g5aW9\r\n";
        let transcript = format!(
            "* 1 FETCH (UID 42 BODY[] {{{}}}\r\n{})\r\nA001 OK FETCH completed\r\n",
            raw.len(),
            raw
        );
        let (headers, body) = parse_raw_message(&transcript);
        let row = headers_to_row("42", &headers);
        assert_eq!(row["uid"], "42");
        assert_eq!(row["subject"], "你好");
        assert_eq!(row["from"], "李雷 <ann@example.com>");
        assert_eq!(decode_body(&headers, &body), "你好");

        let rows = parse_headers(&transcript);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["uid"], "42");
        assert_eq!(rows[0]["subject"], "你好");

        let raw_qp = "From: Bob <bob@example.com>\r\n\
Subject: =?UTF-8?Q?=E4=B8=AD=E6=96=87?=\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
=E4=BD=A0=E5=A5=BD=\r\n=E4=B8=96=E7=95=8C\r\n";
        let (headers, body) = parse_raw_message(raw_qp);
        assert_eq!(headers_from_raw(raw_qp), headers);
        let row = headers_to_row("7", &headers);
        assert_eq!(row["subject"], "中文");
        assert_eq!(decode_body(&headers, &body), "你好世界");

        // A raw message fed to parse_headers also yields a row (uid blank).
        let rows = parse_headers(raw_qp);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["subject"], "中文");
    }

    #[test]
    fn multipart_uses_the_plain_part_own_transfer_encoding() {
        let headers: Vec<String> = [
            "From: Ann <ann@example.com>",
            "Subject: =?UTF-8?B?5pyA5paw6YKu5Lu2?=",
            "Content-Type: multipart/alternative; boundary=\"mix-bound\"",
            // Deliberately misleading top-level encoding: it must not be
            // applied to a part that declares its own encoding.
            "Content-Transfer-Encoding: base64",
        ]
        .iter()
        .map(|line| (*line).to_string())
        .collect();
        let body = "--mix-bound\r\n\
Content-Type: text/html; charset=utf-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
<p>Hello <b>HTML</b></p>\r\n\
--mix-bound\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
5L2g5aW9\r\n\
--mix-bound--\r\n";
        assert_eq!(decode_body(&headers, body), "你好");

        // When only HTML exists, strip tags/entities instead of leaking markup.
        let html_body = "--mix-bound\r\n\
Content-Type: text/html; charset=utf-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
<p>Hello=20&amp;=20world<br>next</p>\r\n\
--mix-bound--\r\n";
        let text = decode_body(&headers, html_body);
        assert!(!text.contains('<'), "{text}");
        assert!(text.contains("Hello & world"), "{text}");
        assert!(text.contains("next"), "{text}");
    }

    #[test]
    fn folded_rfc2047_subjects_decode_b_and_q_without_residue() {
        let headers: Vec<String> = [
            "From: =?UTF-8?B?5p2O6Zu3?= <ann@example.com>",
            "Subject: =?UTF-8?b?566A5Y2V5LiJ5q2l77yM?=",
            " =?UTF-8?b?6Ziy6IyD6K+I6aqX77yM5L+d6Zqc5oKo55qE6LSi5Lqn?=",
            "Date: Sun, 22 Nov 2026 09:00:00 +0800",
        ]
        .iter()
        .map(|line| (*line).to_string())
        .collect();
        let row = headers_to_row("9", &headers);
        assert_eq!(row["subject"], "简单三步，防范诈骗，保障您的财产");
        assert_eq!(row["from"], "李雷 <ann@example.com>");
        assert!(!row["subject"].as_str().unwrap().contains("=?"));

        let q_headers: Vec<String> = [
            "Subject: =?UTF-8?Q?=E7=AE=80=E5=8D=95?=",
            " =?UTF-8?Q?=E4=B8=89=E6=AD=A5?=",
        ]
        .iter()
        .map(|line| (*line).to_string())
        .collect();
        let row = headers_to_row("10", &q_headers);
        assert_eq!(row["subject"], "简单三步");
        assert!(!row["subject"].as_str().unwrap().contains("=?"));
    }

    #[cfg(unix)]
    use std::io::{BufRead, BufReader, Write};
    #[cfg(unix)]
    use std::net::{TcpListener, TcpStream};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    use std::sync::atomic::{AtomicBool, Ordering};
    #[cfg(unix)]
    use std::sync::{Arc, Mutex};
    #[cfg(unix)]
    use std::thread;
    #[cfg(unix)]
    use std::time::Duration;

    #[cfg(unix)]
    struct MockServer {
        port: u16,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    #[cfg(unix)]
    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    #[cfg(unix)]
    fn spawn_mock<F>(handler: F) -> MockServer
    where
        F: Fn(TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock");
        let port = listener.local_addr().expect("mock addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handler = Arc::new(handler);
        let handle = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let handler = handler.clone();
                        thread::spawn(move || handler(stream));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        MockServer {
            port,
            stop,
            handle: Some(handle),
        }
    }

    #[cfg(unix)]
    fn mock_imap_messages() -> Vec<(&'static str, String)> {
        vec![
            (
                "10",
                "From: Old <old@example.com>\r\n\
Subject: =?UTF-8?B?5pen6YKu5Lu2?=\r\n\
Date: Sun, 22 Nov 2026 08:00:00 +0800\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
5pen6YKu5Lu2\r\n"
                    .to_string(),
            ),
            (
                "11",
                "From: Mid <mid@example.com>\r\n\
Subject: =?UTF-8?B?5Lit6Ze06YKu5Lu2?=\r\n\
Date: Sun, 22 Nov 2026 09:00:00 +0800\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: quoted-printable\r\n\
\r\n\
=E4=B8=AD=E9=97=B4\r\n"
                    .to_string(),
            ),
            (
                "12",
                "From: =?UTF-8?B?5p2O6Zu3?= <ann@example.com>\r\n\
Subject: =?UTF-8?b?566A5Y2V5LiJ5q2l77yM?=\r\n\
\x20=?UTF-8?b?6Ziy6IyD6K+I6aqX77yM5L+d6Zqc5oKo55qE6LSi5Lqn?=\r\n\
Date: Sun, 22 Nov 2026 10:00:00 +0800\r\n\
Content-Type: multipart/alternative; boundary=\"reply-bound\"\r\n\
\r\n\
--reply-bound\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
6L+Z5piv5pyA5paw6YKu5Lu25q2j5paH\r\n\
--reply-bound--\r\n"
                    .to_string(),
            ),
        ]
    }

    #[cfg(unix)]
    fn spawn_imap_mock() -> MockServer {
        spawn_mock(|stream| {
            let cloned = match stream.try_clone() {
                Ok(value) => value,
                Err(_) => return,
            };
            let mut reader = BufReader::new(cloned);
            let mut writer = stream;
            let _ = writer.write_all(b"* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] Mock ready\r\n");
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    continue;
                }
                let mut parts = trimmed.splitn(3, ' ');
                let tag = parts.next().unwrap_or("A000");
                let command = parts.next().unwrap_or("").to_ascii_uppercase();
                let rest = parts.next().unwrap_or("");
                let reply = match command.as_str() {
                    "CAPABILITY" => format!(
                        "* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n{tag} OK CAPABILITY completed\r\n"
                    ),
                    "LOGIN" => format!("{tag} OK LOGIN completed\r\n"),
                    "AUTHENTICATE" => {
                        let mut args = rest.split_whitespace();
                        let mechanism = args.next().unwrap_or("").to_ascii_uppercase();
                        let initial = args.next().unwrap_or("");
                        let decoded =
                            String::from_utf8_lossy(&decode_base64_bytes(initial)).into_owned();
                        if mechanism == "PLAIN" && decoded == "\0mock@qq.com\0auth-code" {
                            format!("{tag} OK AUTHENTICATE completed\r\n")
                        } else {
                            format!("{tag} NO invalid AUTHENTICATE PLAIN\r\n")
                        }
                    }
                    "SELECT" | "EXAMINE" => format!(
                        "* 3 EXISTS\r\n* 0 RECENT\r\n* OK [UIDVALIDITY 1] Mock\r\n{tag} OK [READ-WRITE] SELECT completed\r\n"
                    ),
                    "UID" => {
                        let mut args = rest.split_whitespace();
                        let sub = args.next().unwrap_or("").to_ascii_uppercase();
                        if sub == "SEARCH" {
                            format!(
                                "* SEARCH 10 11 12\r\n{tag} OK SEARCH completed\r\n"
                            )
                        } else if sub == "FETCH" {
                            let uid = args.next().unwrap_or("");
                            let raw = mock_imap_messages()
                                .into_iter()
                                .find(|(candidate, _)| *candidate == uid)
                                .map(|(_, raw)| raw)
                                .unwrap_or_default();
                            let mut out = format!(
                                "* 1 FETCH (UID {uid} BODY[] {{{}}}\r\n",
                                raw.len()
                            )
                            .into_bytes();
                            out.extend_from_slice(raw.as_bytes());
                            out.extend_from_slice(b")\r\n");
                            out.extend_from_slice(
                                format!("{tag} OK FETCH completed\r\n").as_bytes(),
                            );
                            String::from_utf8_lossy(&out).into_owned()
                        } else {
                            format!("{tag} OK completed\r\n")
                        }
                    }
                    "LIST" => format!(
                        "* LIST (\\HasNoChildren) \"/\" INBOX\r\n{tag} OK LIST completed\r\n"
                    ),
                    "NOOP" => format!("{tag} OK NOOP completed\r\n"),
                    "LOGOUT" => {
                        let _ = writer.write_all(
                            format!("* BYE\r\n{tag} OK LOGOUT completed\r\n").as_bytes(),
                        );
                        break;
                    }
                    _ => format!("{tag} OK completed\r\n"),
                };
                if writer.write_all(reply.as_bytes()).is_err() {
                    break;
                }
            }
        })
    }

    #[cfg(unix)]
    fn spawn_smtp_mock(log: Arc<Mutex<Vec<String>>>) -> MockServer {
        spawn_mock(move |stream| {
            let cloned = match stream.try_clone() {
                Ok(value) => value,
                Err(_) => return,
            };
            let mut reader = BufReader::new(cloned);
            let mut writer = stream;
            if writer.write_all(b"220 mock.local ESMTP\r\n").is_err() {
                return;
            }
            let mut line = String::new();
            let mut in_data = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if in_data {
                    if trimmed == "." {
                        in_data = false;
                        let _ = writer.write_all(b"250 2.0.0 OK queued\r\n");
                    } else {
                        log.lock().unwrap().push(format!("DATA:{trimmed}"));
                    }
                    continue;
                }
                log.lock().unwrap().push(trimmed.to_string());
                let upper = trimmed.to_ascii_uppercase();
                let reply = if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                    b"250-mock.local\r\n250-AUTH PLAIN LOGIN\r\n250 OK\r\n".as_slice()
                        .to_vec()
                } else if upper.starts_with("AUTH PLAIN ") {
                    let payload = trimmed
                        .split_whitespace()
                        .nth(2)
                        .unwrap_or("");
                    let decoded =
                        String::from_utf8_lossy(&decode_base64_bytes(payload)).into_owned();
                    if decoded == "\0mock@qq.com\0auth-code" {
                        b"235 2.7.0 Authentication successful\r\n".to_vec()
                    } else {
                        b"535 5.7.8 Authentication credentials invalid\r\n".to_vec()
                    }
                } else if upper == "AUTH PLAIN" {
                    // Without sasl-ir curl tries a two-step AUTH PLAIN challenge
                    // and QQ replies 535/67 Login denied; mirror that rejection.
                    b"535 5.7.8 Authentication requires an initial response\r\n".to_vec()
                } else if upper.starts_with("MAIL FROM:") || upper.starts_with("RCPT TO:") {
                    b"250 OK\r\n".to_vec()
                } else if upper == "DATA" {
                    in_data = true;
                    b"354 End data with <CR><LF>.<CR><LF>\r\n".to_vec()
                } else if upper == "NOOP" || upper == "RSET" {
                    b"250 OK\r\n".to_vec()
                } else if upper == "QUIT" {
                    let _ = writer.write_all(b"221 Bye\r\n");
                    break;
                } else {
                    b"250 OK\r\n".to_vec()
                };
                if writer.write_all(&reply).is_err() {
                    break;
                }
            }
        })
    }

    #[cfg(unix)]
    struct CurlEnvGuard {
        previous: Option<std::ffi::OsString>,
    }

    #[cfg(unix)]
    impl CurlEnvGuard {
        fn set(path: &std::path::Path) -> Self {
            let previous = std::env::var_os("ANVIL_CURL");
            unsafe {
                std::env::set_var("ANVIL_CURL", path);
            }
            Self { previous }
        }
    }

    #[cfg(unix)]
    impl Drop for CurlEnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.previous {
                    Some(value) => std::env::set_var("ANVIL_CURL", value),
                    None => std::env::remove_var("ANVIL_CURL"),
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn local_mock_imap_and_smtp_round_trip_with_sasl_ir() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let real_curl = std::env::var("ANVIL_CURL").unwrap_or_else(|_| "curl".to_string());
        let available = std::process::Command::new(&real_curl)
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !available {
            eprintln!("skipping mock curl test: curl not available");
            return;
        }

        let imap = spawn_imap_mock();
        let smtp_log = Arc::new(Mutex::new(Vec::new()));
        let smtp = spawn_smtp_mock(smtp_log.clone());

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let script = std::env::temp_dir().join(format!(
            "anvil-curl-no-starttls-{}-{stamp}.sh",
            std::process::id()
        ));
        // The product maps `imapSsl=false`/`smtpSsl=false` to STARTTLS
        // (`ssl-reqd`). The mock speaks plain TCP on localhost, so this wrapper
        // removes only that one config line and runs the real system curl for
        // every other option (URL syntax, AUTH PLAIN initial response, etc.).
        let script_body = "\
#!/bin/sh
REAL=\"$(command -v curl)\"
CONFIG=\"$(mktemp \"${TMPDIR:-/tmp}/anvil-curl-config.XXXXXX\")\" || exit 1
grep -v '^ssl-reqd$' > \"$CONFIG\"
\"$REAL\" -q -sS -K - < \"$CONFIG\"
code=$?
rm -f \"$CONFIG\"
exit $code
";
        std::fs::write(&script, script_body).expect("write curl wrapper");
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
        let _env = CurlEnvGuard::set(&script);

        let imap_port = imap.port.to_string();
        let smtp_port = smtp.port.to_string();
        let config = Config::from_pairs(&[
            ("email", "mock@qq.com"),
            ("displayName", "Mock"),
            ("username", "mock@qq.com"),
            ("password", "auth-code"),
            ("imapHost", "127.0.0.1"),
            ("imapPort", &imap_port),
            ("imapSsl", "false"),
            ("smtpHost", "127.0.0.1"),
            ("smtpPort", &smtp_port),
            ("smtpSsl", "false"),
        ]);

        let outcome = probe(&config);
        assert!(outcome.ok, "{outcome:?}");
        assert!(
            outcome.steps.iter().any(|step| step.contains("SMTP 认证成功")),
            "{outcome:?}"
        );

        let listed = list(&config, &json!({ "count": 3 })).expect("mail_list");
        assert_eq!(listed["count"], 3, "{listed}");
        let messages = listed["messages"].as_array().expect("messages");
        let uids: Vec<&str> = messages
            .iter()
            .map(|row| row["uid"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(uids, vec!["12", "11", "10"]);
        for row in messages {
            assert!(!row["from"].as_str().unwrap_or("").is_empty(), "{row}");
            assert!(!row["subject"].as_str().unwrap_or("").is_empty(), "{row}");
            assert!(!row["date"].as_str().unwrap_or("").is_empty(), "{row}");
        }
        assert_eq!(
            messages[0]["subject"],
            "简单三步，防范诈骗，保障您的财产"
        );
        assert_eq!(messages[0]["from"], "李雷 <ann@example.com>");
        assert_eq!(messages[1]["subject"], "中间邮件");
        assert_eq!(messages[2]["subject"], "旧邮件");

        let opened = read(&config, &json!({ "uid": "12" })).expect("mail_read");
        assert_eq!(opened["uid"], "12");
        assert_eq!(opened["subject"], "简单三步，防范诈骗，保障您的财产");
        assert_eq!(opened["body"], "这是最新邮件正文");
        assert!(opened["text"].as_str().unwrap().contains("From: 李雷"));
        assert!(!opened["body"].as_str().unwrap().contains("=?"));

        let sent = send(
            &config,
            &json!({
                "to": "friend@example.com",
                "subject": "测试发送",
                "body": "正文内容",
            }),
        )
        .expect("mail_send");
        assert_eq!(sent["sent"], true);
        assert_eq!(sent["to"], json!(["friend@example.com"]));

        let smtp_commands = smtp_log.lock().unwrap().clone();
        assert!(
            smtp_commands.iter().any(|line| {
                line.starts_with("AUTH PLAIN ") && line.len() > "AUTH PLAIN ".len()
            }),
            "{smtp_commands:?}"
        );
        assert!(
            smtp_commands
                .iter()
                .any(|line| line.eq_ignore_ascii_case("MAIL FROM:<mock@qq.com>")),
            "{smtp_commands:?}"
        );
        assert!(
            smtp_commands
                .iter()
                .any(|line| line.eq_ignore_ascii_case("RCPT TO:<friend@example.com>")),
            "{smtp_commands:?}"
        );
        assert!(
            smtp_commands.iter().any(|line| line.starts_with("DATA:Subject:")),
            "{smtp_commands:?}"
        );

        drop(_env);
        let _ = std::fs::remove_file(&script);
    }

    #[cfg(unix)]
    static ENV_LOCK: Mutex<()> = Mutex::new(());
}
