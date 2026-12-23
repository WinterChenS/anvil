//! DingTalk Stream WebSocket client: frame handling, ACK ordering, heartbeat
//! and reconnect with a fresh one-time ticket on every connection.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anvil_catalog::channel::ChannelRecord;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use crate::channels::dingtalk::api::{DingTalkApi, StreamEndpoint};
use crate::channels::dingtalk::protocol::{
    ack_callback, ack_event, ack_ping, ack_unsupported,
};
use crate::channels::engine::InboundSink;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(20);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(250);
const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);
const CALLBACK_TOPIC: &str = "/v1.0/im/bot/messages/get";

/// Observer notified when the Stream connection transitions state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamUpdate {
    Connected,
    Reconnecting(String),
}

/// Status callback for one channel's Stream lifecycle.
pub trait StreamObserver: Send + Sync {
    fn update(&self, channel_id: &str, update: StreamUpdate);
}

/// What the read loop should do after processing one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameAction {
    Continue,
    Reconnect,
}

/// Result of decoding one WebSocket text frame.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameOutcome {
    pub ack: Option<String>,
    pub payload: Option<Value>,
    pub action: FrameAction,
}

fn ignore_frame() -> FrameOutcome {
    FrameOutcome {
        ack: None,
        payload: None,
        action: FrameAction::Continue,
    }
}

fn parse_callback_data(data: Option<&Value>) -> Option<Value> {
    match data {
        Some(Value::String(text)) => serde_json::from_str(text).ok(),
        Some(value @ (Value::Object(_) | Value::Array(_))) => Some(value.clone()),
        _ => None,
    }
}

/// Decode one Stream envelope. ACK is produced independently of payload
/// parsing so a callback is acknowledged even when its data is malformed.
pub fn handle_frame_text(text: &str) -> FrameOutcome {
    let Ok(envelope) = serde_json::from_str::<Value>(text) else {
        return ignore_frame();
    };
    let frame_type = envelope
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let headers = envelope.get("headers");
    let topic = headers
        .and_then(|value| value.get("topic"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message_id = headers
        .and_then(|value| value.get("messageId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let data = envelope.get("data");

    match frame_type {
        "SYSTEM" => match topic {
            "ping" => {
                let echoed = match data {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Null) | None => String::new(),
                    Some(other) => other.to_string(),
                };
                FrameOutcome {
                    ack: Some(ack_ping(message_id, &echoed)),
                    payload: None,
                    action: FrameAction::Continue,
                }
            }
            "disconnect" => FrameOutcome {
                ack: None,
                payload: None,
                action: FrameAction::Reconnect,
            },
            _ => ignore_frame(),
        },
        "EVENT" => FrameOutcome {
            ack: Some(ack_event(message_id)),
            payload: None,
            action: FrameAction::Continue,
        },
        "CALLBACK" => {
            if topic == CALLBACK_TOPIC {
                FrameOutcome {
                    ack: Some(ack_callback(message_id)),
                    payload: parse_callback_data(data),
                    action: FrameAction::Continue,
                }
            } else {
                FrameOutcome {
                    ack: Some(ack_unsupported(message_id)),
                    payload: None,
                    action: FrameAction::Continue,
                }
            }
        }
        _ => ignore_frame(),
    }
}

/// Double the reconnect delay, capped at 60 seconds. Zero is treated as the
/// initial 1 second so a reset can never collapse into a busy reconnect loop.
pub fn next_backoff(current: Duration) -> Duration {
    if current.is_zero() {
        return INITIAL_BACKOFF;
    }
    current
        .checked_mul(2)
        .unwrap_or(MAX_BACKOFF)
        .min(MAX_BACKOFF)
}

fn stream_url(endpoint: &StreamEndpoint) -> Result<Url, String> {
    let mut url = Url::parse(&endpoint.url)
        .map_err(|error| format!("钉钉 Stream endpoint 非法：{error}"))?;
    url.query_pairs_mut().append_pair("ticket", &endpoint.ticket);
    Ok(url)
}

fn redact(text: String, secret: &str, ticket: Option<&str>) -> String {
    let mut out = text;
    if !secret.is_empty() {
        out = out.replace(secret, "[REDACTED]");
    }
    if let Some(ticket) = ticket.filter(|value| !value.is_empty()) {
        out = out.replace(ticket, "[REDACTED]");
        let encoded: String = url::form_urlencoded::byte_serialize(ticket.as_bytes()).collect();
        if encoded != ticket {
            out = out.replace(&encoded, "[REDACTED]");
        }
    }
    out
}

async fn wait_for_stop(stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(STOP_POLL_INTERVAL).await;
    }
}

/// Sleep for `duration` while remaining responsive to the stop flag. Returns
/// `false` when stopped.
async fn wait_backoff(stop: &AtomicBool, duration: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return !stop.load(Ordering::SeqCst);
        }
        let remaining = (deadline - now).min(STOP_POLL_INTERVAL);
        tokio::time::sleep(remaining).await;
    }
}

