//! IM channels: external message entry points that feed a local Anvil session.
//!
//! A channel is not a connector. Connectors are tools an agent calls out to;
//! channels are inbound conversations from a chat service with their own
//! allowlist, session mapping and lifecycle. This module owns the pure data
//! part: the channel-kind catalogue (fields, secrets, capabilities), config
//! validation/normalization/public redaction, and the persisted row shapes.
//! Network and runtime supervision live in the host.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};

/// The DingTalk enterprise-app bot channel kind.
pub const KIND_DINGTALK_BOT: &str = "DINGTALK_BOT";

pub const STATUS_STOPPED: &str = "stopped";
pub const STATUS_RUNNING: &str = "running";
pub const STATUS_STARTING: &str = "starting";
pub const STATUS_RECONNECTING: &str = "reconnecting";
pub const STATUS_ERROR: &str = "error";

/// What kind of control the channel settings form draws for a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelFieldKind {
    Text,
    Password,
    Select,
}

/// One option of a `select` field: the stored value and its label.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ChannelFieldOption {
    pub value: &'static str,
    pub label: &'static str,
}

/// One configuration field of a channel type.
#[derive(Debug, Clone, Serialize)]
pub struct ChannelField {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub placeholder: &'static str,
    pub kind: ChannelFieldKind,
    pub secret: bool,
    pub required: bool,
    pub options: &'static [ChannelFieldOption],
}

impl ChannelField {
    const fn text(
        key: &'static str,
        label: &'static str,
        hint: &'static str,
        placeholder: &'static str,
        required: bool,
    ) -> Self {
        Self {
            key,
            label,
            hint,
            placeholder,
            kind: ChannelFieldKind::Text,
            secret: false,
            required,
            options: &[],
        }
    }

    const fn password(
        key: &'static str,
        label: &'static str,
        hint: &'static str,
        required: bool,
    ) -> Self {
        Self {
            key,
            label,
            hint,
            placeholder: "",
            kind: ChannelFieldKind::Password,
            secret: true,
            required,
            options: &[],
        }
    }

    const fn select(
        key: &'static str,
        label: &'static str,
        hint: &'static str,
        options: &'static [ChannelFieldOption],
    ) -> Self {
        Self {
            key,
            label,
            hint,
            placeholder: "",
            kind: ChannelFieldKind::Select,
            secret: false,
            required: false,
            options,
        }
    }
}

/// A channel type: what the page can add, and which fields it asks for.
#[derive(Debug, Clone, Serialize)]
pub struct ChannelType {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub capabilities: &'static [&'static str],
    pub fields: &'static [ChannelField],
}

impl ChannelType {
    /// Validate one config object. `saved` is the stored config, so a blank
    /// secret on an edit ("leave unchanged") still passes.
    pub fn validate(
        &self,
        config: &Map<String, Value>,
        saved: Option<&Map<String, Value>>,
    ) -> Result<()> {
        for field in self.fields {
            let value = config
                .get(field.key)
                .and_then(|value| value.as_str())
                .map(str::trim)
                .unwrap_or("");
            let kept = saved.is_some_and(|saved| {
                saved
                    .get(field.key)
                    .and_then(|value| value.as_str())
                    .is_some_and(|value| !value.trim().is_empty())
            });
            // List fields are comma/newline separated: a value made only of
            // separators and whitespace is empty, not a valid allowlist.
            let empty = if is_list_field(field.key) {
                split_ids(value).is_empty()
            } else {
                value.is_empty()
            };
            if field.required && empty && !(field.secret && kept) {
                return Err(Error::Rejected(format!(
                    "{}（{}）必填",
                    field.label, field.key
                )));
            }
            if !field.options.is_empty()
                && !value.is_empty()
                && !field.options.iter().any(|option| option.value == value)
            {
                return Err(Error::Rejected(format!(
                    "{}（{}）只能是 {}",
                    field.label,
                    field.key,
                    field
                        .options
                        .iter()
                        .map(|option| option.value)
                        .collect::<Vec<_>>()
                        .join(" / ")
                )));
            }
        }
        Ok(())
    }

    /// Keep only declared keys, trim strings, carry saved secrets forward when
    /// the form left them blank, and apply defaults for empty selects.
    pub fn normalize(
        &self,
        config: &Map<String, Value>,
        saved: Option<&Map<String, Value>>,
    ) -> Map<String, Value> {
        let mut out = Map::new();
        for field in self.fields {
            let value = config
                .get(field.key)
                .and_then(|value| value.as_str())
                .map(str::trim)
                .unwrap_or("");
            if value.is_empty() && field.secret {
                if let Some(saved) = saved
                    .and_then(|saved| saved.get(field.key))
                    .and_then(|value| value.as_str())
                    .filter(|value| !value.trim().is_empty())
                {
                    out.insert(field.key.to_string(), Value::String(saved.to_string()));
                    continue;
                }
            }
            if field.kind == ChannelFieldKind::Select && value.is_empty() {
                if let Some(default) = field.options.first() {
                    out.insert(
                        field.key.to_string(),
                        Value::String(default.value.to_string()),
                    );
                    continue;
                }
            }
            out.insert(field.key.to_string(), Value::String(value.to_string()));
        }
        out
    }

