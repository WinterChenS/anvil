//! DingTalk Stream robot message payload parsing and frame ACKs.

use std::borrow::Cow;

use serde_json::Value;

/// Whether a conversation is a one-to-one chat or a group chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerKind {
    Direct,
    Group,
}

impl PeerKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            PeerKind::Direct => "direct",
            PeerKind::Group => "group",
        }
    }
}

/// Media kinds supported by DingTalk robot callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboundMediaKind {
    Image,
    File,
    Video,
}

/// One media attachment carried by an inbound message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundMedia {
    pub kind: InboundMediaKind,
    pub download_code: String,
    pub file_name: String,
    pub secondary_code: Option<String>,
}

/// Normalized inbound robot message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundMessage {
    pub msg_id: String,
    pub peer_kind: PeerKind,
    pub peer_key: String,
    pub peer_name: String,
    pub sender_staff_id: String,
    pub sender_id: String,
    pub sender_nick: String,
    pub chatbot_user_id: String,
    pub conversation_id: String,
    pub conversation_title: String,
    pub robot_code: String,
    pub text: String,
    pub media: Vec<InboundMedia>,
}

pub const ACK_CONTENT_TYPE: &str = "application/json";

fn content_object(value: &Value) -> Option<&Value> {
    value.get("content").filter(|v| v.is_object())
}

/// DingTalk sometimes encodes `content` as a JSON string. When it parses to
/// an object, treat it like an object so top-level and nested fields share the
/// same code paths. Non-JSON strings are left untouched for `text` messages.
fn normalized_payload(payload: &Value) -> Cow<'_, Value> {
    let Some(raw) = payload.get("content").and_then(Value::as_str) else {
        return Cow::Borrowed(payload);
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw.trim()) else {
        return Cow::Borrowed(payload);
    };
    if !parsed.is_object() {
        return Cow::Borrowed(payload);
    }
    let Some(mut object) = payload.as_object().cloned() else {
        return Cow::Borrowed(payload);
    };
    object.insert("content".to_string(), parsed);
    Cow::Owned(Value::Object(object))
}

/// Read `conversationType` from either the top level or `content`, accepting
/// both string ("1"/"2") and numeric (1/2) encodings.
fn conversation_type(payload: &Value) -> Option<String> {
    fn read(value: &Value) -> Option<String> {
        match value {
            Value::String(text) => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }
    }
    payload
        .get("conversationType")
        .and_then(read)
        .or_else(|| {
            content_object(payload)
                .and_then(|content| content.get("conversationType"))
                .and_then(read)
        })
}

/// Read a string field at the top level first, then inside `content`.
fn field_str<'a>(payload: &'a Value, key: &str) -> &'a str {
    if let Some(value) = payload.get(key).and_then(Value::as_str) {
        return value;
    }
    content_object(payload)
        .and_then(|content| content.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn media_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            value
                .get("content")
                .and_then(|content| content.get(key))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
}

/// Normalize display/text content: DingTalk quarter spaces become spaces,
/// then outer whitespace is trimmed (so `@bot\u{2005}` does not leave a tail).
fn normalize_text(raw: &str) -> String {
    raw.replace('\u{2005}', " ").trim().to_string()
}

fn text_field_value(value: &Value) -> Option<&str> {
    match value {
        Value::String(text) => Some(text.as_str()),
        Value::Object(_) => value.get("content").and_then(Value::as_str),
        _ => None,
    }
}

/// All `richText` arrays from the payload, checking `content` before top-level.
fn rich_text_arrays(payload: &Value) -> Vec<&Value> {
    let mut arrays: Vec<&Value> = Vec::new();
    if let Some(content) = content_object(payload) {
        if let Some(rich) = content.get("richText") {
            arrays.push(rich);
        }
        if let Some(rich) = content.get("richtext") {
            arrays.push(rich);
        }
    }
    if let Some(rich) = payload.get("richText") {
        arrays.push(rich);
    }
    if let Some(rich) = payload.get("richtext") {
        arrays.push(rich);
    }
    arrays
}