/// Run one channel's Stream loop on a current-thread runtime. Called from the
/// channel's own thread by the runtime supervisor.
pub fn run_stream(
    channel: ChannelRecord,
    api: Arc<DingTalkApi>,
    sink: Arc<dyn InboundSink>,
    observer: Arc<dyn StreamObserver>,
    stop: Arc<AtomicBool>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let message = format!("创建钉钉 Stream 运行时失败：{error}");
            eprintln!("anvil: channel {}: {message}", channel.id);
            observer.update(&channel.id, StreamUpdate::Reconnecting(message));
            return;
        }
    };
    runtime.block_on(run_stream_loop(channel, api, sink, observer, stop));
    runtime.shutdown_background();
}

async fn run_stream_loop(
    channel: ChannelRecord,
    api: Arc<DingTalkApi>,
    sink: Arc<dyn InboundSink>,
    observer: Arc<dyn StreamObserver>,
    stop: Arc<AtomicBool>,
) {
    let channel_id = channel.id.clone();
    let secret = channel.config_string("appSecret");
    let mut backoff = INITIAL_BACKOFF;

    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }

        // Every connection uses a fresh one-time ticket from Stream open.
        let register_api = api.clone();
        let registered = tokio::select! {
            joined = tokio::task::spawn_blocking(move || register_api.register_stream()) => {
                match joined {
                    Ok(result) => result,
                    Err(error) => Err(format!("钉钉 Stream 注册任务失败：{error}")),
                }
            }
            _ = wait_for_stop(&stop) => return,
        };
        let endpoint = match registered {
            Ok(endpoint) => endpoint,
            Err(error) => {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let message = redact(error, &secret, None);
                eprintln!("anvil: channel {channel_id}: {message}");
                observer.update(&channel_id, StreamUpdate::Reconnecting(message));
                if !wait_backoff(&stop, backoff).await {
                    return;
                }
                backoff = next_backoff(backoff);
                continue;
            }
        };

        let url = match stream_url(&endpoint) {
            Ok(url) => url,
            Err(error) => {
                let message = redact(error, &secret, Some(&endpoint.ticket));
                eprintln!("anvil: channel {channel_id}: {message}");
                observer.update(&channel_id, StreamUpdate::Reconnecting(message));
                if !wait_backoff(&stop, backoff).await {
                    return;
                }
                backoff = next_backoff(backoff);
                continue;
            }
        };

        let url_text = url.as_str().to_string();
        let connected = tokio::select! {
            result = connect_async(url_text) => {
                result.map_err(|error| format!("连接钉钉 Stream 失败：{error}"))
            }
            _ = wait_for_stop(&stop) => return,
        };
        let (mut socket, _) = match connected {
            Ok(connected) => connected,
            Err(error) => {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let message = redact(error, &secret, Some(&endpoint.ticket));
                eprintln!("anvil: channel {channel_id}: {message}");
                observer.update(&channel_id, StreamUpdate::Reconnecting(message));
                if !wait_backoff(&stop, backoff).await {
                    return;
                }
                backoff = next_backoff(backoff);
                continue;
            }
        };

        if stop.load(Ordering::SeqCst) {
            let _ = socket.close(None).await;
            return;
        }
        observer.update(&channel_id, StreamUpdate::Connected);
        backoff = INITIAL_BACKOFF;

        let mut ping_timer =
            tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT_INTERVAL, HEARTBEAT_INTERVAL);
        let mut stop_timer = tokio::time::interval(STOP_POLL_INTERVAL);
        stop_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let reason = loop {
            tokio::select! {
                _ = ping_timer.tick() => {
                    if let Err(error) = socket.send(Message::Ping(Default::default())).await {
                        break format!("钉钉 Stream 心跳发送失败：{error}");
                    }
                }
                _ = stop_timer.tick() => {
                    if stop.load(Ordering::SeqCst) {
                        let _ = socket.close(None).await;
                        return;
                    }
                }
                incoming = socket.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            let outcome = handle_frame_text(text.as_str());
                            let reconnect = matches!(outcome.action, FrameAction::Reconnect);
                            if let Some(ack) = outcome.ack {
                                if let Err(error) = socket.send(Message::text(ack)).await {
                                    break format!("钉钉 Stream ACK 发送失败：{error}");
                                }
                            }
                            // ACK is always sent before the payload reaches the engine.
                            if let Some(payload) = outcome.payload {
                                sink.dispatch_payload(&payload);
                            }
                            if reconnect {
                                let _ = socket.close(None).await;
                                break "钉钉 Stream 收到 disconnect，准备重连".to_string();
                            }
                        }
                        Some(Ok(Message::Ping(_))) => {
                            // tungstenite queues the Pong automatically; flush it now.
                            if let Err(error) = socket.flush().await {
                                break format!("钉钉 Stream Pong 发送失败：{error}");
                            }
                        }
                        Some(Ok(Message::Pong(_))) => {}
                        Some(Ok(Message::Close(_))) => {
                            let _ = socket.close(None).await;
                            break "钉钉 Stream 连接被服务端关闭".to_string();
                        }
                        Some(Ok(_)) => {}
                        Some(Err(error)) => {
                            break format!("钉钉 Stream 读取失败：{error}");
                        }
                        None => {
                            break "钉钉 Stream 连接已结束".to_string();
                        }
                    }
                }
            }
        };

        let reason = redact(reason, &secret, Some(&endpoint.ticket));
        eprintln!("anvil: channel {channel_id}: {reason}");
        observer.update(&channel_id, StreamUpdate::Reconnecting(reason));
        if !wait_backoff(&stop, backoff).await {
            return;
        }
        backoff = next_backoff(backoff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn callback_ack_is_produced_before_payload_and_ping_echoes() {
        let frame = r#"{"specVersion":"1.0","type":"CALLBACK","headers":{"topic":"/v1.0/im/bot/messages/get","messageId":"mid-1"},"data":"{\"msgId\":\"m1\"}"}"#;
        let out = handle_frame_text(frame);
        let ack_text = out.ack.expect("callback ack");
        let ack: serde_json::Value = serde_json::from_str(&ack_text).unwrap();
        assert_eq!(ack["headers"]["messageId"], "mid-1");
        assert_eq!(ack["headers"]["contentType"], "application/json");
        assert_eq!(ack["code"], 200);
        assert_eq!(out.payload.unwrap()["msgId"], "m1");
        assert!(matches!(out.action, FrameAction::Continue));

        let ping = handle_frame_text(
            r#"{"type":"SYSTEM","headers":{"topic":"ping","messageId":"p1"},"data":"opaque"}"#,
        );
        assert!(ping.payload.is_none());
        assert!(matches!(ping.action, FrameAction::Continue));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&ping.ack.unwrap()).unwrap()["data"],
            "opaque"
        );
    }

    #[test]
    fn callback_with_invalid_data_still_acks_and_other_topics_get_404() {
        let broken = handle_frame_text(
            r#"{"type":"CALLBACK","headers":{"topic":"/v1.0/im/bot/messages/get","messageId":"mid-2"},"data":"not-json"}"#,
        );
        assert!(broken.ack.is_some());
        assert!(broken.payload.is_none());
        assert!(matches!(broken.action, FrameAction::Continue));

        let other = handle_frame_text(
            r#"{"type":"CALLBACK","headers":{"topic":"/other","messageId":"m2"},"data":"{}"}"#,
        );
        let ack: serde_json::Value =
            serde_json::from_str(&other.ack.expect("unsupported ack")).unwrap();
        assert_eq!(ack["code"], 404);
        assert_eq!(ack["headers"]["messageId"], "m2");
        assert!(other.payload.is_none());
        assert!(matches!(other.action, FrameAction::Continue));
    }

    #[test]
    fn disconnect_reconnects_event_acks_and_invalid_json_is_ignored() {
        let disc = handle_frame_text(
            r#"{"type":"SYSTEM","headers":{"topic":"disconnect"},"data":""}"#,
        );
        assert!(disc.ack.is_none());
        assert!(disc.payload.is_none());
        assert!(matches!(disc.action, FrameAction::Reconnect));

        let event = handle_frame_text(
            r#"{"type":"EVENT","headers":{"topic":"anything","messageId":"e1"},"data":"{}"}"#,
        );
        let ack: serde_json::Value = serde_json::from_str(&event.ack.unwrap()).unwrap();
        assert_eq!(ack["headers"]["messageId"], "e1");
        assert!(matches!(event.action, FrameAction::Continue));

        let unknown_system = handle_frame_text(
            r#"{"type":"SYSTEM","headers":{"topic":"other","messageId":"s1"},"data":"x"}"#,
        );
        assert!(unknown_system.ack.is_none());
        assert!(unknown_system.payload.is_none());
        assert!(matches!(unknown_system.action, FrameAction::Continue));

        let invalid = handle_frame_text("{not json");
        assert!(invalid.ack.is_none());
        assert!(invalid.payload.is_none());
        assert!(matches!(invalid.action, FrameAction::Continue));
    }

    #[test]
    fn backoff_is_capped_at_sixty_seconds() {
        let mut d = Duration::from_secs(1);
        for _ in 0..10 {
            d = next_backoff(d);
        }
        assert_eq!(d, Duration::from_secs(60));
        assert_eq!(next_backoff(Duration::from_secs(60)), Duration::from_secs(60));
        assert_eq!(next_backoff(Duration::from_secs(45)), Duration::from_secs(60));
    }

    #[test]
    fn stream_url_escapes_ticket_and_redact_hides_secrets() {
        let endpoint = crate::channels::dingtalk::api::StreamEndpoint {
            url: "wss://example.test/ws".to_string(),
            ticket: "a+b/c=d&e".to_string(),
        };
        let url = stream_url(&endpoint).unwrap();
        assert_eq!(url.scheme(), "wss");
        assert_eq!(url.host_str(), Some("example.test"));
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        assert_eq!(pairs, vec![("ticket".to_string(), "a+b/c=d&e".to_string())]);
        assert!(url.to_string().contains("ticket=a%2Bb%2Fc%3Dd%26e"));

        let cleaned = redact(
            "secret-xyz failed with ticket a+b/c=d&e".to_string(),
            "secret-xyz",
            Some("a+b/c=d&e"),
        );
        assert!(!cleaned.contains("secret-xyz"));
        assert!(!cleaned.contains("a+b/c=d&e"));
        assert!(!cleaned.contains("a%2Bb%2Fc%3Dd%26e"));
    }

    #[test]
    fn stream_signatures_are_wired() {
        let _ = run_stream
            as fn(
                anvil_catalog::channel::ChannelRecord,
                std::sync::Arc<crate::channels::dingtalk::api::DingTalkApi>,
                std::sync::Arc<dyn crate::channels::engine::InboundSink>,
                std::sync::Arc<dyn StreamObserver>,
                std::sync::Arc<std::sync::atomic::AtomicBool>,
            );
    }
}