    /// Config with every secret replaced by an empty string plus the list of
    /// secret keys that are currently set, for the UI.
    pub fn public_config(&self, config: &Map<String, Value>) -> (Map<String, Value>, Vec<String>) {
        let mut out = Map::new();
        let mut secrets_set = Vec::new();
        for field in self.fields {
            let value = config
                .get(field.key)
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            if field.secret {
                if !value.trim().is_empty() {
                    secrets_set.push(field.key.to_string());
                }
                out.insert(field.key.to_string(), Value::String(String::new()));
            } else {
                out.insert(field.key.to_string(), Value::String(value));
            }
        }
        (out, secrets_set)
    }
}

/// A stored channel row (config is decrypted in memory from `config_enc`).
#[derive(Debug, Clone)]
pub struct ChannelRecord {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub agent_id: String,
    pub config: Map<String, Value>,
    pub enabled: bool,
    pub status: String,
    pub last_error: Option<String>,
    pub last_connected_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl ChannelRecord {
    /// A trimmed string config value, or empty when absent / non-string.
    pub fn config_string(&self, key: &str) -> String {
        self.config
            .get(key)
            .and_then(|value| value.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    }

    /// Allowlisted sender staff IDs, split on comma or newline.
    pub fn allowed_staff_ids(&self) -> Vec<String> {
        split_ids(&self.config_string("allowedStaffIds"))
    }

    /// Allowlisted group conversation IDs, split on comma or newline.
    pub fn allowed_group_ids(&self) -> Vec<String> {
        split_ids(&self.config_string("allowedGroupIds"))
    }

    /// Effective channel permission: `readonly` / `full` are explicit
    /// overrides; empty, unknown or `inherit` follows the bound agent's own
    /// permission.
    pub fn permission(&self) -> &str {
        match self.config_string("permission").as_str() {
            "readonly" => "readonly",
            "full" => "full",
            _ => "inherit",
        }
    }
}

/// A channel peer mapped to one persistent Anvil session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelPeerRecord {
    pub channel_id: String,
    pub peer_key: String,
    pub peer_kind: String,
    pub peer_name: String,
    pub session_id: String,
    pub last_active_at: String,
    pub created_at: String,
}

fn is_list_field(key: &str) -> bool {
    matches!(key, "allowedStaffIds" | "allowedGroupIds")
}

fn split_ids(raw: &str) -> Vec<String> {
    raw.split([',', '\n'])
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

const PERMISSION_OPTIONS: &[ChannelFieldOption] = &[
    ChannelFieldOption {
        value: "inherit",
        label: "跟随 Agent 权限",
    },
    ChannelFieldOption {
        value: "readonly",
        label: "只读",
    },
    ChannelFieldOption {
        value: "full",
        label: "完全访问（允许写入、命令和生成产物）",
    },
];

const DINGTALK_BOT_FIELDS: &[ChannelField] = &[
    ChannelField::text(
        "appKey",
        "AppKey",
        "钉钉开放平台 → 应用 → 凭证与基础信息（Client ID）",
        "ding...",
        true,
    ),
    ChannelField::password(
        "appSecret",
        "AppSecret",
        "钉钉开放平台 → 应用 → 凭证与基础信息（Client Secret）；修改时留空表示不改",
        true,
    ),
    ChannelField::text(
        "robotCode",
        "RobotCode",
        "机器人编码，通常与 AppKey 相同",
        "ding...",
        true,
    ),
    ChannelField::text(
        "allowedStaffIds",
        "允许的发送者 StaffId",
        "senderStaffId 白名单，逗号或换行分隔；必须至少填一个",
        "staffId1, staffId2",
        true,
    ),
    ChannelField::text(
        "allowedGroupIds",
        "允许的群 ConversationId（可选）",
        "群 conversationId 白名单，逗号或换行分隔；留空 = 不使用群聊",
        "",
        false,
    ),
    ChannelField::select(
        "permission",
        "渠道权限",
        "默认跟随绑定的 Agent 权限；显式只读或完全访问会覆盖 Agent 设置",
        PERMISSION_OPTIONS,
    ),
];

const DINGTALK_BOT_CAPABILITIES: &[&str] = &["receive", "reply", "attachment"];

fn dingtalk_bot_type() -> ChannelType {
    ChannelType {
        id: KIND_DINGTALK_BOT,
        name: "钉钉机器人",
        description: "钉钉企业内部应用机器人（Stream 模式），消息进入本机 Agent 会话",
        capabilities: DINGTALK_BOT_CAPABILITIES,
        fields: DINGTALK_BOT_FIELDS,
    }
}

/// Every channel type the page can add.
pub fn types() -> Vec<ChannelType> {
    vec![dingtalk_bot_type()]
}

/// Look up one channel type descriptor by id.
pub fn descriptor(id: &str) -> Option<ChannelType> {
    types().into_iter().find(|kind| kind.id == id)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::channel::descriptor;

    #[test]
    fn dingtalk_channel_descriptor_and_validation() {
        let kind = descriptor("DINGTALK_BOT").expect("descriptor");
        assert_eq!(
            kind.fields.iter().map(|f| f.key).collect::<Vec<_>>(),
            vec![
                "appKey",
                "appSecret",
                "robotCode",
                "allowedStaffIds",
                "allowedGroupIds",
                "permission"
            ]
        );
        assert_eq!(kind.capabilities, &["receive", "reply", "attachment"]);
        let mut cfg = serde_json::Map::new();
        cfg.insert("appKey".into(), "key".into());
        cfg.insert("appSecret".into(), "secret".into());
        cfg.insert("robotCode".into(), "robot".into());
        cfg.insert("allowedStaffIds".into(), "  ,\n ".into());
        assert!(
            kind.validate(&cfg, None)
                .unwrap_err()
                .to_string()
                .contains("allowedStaffIds")
        );
        cfg.insert("allowedStaffIds".into(), "staff-1\nstaff-2".into());
        assert!(kind.validate(&cfg, None).is_ok());
        let (public, secrets) = kind.public_config(&cfg);
        assert_eq!(public.get("appSecret").unwrap(), "");
        assert_eq!(secrets, vec!["appSecret".to_string()]);
        let permission = kind
            .fields
            .iter()
            .find(|f| f.key == "permission")
            .expect("permission field");
        assert_eq!(
            permission
                .options
                .iter()
                .map(|option| option.value)
                .collect::<Vec<_>>(),
            vec!["inherit", "readonly", "full"]
        );
        assert_eq!(
            kind.normalize(&cfg, None).get("permission").unwrap(),
            "inherit"
        );
    }

    #[test]
    fn secret_blank_keeps_saved_value_and_invalid_permission_is_rejected() {
        let kind = descriptor("DINGTALK_BOT").expect("descriptor");
        let mut saved = serde_json::Map::new();
        saved.insert("appKey".into(), json!("key"));
        saved.insert("appSecret".into(), json!("saved-secret"));
        saved.insert("robotCode".into(), json!("robot"));
        saved.insert("allowedStaffIds".into(), json!("staff-1"));
        let mut cfg = saved.clone();
        cfg.insert("appSecret".into(), json!(""));
        cfg.insert("permission".into(), json!("full"));
        let normalized = kind.normalize(&cfg, Some(&saved));
        assert_eq!(normalized.get("appSecret").unwrap(), "saved-secret");
        assert_eq!(normalized.get("permission").unwrap(), "full");
        assert!(kind.validate(&cfg, Some(&saved)).is_ok());

        cfg.insert("permission".into(), json!("inherit"));
        assert!(kind.validate(&cfg, Some(&saved)).is_ok());
        assert_eq!(
            kind.normalize(&cfg, Some(&saved)).get("permission").unwrap(),
            "inherit"
        );

        cfg.insert("permission".into(), json!("admin"));
        assert!(kind.validate(&cfg, Some(&saved)).is_err());

        let mut missing = serde_json::Map::new();
        missing.insert("appKey".into(), json!("key"));
        missing.insert("robotCode".into(), json!("robot"));
        missing.insert("allowedStaffIds".into(), json!("staff-1"));
        assert!(kind.validate(&missing, None).is_err());
    }

    #[test]
    fn record_accessors_split_allowlists_and_default_permission() {
        let mut config = serde_json::Map::new();
        config.insert("appKey".into(), json!(" key "));
        config.insert("allowedStaffIds".into(), json!("s1, s2\n\ns3"));
        config.insert("allowedGroupIds".into(), json!(" g1 ,"));
        config.insert("permission".into(), json!("weird"));
        let mut row = ChannelRecord {
            id: "ch_1_0".into(),
            kind: KIND_DINGTALK_BOT.into(),
            name: "n".into(),
            agent_id: "a".into(),
            config,
            enabled: true,
            status: STATUS_STOPPED.into(),
            last_error: None,
            last_connected_at: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert_eq!(row.config_string("appKey"), "key");
        assert_eq!(row.allowed_staff_ids(), vec!["s1", "s2", "s3"]);
        assert_eq!(row.allowed_group_ids(), vec!["g1"]);
        assert_eq!(row.permission(), "inherit");
        row.config.insert("permission".into(), json!(""));
        assert_eq!(row.permission(), "inherit");
        row.config.insert("permission".into(), json!("readonly"));
        assert_eq!(row.permission(), "readonly");
        row.config.insert("permission".into(), json!("full"));
        assert_eq!(row.permission(), "full");
        assert!(descriptor("UNKNOWN").is_none());
    }
}
