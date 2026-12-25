//! 宿主控制消息的解码：转向、停止、人工接管、隐藏与断连。
//!
//! CORE 传入一个 `mpsc::Receiver<Value>`。消息形状：
//! `{type:'steer',text}`、`{type:'stop'}`、`{type:'handoff',reason?}`；
//! 发送端断开即视为停止。为满足“离开/隐藏时停止网页动作”，也接受显式的
//! `{type:'visible',visible:false}`（或 visibility/hidden/left/leave）。

use std::sync::mpsc::{Receiver, TryRecvError};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ControlEvent {
    None,
    Steer(String),
    Stop,
    Handoff(Option<String>),
    Hidden,
    Disconnect,
}

pub(super) struct Control<'a> {
    receiver: &'a Receiver<Value>,
}

impl<'a> Control<'a> {
    pub(super) fn new(receiver: &'a Receiver<Value>) -> Self {
        Self { receiver }
    }

    /// 取一条控制消息；队列为空返回 `None`，发送端断开返回 `Disconnect`。
    pub(super) fn poll_one(&mut self) -> ControlEvent {
        match self.receiver.try_recv() {
            Err(TryRecvError::Empty) => ControlEvent::None,
            Err(TryRecvError::Disconnected) => ControlEvent::Disconnect,
            Ok(value) => decode(&value),
        }
    }
}

pub(super) fn decode(value: &Value) -> ControlEvent {
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match kind.as_str() {
        "steer" => {
            let text = value
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if text.is_empty() {
                ControlEvent::None
            } else {
                ControlEvent::Steer(text.to_string())
            }
        }
        "stop" => ControlEvent::Stop,
        "handoff" => {
            let reason = value
                .get("reason")
                .and_then(Value::as_str)
                .or_else(|| value.get("text").and_then(Value::as_str))
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string);
            ControlEvent::Handoff(reason)
        }
        "visible" | "visibility" => match value.get("visible").and_then(Value::as_bool) {
            Some(false) => ControlEvent::Hidden,
            _ => ControlEvent::None,
        },
        "hidden" | "hide" | "left" | "leave" | "closed" => ControlEvent::Hidden,
        _ => ControlEvent::None,
    }
}