fn extract_text(payload: &Value, msg_type: &str) -> String {
    match msg_type {
        "text" => {
            if let Some(text) = payload.get("text").and_then(text_field_value) {
                return normalize_text(text);
            }
            if let Some(content) = content_object(payload) {
                if let Some(text) = content.get("text").and_then(text_field_value) {
                    return normalize_text(text);
                }
                if let Some(text) = content.as_str() {
                    return normalize_text(text);
                }
            }
            if let Some(text) = payload.get("content").and_then(Value::as_str) {
                return normalize_text(text);
            }
            String::new()
        }
        "richText" | "richtext" => {
            for array in rich_text_arrays(payload) {
                let Some(items) = array.as_array() else {
                    continue;
                };
                let mut joined = String::new();
                for item in items {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        joined.push_str(text);
                    } else if let Some(text) = item.as_str() {
                        joined.push_str(text);
                    }
                }
                let normalized = normalize_text(&joined);
                if !normalized.is_empty() {
                    return normalized;
                }
            }
            String::new()
        }
        "audio" => {
            let mut candidates: Vec<&Value> = Vec::new();
            if let Some(value) = payload.get("recognition") {
                candidates.push(value);
            }
            if let Some(content) = content_object(payload) {
                if let Some(value) = content.get("recognition") {
                    candidates.push(value);
                }
                if let Some(value) = content.get("audio") {
                    candidates.push(value);
                }
            }
            if let Some(value) = payload.get("audio") {
                candidates.push(value);
            }
            for candidate in candidates {
                let raw = if let Some(text) = candidate.as_str() {
                    Some(text)
                } else {
                    candidate.get("recognition").and_then(Value::as_str)
                };
                if let Some(text) = raw {
                    let normalized = normalize_text(text);
                    if !normalized.is_empty() {
                        return normalized;
                    }
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn parse_media_item(item: &Value, kind: InboundMediaKind) -> Option<InboundMedia> {
    let direct = media_field(item, "downloadCode").map(str::trim);
    let picture = media_field(item, "pictureDownloadCode").map(str::trim);
    let download_code = match direct {
        Some(code) => code.to_string(),
        None => picture?.to_string(),
    };
    let secondary_code = picture.map(str::to_string);
    let file_name = media_field(item, "fileName")
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    Some(InboundMedia {
        kind,
        download_code,
        file_name,
        secondary_code,
    })
}

fn rich_text_item_kind(item: &Value) -> InboundMediaKind {
    match item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "file" => InboundMediaKind::File,
        "video" => InboundMediaKind::Video,
        _ => InboundMediaKind::Image,
    }
}

/// Images embedded in a `richText` message (DingTalk puts picture items into
/// the `richText` array alongside text fragments).
fn extract_rich_text_media(payload: &Value) -> Vec<InboundMedia> {
    let mut media: Vec<InboundMedia> = Vec::new();
    for array in rich_text_arrays(payload) {
        let Some(items) = array.as_array() else {
            continue;
        };
        for item in items {
            let kind = rich_text_item_kind(item);
            if let Some(parsed) = parse_media_item(item, kind) {
                if !media.contains(&parsed) {
                    media.push(parsed);
                }
            }
        }
    }
    media
}

fn extract_media(payload: &Value, kind: InboundMediaKind) -> Vec<InboundMedia> {
    let media_value = payload
        .get("media")
        .or_else(|| content_object(payload).and_then(|content| content.get("media")));
    if let Some(value) = media_value {
        if let Some(items) = value.as_array() {
            let parsed: Vec<InboundMedia> = items
                .iter()
                .filter_map(|item| parse_media_item(item, kind))
                .collect();
            if !parsed.is_empty() {
                return parsed;
            }
        } else if value.is_object() {
            if let Some(media) = parse_media_item(value, kind) {
                return vec![media];
            }
        }
    }
    parse_media_item(payload, kind).into_iter().collect()
}

/// Parse a DingTalk Stream callback payload into an inbound message.
pub fn parse_robot_payload(payload: &Value) -> Option<InboundMessage> {
    let normalized = normalized_payload(payload);
    let payload = normalized.as_ref();
    let msg_id = field_str(payload, "msgId").trim();
    if msg_id.is_empty() {
        return None;
    }

    let sender_id = field_str(payload, "senderId").trim().to_string();
    let sender_staff_id = field_str(payload, "senderStaffId").trim().to_string();
    let chatbot_user_id = field_str(payload, "chatbotUserId").trim().to_string();
    if !chatbot_user_id.is_empty()
        && (sender_id == chatbot_user_id || sender_staff_id == chatbot_user_id)
    {
        return None;
    }

    let conversation_type = conversation_type(payload);
    let conversation_id = field_str(payload, "conversationId").trim().to_string();
    let conversation_title = field_str(payload, "conversationTitle").trim().to_string();
    let sender_nick = field_str(payload, "senderNick").trim().to_string();
    let robot_code = field_str(payload, "robotCode").trim().to_string();

    let (peer_kind, peer_key, peer_name) = match conversation_type.as_deref() {
        Some("1") => {
            if sender_staff_id.is_empty() {
                return None;
            }
            let name = if sender_nick.is_empty() {
                sender_staff_id.clone()
            } else {
                sender_nick.clone()
            };
            (PeerKind::Direct, sender_staff_id.clone(), name)
        }
        Some("2") => {
            if conversation_id.is_empty() {
                return None;
            }
            let name = if conversation_title.is_empty() {
                conversation_id.clone()
            } else {
                conversation_title.clone()
            };
            (PeerKind::Group, conversation_id.clone(), name)
        }
        _ => return None,
    };

    let msg_type = {
        let raw = field_str(payload, "msgtype").trim();
        if raw.is_empty() {
            field_str(payload, "msgType").trim()
        } else {
            raw
        }
    };
    let text = extract_text(payload, msg_type);
    let media_kind = match msg_type {
        "picture" => Some(InboundMediaKind::Image),
        "file" => Some(InboundMediaKind::File),
        "video" => Some(InboundMediaKind::Video),
        _ => None,
    };
    let media = match media_kind {
        Some(kind) => extract_media(payload, kind),
        None if matches!(msg_type, "richText" | "richtext") => extract_rich_text_media(payload),
        None => Vec::new(),
    };
    if text.is_empty() && media.is_empty() {
        return None;
    }

    Some(InboundMessage {
        msg_id: msg_id.to_string(),
        peer_kind,
        peer_key,
        peer_name,
        sender_staff_id,
        sender_id,
        sender_nick,
        chatbot_user_id,
        conversation_id,
        conversation_title,
        robot_code,
        text,
        media,
    })
}

fn ack_json(code: u16, message_id: &str, message: &str, data: &str) -> String {
    serde_json::json!({
        "code": code,
        "headers": {
            "messageId": message_id,
            "contentType": ACK_CONTENT_TYPE,
        },
        "message": message,
        "data": data,
    })
    .to_string()
}

/// ACK for a supported robot message callback.
pub fn ack_callback(message_id: &str) -> String {
    ack_json(200, message_id, "OK", r#"{"response":null}"#)
}

/// ACK for a SYSTEM ping, echoing the opaque data verbatim.
pub fn ack_ping(message_id: &str, data: &str) -> String {
    ack_json(200, message_id, "OK", data)
}

/// ACK for an EVENT frame.
pub fn ack_event(message_id: &str) -> String {
    ack_json(200, message_id, "OK", r#"{"status":"SUCCESS"}"#)
}

/// ACK for an unsupported callback topic.
pub fn ack_unsupported(message_id: &str) -> String {
    ack_json(404, message_id, "Not Found", r#"{"response":null}"#)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_text_direct_and_group_payloads() {
        let direct = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","senderNick":"张三","conversationId":"cid-1",
            "msgId":"m1","robotCode":"robot","msgtype":"text","text":{"content":"  你好\u{2005} "}
        });
        let msg = parse_robot_payload(&direct).expect("message");
        assert_eq!(msg.peer_kind, PeerKind::Direct);
        assert_eq!(msg.peer_key, "staff-1");
        assert_eq!(msg.text, "你好");
        assert_eq!(msg.peer_name, "张三");
        assert_eq!(msg.msg_id, "m1");
        assert_eq!(msg.sender_staff_id, "staff-1");
        assert_eq!(msg.sender_id, "sid");
        assert_eq!(msg.sender_nick, "张三");
        assert_eq!(msg.chatbot_user_id, "bot");
        assert_eq!(msg.conversation_id, "cid-1");
        assert_eq!(msg.robot_code, "robot");

        let group = json!({
            "conversationType":"2","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","conversationId":"cid-9","conversationTitle":"研发群",
            "msgId":"m2","msgtype":"text","text":{"content":"hi"}
        });
        let msg = parse_robot_payload(&group).expect("group");
        assert_eq!(msg.peer_kind, PeerKind::Group);
        assert_eq!(msg.peer_key, "cid-9");
        assert_eq!(msg.peer_name, "研发群");
        assert_eq!(msg.text, "hi");

        assert!(parse_robot_payload(&json!({"conversationType":"1","senderStaffId":"bot","senderId":"bot","chatbotUserId":"bot","msgId":"m3","msgtype":"text","text":{"content":"x"}})).is_none());

        let media = json!({"conversationType":"1","senderStaffId":"s","senderId":"x","msgId":"m4","msgtype":"picture","content":{"downloadCode":"dc","pictureDownloadCode":"pc"}});
        let msg = parse_robot_payload(&media).expect("media");
        assert_eq!(msg.media.len(), 1);
        assert_eq!(msg.media[0].kind, InboundMediaKind::Image);
        assert_eq!(msg.media[0].download_code, "dc");
        assert_eq!(msg.media[0].secondary_code.as_deref(), Some("pc"));
        assert_eq!(msg.text, "");
    }

    #[test]
    fn rejects_missing_ids_self_messages_and_bad_conversation_types() {
        let base = |extra: Value| {
            let mut value = json!({
                "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
                "chatbotUserId":"bot","senderNick":"张三","msgId":"m1",
                "msgtype":"text","text":{"content":"hi"}
            });
            for (key, val) in extra.as_object().unwrap() {
                value[key] = val.clone();
            }
            value
        };

        let mut missing = base(json!({}));
        missing.as_object_mut().unwrap().remove("msgId");
        assert!(parse_robot_payload(&missing).is_none());
        assert!(parse_robot_payload(&base(json!({"msgId":""}))).is_none());
        assert!(parse_robot_payload(&base(json!({"msgId":"  "}))).is_none());
        assert!(parse_robot_payload(&base(json!({"senderId":"bot"}))).is_none());
        assert!(parse_robot_payload(&base(json!({"senderStaffId":"bot"}))).is_none());
        assert!(parse_robot_payload(&base(json!({"conversationType":"3"}))).is_none());
        assert!(parse_robot_payload(&base(json!({"conversationType":3}))).is_none());
        assert!(parse_robot_payload(&base(json!({"conversationType":"0"}))).is_none());
        let numeric_direct = parse_robot_payload(&base(json!({"conversationType":1})))
            .expect("numeric conversationType 1");
        assert_eq!(numeric_direct.peer_kind, PeerKind::Direct);
        assert_eq!(numeric_direct.peer_key, "staff-1");
        let numeric_group = parse_robot_payload(&base(json!({
            "conversationType":2,"conversationId":"cid-num"
        })))
        .expect("numeric conversationType 2");
        assert_eq!(numeric_group.peer_kind, PeerKind::Group);
        assert_eq!(numeric_group.peer_key, "cid-num");
        assert!(
            parse_robot_payload(&base(json!({"conversationType":"1","senderStaffId":""})))
                .is_none()
        );
        assert!(
            parse_robot_payload(&base(json!({"conversationType":"2","conversationId":""})))
                .is_none()
        );
    }

    #[test]
    fn parses_rich_text_audio_nested_fields_and_name_fallbacks() {
        let rich = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","senderNick":"","msgId":"m5","msgtype":"richText",
            "content":{"richText":[{"text":" 你好\u{2005}"},{"text":"世界 "},{"type":"picture"}]}
        });
        let msg = parse_robot_payload(&rich).expect("rich text");
        assert_eq!(msg.text, "你好 世界");
        assert_eq!(msg.peer_name, "staff-1");

        let nested = json!({
            "content":{
                "conversationType":"2","senderStaffId":"staff-2","senderId":"sid",
                "chatbotUserId":"bot","conversationId":"cid-n","conversationTitle":"",
                "msgId":"m6","msgtype":"text","text":{"content":" nested "}
            }
        });
        let msg = parse_robot_payload(&nested).expect("nested");
        assert_eq!(msg.peer_kind, PeerKind::Group);
        assert_eq!(msg.peer_key, "cid-n");
        assert_eq!(msg.peer_name, "cid-n");
        assert_eq!(msg.text, "nested");

        let audio = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"m7","msgtype":"audio",
            "content":{"recognition":"  语音转写\u{2005} ", "downloadCode":"dc-audio"}
        });
        let msg = parse_robot_payload(&audio).expect("audio");
        assert_eq!(msg.text, "语音转写");
        assert!(msg.media.is_empty());

        let unknown = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"m8","msgtype":"mystery","foo":"bar"
        });
        assert!(parse_robot_payload(&unknown).is_none());

        let empty_text = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"m9","msgtype":"text","text":{"content":"  \u{2005} "}
        });
        assert!(parse_robot_payload(&empty_text).is_none());
    }

    #[test]
    fn parses_file_video_media_lists_and_media_field_precedence() {
        let file = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"f1","msgtype":"file",
            "downloadCode":"dc-file","fileName":"报告.pdf"
        });
        let msg = parse_robot_payload(&file).expect("file");
        assert_eq!(msg.media.len(), 1);
        assert_eq!(msg.media[0].kind, InboundMediaKind::File);
        assert_eq!(msg.media[0].download_code, "dc-file");
        assert_eq!(msg.media[0].file_name, "报告.pdf");
        assert_eq!(msg.media[0].secondary_code, None);

        let video = json!({
            "conversationType":"2","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","conversationId":"cid-1","msgId":"v1","msgtype":"video",
            "content":{"downloadCode":"dc-video","fileName":"clip.mp4"}
        });
        let msg = parse_robot_payload(&video).expect("video");
        assert_eq!(msg.media[0].kind, InboundMediaKind::Video);
        assert_eq!(msg.media[0].download_code, "dc-video");
        assert_eq!(msg.media[0].file_name, "clip.mp4");

        let list = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"p1","msgtype":"picture",
            "content":{
                "downloadCode":"nested",
                "media":[
                    {"downloadCode":"d1","pictureDownloadCode":"p1"},
                    {"downloadCode":"d2"}
                ]
            },
            "downloadCode":"top"
        });
        let msg = parse_robot_payload(&list).expect("media list");
        assert_eq!(msg.media.len(), 2);
        assert_eq!(msg.media[0].download_code, "d1");
        assert_eq!(msg.media[0].secondary_code.as_deref(), Some("p1"));
        assert_eq!(msg.media[1].download_code, "d2");

        let precedence = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"p2","msgtype":"picture",
            "downloadCode":"top","content":{"downloadCode":"nested","pictureDownloadCode":"pc"}
        });
        let msg = parse_robot_payload(&precedence).expect("precedence");
        assert_eq!(msg.media[0].download_code, "top");
        assert_eq!(msg.media[0].secondary_code.as_deref(), Some("pc"));
    }

    #[test]
    fn parses_json_string_content_and_nested_media_fields() {
        let picture = json!({
            "conversationType":1,"senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"m-str-picture","msgtype":"picture",
            "content":"{\"downloadCode\":\"dc-str\",\"pictureDownloadCode\":\"pc-str\",\"fileName\":\"shot.png\"}"
        });
        let msg = parse_robot_payload(&picture).expect("string content picture");
        assert_eq!(msg.peer_kind, PeerKind::Direct);
        assert_eq!(msg.media.len(), 1);
        assert_eq!(msg.media[0].kind, InboundMediaKind::Image);
        assert_eq!(msg.media[0].download_code, "dc-str");
        assert_eq!(msg.media[0].secondary_code.as_deref(), Some("pc-str"));
        assert_eq!(msg.media[0].file_name, "shot.png");

        let nested = json!({
            "content":"{\"conversationType\":2,\"senderStaffId\":\"staff-1\",\"senderId\":\"sid\",\"chatbotUserId\":\"bot\",\"conversationId\":\"cid-9\",\"msgId\":\"m-str-nested\",\"msgtype\":\"file\",\"downloadCode\":\"dc-nested\",\"fileName\":\"报告.pdf\"}"
        });
        let msg = parse_robot_payload(&nested).expect("string content nested payload");
        assert_eq!(msg.peer_kind, PeerKind::Group);
        assert_eq!(msg.peer_key, "cid-9");
        assert_eq!(msg.media.len(), 1);
        assert_eq!(msg.media[0].kind, InboundMediaKind::File);
        assert_eq!(msg.media[0].download_code, "dc-nested");
        assert_eq!(msg.media[0].file_name, "报告.pdf");

        let video = json!({
            "conversationType":"2","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","conversationId":"cid-9","msgId":"m-str-video",
            "msgtype":"video",
            "content":"{\"downloadCode\":\"dc-video\",\"fileName\":\"clip.mp4\"}"
        });
        let msg = parse_robot_payload(&video).expect("string content video");
        assert_eq!(msg.media[0].kind, InboundMediaKind::Video);
        assert_eq!(msg.media[0].download_code, "dc-video");
        assert_eq!(msg.media[0].file_name, "clip.mp4");

        let rich = json!({
            "conversationType":2,"senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","conversationId":"cid-9","msgId":"m-str-rich",
            "msgtype":"richText",
            "content":"{\"richText\":[{\"text\":\"看图\"},{\"type\":\"picture\",\"downloadCode\":\"dc-rich-str\"}]}"
        });
        let msg = parse_robot_payload(&rich).expect("string content richText");
        assert_eq!(msg.text, "看图");
        assert_eq!(msg.media.len(), 1);
        assert_eq!(msg.media[0].download_code, "dc-rich-str");
    }

    #[test]
    fn parses_rich_text_embedded_pictures_with_text() {
        let rich = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","senderNick":"张三","msgId":"m-rich-media",
            "msgtype":"richText","content":{"richText":[
                {"text":"  看这张图"},
                {"type":"picture","downloadCode":"dc-1","pictureDownloadCode":"pc-1"},
                {"text":" 和这张\u{2005} "},
                {"pictureDownloadCode":"pc-2"}
            ]}
        });
        let msg = parse_robot_payload(&rich).expect("rich media");
        assert_eq!(msg.text, "看这张图 和这张");
        assert_eq!(msg.media.len(), 2);
        assert_eq!(msg.media[0].kind, InboundMediaKind::Image);
        assert_eq!(msg.media[0].download_code, "dc-1");
        assert_eq!(msg.media[0].secondary_code.as_deref(), Some("pc-1"));
        assert_eq!(msg.media[1].kind, InboundMediaKind::Image);
        assert_eq!(msg.media[1].download_code, "pc-2");
    }

    #[test]
    fn rich_text_with_only_pictures_is_a_media_message() {
        let rich = json!({
            "conversationType":"2","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","conversationId":"cid-1","msgId":"m-rich-only",
            "msgtype":"richText","content":{"richText":[
                {"type":"picture","downloadCode":"dc-only","fileName":"shot.png"}
            ]}
        });
        let msg = parse_robot_payload(&rich).expect("rich media only");
        assert_eq!(msg.peer_kind, PeerKind::Group);
        assert_eq!(msg.text, "");
        assert_eq!(msg.media.len(), 1);
        assert_eq!(msg.media[0].kind, InboundMediaKind::Image);
        assert_eq!(msg.media[0].download_code, "dc-only");
        assert_eq!(msg.media[0].file_name, "shot.png");

        let plain = json!({
            "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
            "chatbotUserId":"bot","msgId":"m-rich-text-only",
            "msgtype":"richText","content":{"richText":[{"text":"  hi  "}]}
        });
        let msg = parse_robot_payload(&plain).expect("plain rich text");
        assert_eq!(msg.text, "hi");
        assert!(msg.media.is_empty());
    }

    #[test]
    fn frame_acks_echo_message_id_and_ping_data() {
        assert_eq!(ACK_CONTENT_TYPE, "application/json");
        let callback_raw = ack_callback("msg-id-1");
        let ack: Value = serde_json::from_str(&callback_raw).unwrap();
        assert_eq!(ack["code"], 200);
        assert_eq!(ack["headers"]["messageId"], "msg-id-1");
        assert_eq!(ack["headers"]["contentType"], "application/json");
        assert_eq!(ack["message"], "OK");
        assert_eq!(ack["data"], "{\"response\":null}");
        assert!(ack["data"].is_string());

        let ping: Value = serde_json::from_str(&ack_ping("m2", r#"{"opaque":"x"}"#)).unwrap();
        assert_eq!(ping["code"], 200);
        assert_eq!(ping["headers"]["messageId"], "m2");
        assert_eq!(ping["headers"]["contentType"], "application/json");
        assert_eq!(ping["data"], r#"{"opaque":"x"}"#);
        assert!(ping["data"].is_string());

        let event: Value = serde_json::from_str(&ack_event("m3")).unwrap();
        assert_eq!(event["code"], 200);
        assert_eq!(event["headers"]["messageId"], "m3");
        assert_eq!(event["data"], "{\"status\":\"SUCCESS\"}");

        let unsupported: Value = serde_json::from_str(&ack_unsupported("m4")).unwrap();
        assert_eq!(unsupported["code"], 404);
        assert_eq!(unsupported["headers"]["messageId"], "m4");
        assert_eq!(unsupported["headers"]["contentType"], "application/json");
        assert!(unsupported["data"].is_string());
    }
}
