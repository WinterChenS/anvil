# Anvil 钉钉 IM 渠道实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Anvil 桌面端增加一条真正可用的钉钉企业内部应用机器人 IM 渠道：Stream 收消息、白名单驱动本机 Agent 会话、回复钉钉，并在一/二期覆盖媒体、主动推送与定时任务投递。

**Architecture:** 新增独立 `channels` 领域（不是连接器）。配置/peer/去重落 `catalog.sqlite`（配置密文用现有 `secrets::protect`），会话复用 `sessions.sqlite` 与 `SessionState`。每个渠道一个监督线程 + Stream WebSocket 读循环；收到回调先 ACK，再非阻塞交给每渠道 `ChannelEngine`，由按 peer 串行队列调用现有 `SessionState` 执行 Agent，最终正文（及二期产物）经 `DingTalkApi` 回发。

**Tech Stack:** Rust 1.95 + Tauri v2 + SQLite（`catalog.sqlite` / `sessions.sqlite`）；React + TypeScript + Vite + vitest；现有 `ureq`、`serde_json`、`rusqlite`；新增同栈 Rust crate `tokio` / `tokio-tungstenite` / `futures-util` / `url`。不引入 Java/Node 后台服务，不更换数据库、前端框架或宿主壳。

**Spec:** [Anvil 钉钉 IM 渠道设计](../specs/2026-12-23-anvil-dingtalk-im-channel-design.md)

## Global Constraints

- **技术栈冻结**：只用 Rust + Tauri v2 + SQLite + React/TS/Vite；不引入 Java、Python、PostgreSQL、Redis、AgentScope 或新的 Node 后台进程；`anvil-channel.mjs` 是现有 `~/.anvil/bin/anvil-*.mjs` loopback CLI 同款薄脚本，不是后台服务。
- **构建锁定**：新增 Rust 依赖后先用 `cargo add`/`cargo update` 更新 `Cargo.lock`，之后所有构建/测试命令必须带 `--locked`；禁止手改 lockfile 伪造依赖。Windows 写入只落 D 盘（`CARGO_TARGET_DIR` / `ANVIL_DATA_DIR` 遵循 `scripts/env-rs.ps1`）；macOS/Linux 用仓库约定的 `CARGO_TARGET_DIR=/Volumes/work/anvil-target` 等进行本地开发验证。
- **凭据**：AppSecret 等用 `anvil_catalog::secrets::protect` 加密保存；任何命令返回值、日志、报错、脚本输出都不得出现明文 secret；UI 只回显空串 + `secretsSet` 标记。
- **安全默认**：渠道必须有非空 `allowedStaffIds`；群聊必须同时在 `allowedGroupIds` 与 `allowedStaffIds`；渠道权限默认 `readonly`，只有用户显式选择 `full` 才放开；拒绝外部联系人/无 staffId/机器人自身消息；不把任何审批流程接到无人值守的 IM 上。
- **只发正文**：钉钉只收到最终助手正文（及二期产物文件）；不发送思考、工具调用或工具结果。
- **协议/兼容**：遵循钉钉官方 Stream 协议（`POST /v1.0/gateway/connections/open`、单次 ticket、`CALLBACK /v1.0/im/bot/messages/get`、先 ACK）；所有改动保留旧连接器 `DINGTALK_DOC` 与现有定时任务 `output_target` 行为。
- **测试/提交**：每个任务先写失败测试、再最小实现、跑 focused + 全量相关测试；提交信息带 `[DINGTALK-IM-XX]`。不要用 `|| true`、不要伪造 PASS；真实钉钉验收缺凭据时记 `BLOCKED`。
- **UI 规范**：新页面样式只用 semantic tokens；i18n 中英文成对补齐，并同步 `frontend/src/i18n/CATALOGUE.md`；不改冻结的 `routes.json` 九屏。
- **委派**：按 AGENTS.md，实施任务由指定 subagent 执行、独立复核；本计划每个任务可直接作为一份派发单。

## Review Focus

1. **Stream 读循环被 Agent 阻塞**：收到钉钉回调后若在 WebSocket 读循环里同步跑 Agent，会错过后续帧/心跳并导致连接掉线；必须在 ACK 后只入队，由 worker 线程执行。
2. **重复/并发消息**：同一 `msgId` 重推、同一 peer 连发两条、或用户在 Anvil 桌面同时运行同一 session：不能重复跑或返回 `already has a run in flight`；必须有持久去重 + 按 peer 串行队列。
3. **外部消息越权**：非白名单用户、非白名单群、群成员未在白名单、缺少 `senderStaffId` 的外部联系人、或把群聊白名单误当发送者白名单，都不能创建会话/执行工具/回复私有内容。
4. **路径/密钥越界**：入站文件名 `../../x`、出站路径逃出渠道工作区、或 AppSecret/accessToken 出现在返回值/日志/CLI 输出中；所有文件路径 canonicalize 后必须 `starts_with` 渠道工作区，密钥只走加密存储。
5. **真实协议边界**：`SYSTEM ping` 未回显、`disconnect` 不重连、ticket 复用、回调 ACK 缺失导致重推、401 后 token 不刷新、或长回复被截断/拆坏 emoji；这些必须被测试或真机验收覆盖。

---

### Task 1: 渠道目录类型与 SQLite 存储（[DINGTALK-IM-01]）

**Files:**
- Create: `crates/anvil-catalog/src/channel.rs`
- Modify: `crates/anvil-catalog/src/lib.rs`（`pub mod channel;`）
- Modify: `crates/anvil-catalog/src/store.rs`（schema + 渠道/peer/event 方法 + 测试）
- Test: `crates/anvil-catalog/src/channel.rs` 内 `#[cfg(test)]`，`crates/anvil-catalog/src/store.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Consumes: 现有 `crate::secrets::{protect, unprotect}`、`crate::error::{Error, Result}`、`Store::dir()`。
- Produces:
  - `pub const KIND_DINGTALK_BOT: &str = "DINGTALK_BOT";`
  - `pub const STATUS_STOPPED/RUNNING/STARTING/RECONNECTING/ERROR: &str`（值 `"stopped"` / `"running"` / `"starting"` / `"reconnecting"` / `"error"`）
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "kebab-case")] pub enum ChannelFieldKind { Text, Password, Select }`
  - `#[derive(Debug, Clone, Copy, Serialize)] pub struct ChannelFieldOption { pub value: &'static str, pub label: &'static str }`
  - `#[derive(Debug, Clone, Serialize)] pub struct ChannelField { pub key: &'static str, pub label: &'static str, pub hint: &'static str, pub placeholder: &'static str, pub kind: ChannelFieldKind, pub secret: bool, pub required: bool, pub options: &'static [ChannelFieldOption] }`
  - `#[derive(Debug, Clone, Serialize)] pub struct ChannelType { pub id: &'static str, pub name: &'static str, pub description: &'static str, pub capabilities: &'static [&'static str], pub fields: &'static [ChannelField] }`
  - `pub fn types() -> Vec<ChannelType>`；`pub fn descriptor(id: &str) -> Option<ChannelType>`
  - `ChannelType::validate(&self, config: &serde_json::Map<String, Value>, saved: Option<&serde_json::Map<String, Value>>) -> Result<()>`
  - `ChannelType::normalize(&self, config, saved) -> serde_json::Map<String, Value>`
  - `ChannelType::public_config(&self, config) -> (serde_json::Map<String, Value>, Vec<String>)`（secret 字段输出空串 + `secretsSet` 列表）
  - `pub struct ChannelRecord { pub id: String, pub kind: String, pub name: String, pub agent_id: String, pub config: Map<String, Value>, pub enabled: bool, pub status: String, pub last_error: Option<String>, pub last_connected_at: Option<String>, pub created_at: String, pub updated_at: String }`
  - `ChannelRecord::allowed_staff_ids() -> Vec<String>`、`allowed_group_ids() -> Vec<String>`、`permission() -> &str`（空/非法默认 `"readonly"`）、`config_string(key) -> String`
  - `pub struct ChannelPeerRecord { pub channel_id: String, pub peer_key: String, pub peer_kind: String, pub peer_name: String, pub session_id: String, pub last_active_at: String, pub created_at: String }`
  - `Store` 方法：
    - `channels(&self) -> Result<Vec<ChannelRecord>>`
    - `channel(&self, id: &str) -> Result<Option<ChannelRecord>>`
    - `save_channel(&self, row: &ChannelRecord) -> Result<()>`
    - `delete_channel(&self, id: &str) -> Result<()>`
    - `set_channel_enabled(&self, id: &str, enabled: bool, at: &str) -> Result<()>`
    - `set_channel_status(&self, id: &str, status: &str, error: Option<&str>, connected_at: Option<&str>, at: &str) -> Result<()>`
    - `channel_peer(&self, channel_id: &str, peer_key: &str) -> Result<Option<ChannelPeerRecord>>`
    - `channel_peers(&self, channel_id: &str) -> Result<Vec<ChannelPeerRecord>>`
    - `upsert_channel_peer(&self, peer: &ChannelPeerRecord) -> Result<()>`
    - `rename_channel_peer(&self, channel_id: &str, peer_key: &str, name: &str) -> Result<()>`
    - `mark_channel_event_seen(&self, channel_id: &str, event_key: &str, at: &str) -> Result<bool>`
    - `prune_channel_events(&self, before: &str) -> Result<usize>`

字段定义（`DINGTALK_BOT`）必须按此顺序：`appKey`(Text, required), `appSecret`(Password, secret, required), `robotCode`(Text, required), `allowedStaffIds`(Text, required), `allowedGroupIds`(Text, optional), `permission`(Select, optional, options: `readonly` 默认 / `full`；空值 normalize 成 `readonly`)。`capabilities` 用 `["receive", "reply", "attachment"]`。

数据库 schema 追加到 `Store::migrate` 的 `execute_batch`：
```sql
CREATE TABLE IF NOT EXISTS channels (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, agent_id TEXT NOT NULL,
  config_enc BLOB NOT NULL, enabled INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'stopped', last_error TEXT, last_connected_at TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS channel_peers (
  channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  peer_key TEXT NOT NULL, peer_kind TEXT NOT NULL, peer_name TEXT NOT NULL DEFAULT '',
  session_id TEXT NOT NULL DEFAULT '', last_active_at TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL, PRIMARY KEY (channel_id, peer_key)
);
CREATE TABLE IF NOT EXISTS channel_events (
  channel_id TEXT NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
  event_key TEXT NOT NULL, seen_at TEXT NOT NULL,
  PRIMARY KEY (channel_id, event_key)
);
CREATE INDEX IF NOT EXISTS channel_events_seen ON channel_events(seen_at);
```
`save_channel` 把 `config` 序列化 JSON 后 `secrets::protect(self.dir(), &json)` 写入 `config_enc`；`channels`/`channel` 读取时 `secrets::unprotect(self.dir(), blob)` 再解析。`mark_channel_event_seen` 用 `INSERT OR IGNORE`，返回 `rows > 0`；`event_key` 截断到最多 256 字符。`delete_channel` 显式删除 peers/events 再删 channel。

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn dingtalk_channel_descriptor_and_validation() {
    let kind = anvil_catalog::channel::descriptor("DINGTALK_BOT").expect("descriptor");
    assert_eq!(kind.fields.iter().map(|f| f.key).collect::<Vec<_>>(),
        vec!["appKey", "appSecret", "robotCode", "allowedStaffIds", "allowedGroupIds", "permission"]);
    let mut cfg = serde_json::Map::new();
    cfg.insert("appKey".into(), "key".into());
    cfg.insert("appSecret".into(), "secret".into());
    cfg.insert("robotCode".into(), "robot".into());
    cfg.insert("allowedStaffIds".into(), "  ,\n ".into());
    assert!(kind.validate(&cfg, None).unwrap_err().to_string().contains("allowedStaffIds"));
    cfg.insert("allowedStaffIds".into(), "staff-1\nstaff-2".into());
    assert!(kind.validate(&cfg, None).is_ok());
    let (public, secrets) = kind.public_config(&cfg);
    assert_eq!(public.get("appSecret").unwrap(), "");
    assert_eq!(secrets, vec!["appSecret".to_string()]);
    assert_eq!(kind.normalize(&cfg, None).get("permission").unwrap(), "readonly");
}

#[test]
fn channel_config_is_encrypted_and_peer_events_roundtrip() {
    // Store::open(tempdir/catalog.sqlite)
    // save_channel with appSecret="top-secret-value"
    // 断言 store.connection 中 config_enc 的字节不包含 b"top-secret-value"
    // channels()/channel(id) 解密后原值仍在
    // upsert 同一 peer 两次：peer_name/session_id/last_active_at 更新，created_at 保持第一次
    // mark_channel_event_seen 第一次 true、第二次 false；prune_channel_events 删除旧记录
    // save_channel 删除/级联后 delete_channel 清掉 peer/event
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil-catalog channel`（首次未加模块会编译失败，符合预期）
Expected: FAIL（`channel` 模块/方法不存在）。

- [ ] **Step 3: Implement `channel.rs` and `store.rs` additions**

按 `Interfaces` 精确实现；`needs to preserve saved secrets when config value is blank and field.secret`；`allowedStaffIds`/`allowedGroupIds` 解析按逗号或换行切分、trim、去空；`permission` 空值归一 `readonly`，只接受 `readonly`/`full`（其他拒绝）。`upsert_channel_peer` 用 `ON CONFLICT(channel_id, peer_key) DO UPDATE`，不更新 `created_at`。所有 SQL 使用参数绑定。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil-catalog`
Expected: PASS。补跑 `cargo test --locked -p anvil-catalog --offline` 不要求（无离线门禁）。

- [ ] **Step 5: Commit**

```bash
git add crates/anvil-catalog/src/channel.rs crates/anvil-catalog/src/lib.rs crates/anvil-catalog/src/store.rs
git commit -m "feat(channels): add DingTalk channel catalog and persistence [DINGTALK-IM-01]"
```

---

### Task 2: 钉钉协议解析、ACK 帧与长文本拆分（[DINGTALK-IM-02]）

**Files:**
- Create: `src-tauri/src/channels/mod.rs`（先声明 `pub mod dingtalk; pub mod split;`）
- Create: `src-tauri/src/channels/dingtalk/mod.rs`（先声明 `pub mod protocol;`；Task 3 再追加 `pub mod api;`，Task 5 追加 `pub mod stream;`）
- Create: `src-tauri/src/channels/dingtalk/protocol.rs`
- Create: `src-tauri/src/channels/split.rs`
- Modify: `src-tauri/src/lib.rs`（`pub mod channels;`）
- Test: 上述模块内 `#[cfg(test)]`

**Interfaces:**
- Consumes: `serde_json::Value`；`anvil_catalog::channel::ChannelRecord`（仅后续 API 用）。
- Produces:
  - `pub enum PeerKind { Direct, Group }`，`PeerKind::as_str() -> &'static str`（`"direct"`/`"group"`）
  - `pub enum InboundMediaKind { Image, File, Video }`
  - `pub struct InboundMedia { pub kind: InboundMediaKind, pub download_code: String, pub file_name: String, pub secondary_code: Option<String> }`
  - `pub struct InboundMessage { pub msg_id: String, pub peer_kind: PeerKind, pub peer_key: String, pub peer_name: String, pub sender_staff_id: String, pub sender_id: String, pub sender_nick: String, pub chatbot_user_id: String, pub conversation_id: String, pub conversation_title: String, pub robot_code: String, pub text: String, pub media: Vec<InboundMedia> }`
  - `pub fn parse_robot_payload(payload: &Value) -> Option<InboundMessage>`
  - `pub fn ack_callback(message_id: &str) -> String`
  - `pub fn ack_ping(message_id: &str, data: &str) -> String`
  - `pub fn ack_event(message_id: &str) -> String`
  - `pub fn ack_unsupported(message_id: &str) -> String`
  - `pub const ACK_CONTENT_TYPE: &str = "application/json";`
  - `split.rs`: `pub const DEFAULT_MAX_CHARS: usize = 2000;` `pub fn split_text(text: &str, max_chars: usize) -> Vec<String>`

`parse_robot_payload` 规则：
- `msgId` 空/缺失 → `None`；`senderId` 或 `senderStaffId` 等于 `chatbotUserId` → `None`；`conversationType` 不是 `"1"`/`"2"` → `None`
- 单聊 `"1"`：`peer_kind=Direct`，`peer_key=senderStaffId`（空 → `None`），`peer_name=senderNick` fallback `peer_key`
- 群聊 `"2"`：`peer_kind=Group`，`peer_key=conversationId`（空 → `None`），`peer_name=conversationTitle` fallback `peer_key`
- 文本：`text.content` trim + 将 `\u{2005}` 替换为普通空格；`richText` 取 `content.richText[]` 中字符串 `text` 拼接；`audio` 取 `recognition` 作为 `text`；`picture`/`file`/`video` 解析 `media` 列表（`downloadCode`、`fileName`、`pictureDownloadCode`），`text` 为空；未知/空文本且无 media → `None`
- 字段兼容顶层或 `content` 嵌套（媒体字段先查顶层再查 `content`）。
- `ack_callback` JSON 字符串：`{"code":200,"headers":{"messageId":"...","contentType":"application/json"},"message":"OK","data":"{\"response\":null}"}`；`ack_ping` 的 `data` 必须是传入的原始 `data` 字符串（原样回显 opaque）；`ack_event` data 为 `{"status":"SUCCESS"}`；`ack_unsupported` code=404。

`split_text` 规则：标准化 CRLF；空返回 `[]`；长度 ≤ max 返回 `[text]`；超过时按空行 > 换行 > 句末标点（`。！？；.!?;\n`）> `char` 硬切，预算 `budget = max_chars.saturating_sub(10).max(20)`；每一段加前缀 `（i/N）\n`（N > 1 时），最终每段 `chars().count() <= max_chars`；不丢原文内容（去掉编号和空白后所有字符仍在）；不会切坏 emoji（Rust 按 `char` 切分）。

- [ ] **Step 1: Write the failing tests（示例）**

```rust
#[test]
fn parses_text_direct_and_group_payloads() {
    let direct = serde_json::json!({
        "conversationType":"1","senderStaffId":"staff-1","senderId":"sid",
        "chatbotUserId":"bot","senderNick":"张三","conversationId":"cid-1",
        "msgId":"m1","robotCode":"robot","msgtype":"text","text":{"content":"  你好\u{2005} "}
    });
    let msg = parse_robot_payload(&direct).expect("message");
    assert_eq!(msg.peer_kind, PeerKind::Direct);
    assert_eq!(msg.peer_key, "staff-1");
    assert_eq!(msg.text, "你好");
    assert_eq!(msg.peer_name, "张三");
    let group = serde_json::json!({
        "conversationType":"2","senderStaffId":"staff-1","senderId":"sid",
        "chatbotUserId":"bot","conversationId":"cid-9","conversationTitle":"研发群",
        "msgId":"m2","msgtype":"text","text":{"content":"hi"}
    });
    let msg = parse_robot_payload(&group).expect("group");
    assert_eq!(msg.peer_kind, PeerKind::Group);
    assert_eq!(msg.peer_key, "cid-9");
    assert_eq!(msg.peer_name, "研发群");
    assert!(parse_robot_payload(&serde_json::json!({"conversationType":"1","senderStaffId":"bot","senderId":"bot","chatbotUserId":"bot","msgId":"m3","msgtype":"text","text":{"content":"x"}})).is_none());
    let media = serde_json::json!({"conversationType":"1","senderStaffId":"s","senderId":"x","msgId":"m4","msgtype":"picture","content":{"downloadCode":"dc","pictureDownloadCode":"pc"}});
    let msg = parse_robot_payload(&media).expect("media");
    assert_eq!(msg.media.len(), 1);
    assert_eq!(msg.media[0].kind, InboundMediaKind::Image);
    assert_eq!(msg.media[0].download_code, "dc");
}

#[test]
fn frame_acks_echo_message_id_and_ping_data() {
    let ack: serde_json::Value = serde_json::from_str(&ack_callback("msg-id-1")).unwrap();
    assert_eq!(ack["code"], 200);
    assert_eq!(ack["headers"]["messageId"], "msg-id-1");
    assert_eq!(ack["headers"]["contentType"], "application/json");
    let ping: serde_json::Value = serde_json::from_str(&ack_ping("m2", r#"{"opaque":"x"}"#)).unwrap();
    assert_eq!(ping["data"], r#"{"opaque":"x"}"#);
}

#[test]
fn split_text_splits_without_loss_and_keeps_limits() {
    let text = "段落一。\n\n".to_string() + &"A".repeat(120) + "\n\n" + &"😀".repeat(30);
    let parts = split_text(&text, 80);
    assert!(parts.len() > 1);
    assert!(parts.iter().all(|p| p.chars().count() <= 80));
    assert!(parts[0].starts_with(&format!("（1/{}）", parts.len())));
    assert!(parts.iter().all(|p| !p.ends_with('\u{2005}')));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil channels::`
Expected: FAIL（模块/函数未实现）。

- [ ] **Step 3: Implement protocol + splitter**

按 `Interfaces` 实现；补全单聊/群聊/媒体/richText/audio/缺失 msgId/自身消息/ACK 各分支测试；`ack_*` 统一走一个内部 helper 生成对象再 `to_string()`，确保 `data` 是 JSON 字符串而不是嵌套对象。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil channels::`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels src-tauri/src/lib.rs
git commit -m "feat(channels): parse DingTalk payloads and split long replies [DINGTALK-IM-02]"
```

---

### Task 3: 钉钉 HTTP API（accessToken / 发送 / Stream 注册）（[DINGTALK-IM-03]）

**Files:**
- Create: `src-tauri/src/channels/dingtalk/api.rs`
- Modify: `src-tauri/src/channels/dingtalk/mod.rs`（导出 `api`，定义 `DingTalkConfig`）
- Test: `api.rs` 内 `#[cfg(test)]`（本地 `std::net::TcpListener` HTTP fixture，测试不访问外网）

**Interfaces:**
- Consumes: `anvil_catalog::channel::ChannelRecord`、`ureq`（已在工作区依赖）、`serde_json`、`crate::channels::dingtalk::protocol::PeerKind`、`crate::channels::split::split_text`。
- Produces:
  - `pub const DEFAULT_API_BASE: &str = "https://api.dingtalk.com";`
  - `pub const DEFAULT_OAPI_BASE: &str = "https://oapi.dingtalk.com";`
  - `pub struct DingTalkConfig { pub app_key: String, pub app_secret: String, pub robot_code: String, pub api_base: String, pub oapi_base: String }`
  - `DingTalkConfig::new(app_key: impl Into<String>, app_secret: impl Into<String>, robot_code: impl Into<String>, api_base: impl Into<String>, oapi_base: impl Into<String>) -> Self`（测试/内部构造用）
  - `DingTalkConfig::from_channel(&ChannelRecord) -> Result<Self, String>`（从 `ChannelRecord.config` 取 `appKey`/`appSecret`/`robotCode`，空值报错；`api_base`/`oapi_base` 默认上面常量）
  - `pub struct StreamEndpoint { pub url: String, pub ticket: String }`
  - `pub struct DingTalkApi { /* config, token Mutex cache */ }`
  - `DingTalkApi::new(config: DingTalkConfig) -> Self`
  - `pub fn preflight(&self) -> Result<(), String>`（强制调用 accessToken，不依赖缓存；把钉钉错误 `code`/`message` 写进 Err）
  - `pub fn access_token(&self) -> Result<String, String>`（缓存到 `expireIn - 120s`）
  - `pub fn register_stream(&self) -> Result<StreamEndpoint, String>`
  - `pub fn send_text(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String>`
  - 纯 helper（测试用）：`access_token_body(app_key, app_secret) -> Value`、`stream_open_body(&DingTalkConfig) -> Value`、`send_request_body(robot_code, peer_kind, peer_key, text) -> Result<(&'static str, Value), String>`
  - `send_text` 内部 $$对 401/`InvalidAuthentication`/`invalidParameter.token.invalid` 类错误清缓存并重试一次；错误信息包含 HTTP 状态 + 钉钉错误 code/message，但不含 appSecret/accessToken。

`send_request_body`：
- `looks_like_markdown(text)`：含 `\n`、`**`、```` ``` ````、`[` 之一 → `sampleMarkdown`，param `{"title":"Anvil","text":text}`；否则 `sampleText`，param `{"content":text}`
- `msgParam` 必须是 JSON 字符串（`serde_json::to_string(&param)`）
- `Direct`：path `/v1.0/robot/oToMessages/batchSend`，body `{robotCode, userIds:[peer_key], msgKey, msgParam}`；`Group`：path `/v1.0/robot/groupMessages/send`，body `{robotCode, openConversationId: peer_key, msgKey, msgParam}`

- [ ] **Step 1: Write the failing tests（示例）**

```rust
#[test]
fn send_bodies_match_dingtalk_openapi_shape() {
    let (path, body) = send_request_body("ding-robot", PeerKind::Direct, "staff-1", "hello").unwrap();
    assert_eq!(path, "/v1.0/robot/oToMessages/batchSend");
    assert_eq!(body["robotCode"], "ding-robot");
    assert_eq!(body["userIds"], serde_json::json!(["staff-1"]));
    assert_eq!(body["msgKey"], "sampleText");
    assert_eq!(body["msgParam"], "{\"content\":\"hello\"}");
    let (path, body) = send_request_body("ding-robot", PeerKind::Group, "cid-1", "**标题**\n内容").unwrap();
    assert_eq!(path, "/v1.0/robot/groupMessages/send");
    assert_eq!(body["openConversationId"], "cid-1");
    assert_eq!(body["msgKey"], "sampleMarkdown");
    assert!(body["msgParam"].is_string());
    assert_eq!(stream_open_body(&DingTalkConfig::new("k", "s", "r", "http://localhost", "http://localhost"))
        ["subscriptions"][0]["topic"], "/v1.0/im/bot/messages/get");
}

#[test]
fn preflight_reports_real_dingtalk_error_without_leaking_secret() {
    // TcpListener 返回 HTTP 400 {"code":"invalidClientIdOrSecret","message":"bad"}
    // api = DingTalkApi::new(DingTalkConfig { api_base: format!("http://127.0.0.1:{port}"), app_secret: "secret-xyz", ..})
    // let err = api.preflight().unwrap_err();
    // assert!(err.contains("invalidClientIdOrSecret"));
    // assert!(!err.contains("secret-xyz"));
}

#[test]
fn token_is_cached_and_retried_once_after_401() {
    // 本地 fixture 计数 accessToken 请求；两次 send_text 只取一次 token。
    // 另一个 fixture 第一次 send 返回 401，第二次返回 200；断言 send_text 成功且 token 请求了两次。
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil channels::dingtalk::api`
Expected: FAIL。

- [ ] **Step 3: Implement `DingTalkApi` with ureq**

- `DingTalkApi` 内部 `ureq::Agent`（超时：connect 10s / read 20s），`Mutex<Option<CachedToken>>`；不把 `app_secret` 写入任何日志/错误；构造 `Authorization` 头 `x-acs-dingtalk-access-token`。
- HTTP helper 解析非 2xx 读 body JSON，拼 `HTTP {status}: {code} {message}`；网络错误转用户可读字符串。
- `register_stream` POST `/v1.0/gateway/connections/open` 读 `endpoint`/`ticket`，缺失报错。
- `preflight` 直接调用一个 `fetch_access_token()`（不读缓存；成功后更新缓存）；测试用 `api_base` 指向本地 fixture。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil channels::dingtalk::api`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels/dingtalk/api.rs src-tauri/src/channels/dingtalk/mod.rs
git commit -m "feat(channels): add DingTalk token and send API client [DINGTALK-IM-03]"
```

---

### Task 4: 渠道会话桥接、串行队列与引擎（[DINGTALK-IM-04]）

**Files:**
- Create: `src-tauri/src/channels/engine.rs`
- Create: `src-tauri/src/channels/bridge.rs`
- Modify: `src-tauri/src/channels/mod.rs`（声明 `pub mod engine; pub mod bridge;`）
- Modify: `src-tauri/src/channels/dingtalk/mod.rs`（`pub mod protocol` 已被 engine 用；若 `DingTalkReplier` 放 bridge.rs 则 bridge 直接 use `DingTalkApi`）
- Test: `engine.rs` / `bridge.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Consumes: Task 1 `ChannelRecord`/`Store`、Task 2 `parse_robot_payload`/`split_text`、Task 3 `DingTalkApi`。
- Produces (`engine.rs`):
  - `pub trait ChannelEvents: Send + Sync { fn mark_seen(&self, channel_id: &str, event_key: &str, at: &str) -> Result<bool, String>; }`
  - `pub trait ChannelSessions: Send + Sync { fn ensure_session(&self, channel: &ChannelRecord, inbound: &InboundMessage) -> Result<String, String>; fn run_turn(&self, session_id: &str, text: &str, context: &[anvil_session::model::ContextRef], permission: &str) -> Result<String, String>; }`
  - `pub trait ChannelReplier: Send + Sync { fn reply(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String>; }`
  - `pub trait InboundSink: Send + Sync { fn dispatch_payload(&self, payload: &serde_json::Value); }`
  - `pub struct ChannelEngine`：`pub fn new(channel: ChannelRecord, events: Arc<dyn ChannelEvents>, sessions: Arc<dyn ChannelSessions>, replier: Arc<dyn ChannelReplier>, clock: Arc<dyn Fn() -> String + Send + Sync>) -> Self`；`impl InboundSink for ChannelEngine`
  - `pub const DENIED_TEXT: &str`、`pub const UNSUPPORTED_MEDIA_TEXT: &str`、`pub const EMPTY_REPLY_TEXT: &str`
- Produces (`bridge.rs`):
  - `pub struct ChannelSessionBridge { app: AppHandle, api: Arc<DingTalkApi> }`：`pub fn new(app: AppHandle, api: Arc<DingTalkApi>) -> Self`（实现 `ChannelSessions`；一期 `api` 字段先保留给二期媒体使用）
  - `pub struct CatalogEvents`：`pub fn new(app: AppHandle) -> Self`（实现 `ChannelEvents`）
  - `pub struct DingTalkReplier`：`pub fn new(api: Arc<DingTalkApi>) -> Self`（实现 `ChannelReplier`）
  - 纯 helper（测试）：`pub fn channel_title(inbound: &InboundMessage) -> String`、`pub fn channel_workspace(state: &SessionState, channel_id: &str) -> Result<PathBuf, String>`、`pub fn outcome_text(report: &SendReport) -> Result<String, String>`、`pub fn parse_peer_kind(kind: &str) -> PeerKind`（`"group"` → Group，否则 Direct）
  - `pub struct ChannelEngineHandle`? 不需要；runtime Task 6 用 `ChannelEngine::new` 构造 `Arc<ChannelEngine>`。

`ChannelEngine::dispatch_payload` 行为（必须非阻塞返回）：
1. `parse_robot_payload(payload)` 得 `None` → 直接返回；得到 `InboundMessage`。
2. 自身消息/空 field 已在 parser 过滤；校验白名单：
   - `Direct`：`inbound.sender_staff_id` 必须非空且包含于 `channel.allowed_staff_ids()`；否则把“拒绝消息”任务入该 peer 队列（`DENIED_TEXT`，只回复一次，不跑 session）；不得创建 session。
   - `Group`：`allowed_group_ids().contains(conversation_id)` 且 `allowed_staff_ids().contains(sender_staff_id)`；不满足直接丢弃（不回复、不入队）。
3. 调 `events.mark_seen(channel_id, msg_id, now)`；返回 `Ok(false)` 重复 → 直接返回；`Err` 记录 `eprintln!` 但继续处理（去重不可用不能吞用户消息）。
4. 把 `(channel, inbound)` 放入 `Mutex<HashMap<PeerKey, PeerQueue>>`；若该 peer 没 worker，spawn 一个 `std::thread::Builder`（命名为 `anvil-channel-peer-...`）处理队列；立即返回。
5. worker 每项：
   - 若 `inbound.media` 非空且当前为一期（无附件实现 is error）→ `replier.reply(peer_kind, peer_key, UNSUPPORTED_MEDIA_TEXT)` 后继续；文本空且无媒体 → 跳过
   - `sessions.ensure_session(&channel, &inbound)`；失败 → reply `这条没跑成功：{error}`
   - `sessions.run_turn(&session_id, &inbound.text, &[], channel.permission())`；失败 → reply `这条没跑成功：{error}`
   - 成功文本为空 → `EMPTY_REPLY_TEXT`；调用 `split_text(&reply, DEFAULT_MAX_CHARS)` 逐段 `replier.reply(...)`
   - 单个回复/发送错误记录 `eprintln!`，继续下一项
   - 队列空后从 map 删除该 peer 的 entry（注意锁顺序，避免 drop 前检查）
6. 同一 peer 严格串行；不同 peer 可并行；队列/worker 不持有全局 `Mutex` 执行 Agent。

`bridge.rs` 行为：
- `channel_workspace`: `state.state_dir().join("channels").join(channel_id)`；校验 `channel_id` 只含 ASCII alphanumeric/`_`/`-`，创建目录，返回字符串/PathBuf；失败返回可读错误。
- `channel_title`: Direct `钉钉 · {sender_nick 空则 sender_staff_id}`；Group `钉钉群 · {conversation_title 空则 conversation_id}`；trim，最多 40 chars。
- `ensure_session`：通过 `app.state::<CatalogState>().with_service` 读 `store.channel_peer(channel.id, peer_key)`；若已有 `session_id` 且 `app.state::<SessionState>().is_live(&id)` 则直接复用；否则 `workspace = channel_workspace(&state, &channel.id)?.to_string_lossy()`，调用 `state.open_for_agent(&channel.agent_id, workspace, Some(channel_title(inbound)))`；然后 `upsert_channel_peer`（peer_kind、peer_name=显示名或 peer_key、session_id、last_active_at=now、created_at）；返回 session id。注意 `once` 首次 peer 记录不存在时 `created_at` 用现在。
- `run_turn`：`let state = app.state::<SessionState>(); state.send(session_id, text, context.to_vec(), Some(permission.to_string()), None)`；`outcome_text(&report)`；`report.message` 的 text trim；若空 → `EMPTY_REPLY_TEXT`；非 `"completed"` 返回 `"（这一轮没有完成：...）"` 之类可读错误（测试断言包含 `error` 或状态）。
- `CatalogEvents::mark_seen`: `with_service(|service| service.store().mark_channel_event_seen(...))`。
- `DingTalkReplier::reply`: `api.send_text(peer_kind, peer_key, text)`。

- [ ] **Step 1: Write the failing tests（示例）**

```rust
// engine.rs fake implementations test:
#[test]
fn allowlisted_message_runs_one_session_then_replies_split_chunks() {
    // FakeEvents 总是 true；FakeSessions 记录 ensure/run 调用并返回 2500 字文本；
    // FakeReplier 用 mpsc 收集 (kind, peer, text)
    // dispatch_payload(text payload)
    // 收到多条回复，第一条以 "（1/" 开头，所有段 <= 2000 字符
    // ensure_session 被调用一次，run_turn 一次
}

#[test]
fn non_allowlisted_direct_gets_denial_and_never_runs_session() {
    // channel.allowedStaffIds="staff-ok"，消息 senderStaffId="staff-bad"
    // 收到 DENIED_TEXT；FakeSessions 调用数 0
}

#[test]
fn group_requires_both_group_and_sender_allowlists() {
    // group 白名单空 → 无回复、无 session；
    // group 白名单有 cid 但 sender 不在白名单 → 无回复；
    // 两者都有 → 正常 run
}

#[test]
fn duplicate_msg_id_is_dropped_and_same_peer_runs_serially() {
    // FakeEvents 第二次 mark_seen 返回 false → 不重复 run
    // FakeSessions.run_turn 第一轮阻塞在 channel 上；dispatch 两同 peer 消息；
    // 断言第二轮在 release 前没有开始；release 后两轮都完成且顺序正确
}

#[test]
fn media_and_run_error_reply_without_panicking() {
    // 一期图片消息 → UNSUPPORTED_MEDIA_TEXT，不调用 run_turn
    // run_turn 返回 Err("模型超时") → 回复包含 "这条没跑成功" 和 "模型超时"
}

// bridge.rs pure tests
#[test]
fn titles_and_outcome_text_are_bounded_and_clear() {
    // channel_title direct/group 空昵称回退、超过 40 字截断
    // outcome_text 对 completed message/空 message/错误 status 的行为
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil channels::engine channels::bridge`
Expected: FAIL。

- [ ] **Step 3: Implement engine + bridge**

按 `Interfaces` 实现；`ensure_session`/`open_for_agent`/`send` 均使用现有 `SessionState` 方法，不修改 `anvil-session` ledger 契约；`ChannelRecord.permission()` 从 Task 1 取得。确保 `dispatch_payload` 在任何路径都不阻塞等待 Agent；测试 fake replier 用通道同步，避免 `sleep` 不稳定测试。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil channels::engine channels::bridge`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels/engine.rs src-tauri/src/channels/bridge.rs src-tauri/src/channels/mod.rs
git commit -m "feat(channels): bridge DingTalk messages into Anvil sessions [DINGTALK-IM-04]"
```

---

### Task 5: 钉钉 Stream WebSocket 客户端（[DINGTALK-IM-05]）

**Files:**
- Modify: `src-tauri/Cargo.toml`：新增 `tokio = { version = "1", features = ["rt", "time", "sync", "macros"] }`、`tokio-tungstenite = { version = "0.30", default-features = false, features = ["connect", "handshake", "rustls-tls-webpki-roots"] }`、`futures-util = { version = "0.3", default-features = false, features = ["sink", "std"] }`、`url = "2"`；并更新 `Cargo.lock`（用 `cargo add` / `cargo check` 正常更新，之后命令全部 `--locked`）
- Create: `src-tauri/src/channels/dingtalk/stream.rs`
- Modify: `src-tauri/src/channels/dingtalk/mod.rs`（`pub mod stream; use stream::*`）
- Test: `stream.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Consumes: Task 2 protocol parser/ack、Task 3 `DingTalkApi::register_stream`、Task 4 `InboundSink`。
- Produces:
  - `pub enum StreamUpdate { Connected, Reconnecting(String) }`
  - `pub trait StreamObserver: Send + Sync { fn update(&self, channel_id: &str, update: StreamUpdate); }`
  - `pub enum FrameAction { Continue, Reconnect }`
  - `pub struct FrameOutcome { pub ack: Option<String>, pub payload: Option<serde_json::Value>, pub action: FrameAction }`
  - `pub fn handle_frame_text(text: &str) -> FrameOutcome`（纯函数；输入 WS 帧原文）
  - `pub fn next_backoff(current: std::time::Duration) -> std::time::Duration`
  - `pub fn run_stream(channel: anvil_catalog::channel::ChannelRecord, api: Arc<crate::channels::dingtalk::api::DingTalkApi>, sink: Arc<dyn InboundSink>, observer: Arc<dyn StreamObserver>, stop: Arc<AtomicBool>)`

`handle_frame_text` 规则：
- 解析 JSON envelope（`type`、`headers.topic`、`headers.messageId`、`data`）；非法 JSON → `FrameOutcome{ack:None,payload:None,action:Continue}`
- `type == "SYSTEM"`：`topic == "ping"` → `ack: Some(ack_ping(message_id, data))`；`topic == "disconnect"` → `ack:None,payload:None,action:Reconnect`；其他 SYSTEM → no ack/Continue
- `type == "EVENT"` → `ack: Some(ack_event(message_id))`
- `type == "CALLBACK"`：`topic == "/v1.0/im/bot/messages/get"` → 先 `ack: Some(ack_callback(message_id))`，再尝试把 `data` 解析成 JSON → `payload: Some(value)`（解析失败 payload None 但 ack 已给）；其他 topic → `ack: Some(ack_unsupported(message_id))`
- **ACK 顺序**：`FrameOutcome.ack` 在所有情况下先由 stream loop 发送，随后才 `sink.dispatch_payload(payload)`。

`run_stream` 行为：
- 在调用线程内建 `tokio::runtime::Builder::new_current_thread().enable_all()` 并 `block_on` 异步循环（生产由 Task 6 的独立线程调用）。
- 每次循环：`stop` 为 true → 退出；否则 `api.register_stream()`（同步 HTTP 放 `spawn_blocking` 或直接调用但保持可读）；用 `url::Url` 拼 `endpoint` + `ticket` 查询参数；`tokio_tungstenite::connect_async` 建连。
- 连接成功后 `observer.update(channel_id, Connected)`，`backoff = next_backoff(reset)` 实际用 `Duration::from_secs(1)` 重置；`tokio::select!` 循环：
  - 每 20 秒 WebSocket `Ping`
  - 收到 `Message::Text` → `handle_frame_text`，若 `ack` 先 `send(Message::Text(ack))`；若 `payload` → `sink.dispatch_payload(&value)`；`FrameAction::Reconnect` → 关闭 socket 跳出重连
  - 收到 `Message::Ping`/`Pong`/`Close`/错误 → 关闭并按需重连
  - 每 250ms 检查 `stop`（`tokio::time::sleep` in select 或 timeout），true 则正常关闭退出
- 建连/注册失败：`observer.update(channel_id, Reconnecting(err.clone()))`；按 `next_backoff` 等待（期间检查 stop）；指数 1s→2s→…→60s；成功后重置到 1s。
- 错误只记录 `eprintln!("anvil: channel {id}: ...")`，不回显 secret/ticket。
- 停止时不能复用旧 ticket；每次重连都重新 `register_stream`。

- [ ] **Step 1: Write the failing tests（示例）**

```rust
#[test]
fn callback_ack_is_produced_before_payload_and_ping_echoes() {
    let frame = r#"{"specVersion":"1.0","type":"CALLBACK","headers":{"topic":"/v1.0/im/bot/messages/get","messageId":"mid-1"},"data":"{\"msgId\":\"m1\"}"}"#;
    let out = handle_frame_text(frame);
    let ack: serde_json::Value = serde_json::from_str(&out.ack.unwrap()).unwrap();
    assert_eq!(ack["headers"]["messageId"], "mid-1");
    assert_eq!(out.payload.unwrap()["msgId"], "m1");
    let ping = handle_frame_text(r#"{"type":"SYSTEM","headers":{"topic":"ping","messageId":"p1"},"data":"opaque"}"#);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&ping.ack.unwrap()).unwrap()["data"], "opaque");
    let disc = handle_frame_text(r#"{"type":"SYSTEM","headers":{"topic":"disconnect"},"data":""}"#);
    assert!(matches!(disc.action, FrameAction::Reconnect));
    let other = handle_frame_text(r#"{"type":"CALLBACK","headers":{"topic":"/other","messageId":"m2"},"data":"{}"}"#);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&other.ack.unwrap()).unwrap()["code"], 404);
}

#[test]
fn backoff_is_capped_at_sixty_seconds() {
    let mut d = std::time::Duration::from_secs(1);
    for _ in 0..10 { d = next_backoff(d); }
    assert_eq!(d, std::time::Duration::from_secs(60));
    assert_eq!(next_backoff(std::time::Duration::from_secs(60)), std::time::Duration::from_secs(60));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil channels::dingtalk::stream`
Expected: FAIL（模块/依赖/函数未实现）。

- [ ] **Step 3: Implement stream.rs**

- 使用 `futures_util::{SinkExt, StreamExt}`、`tokio_tungstenite::{connect_async, tungstenite::Message}`；`tokio::runtime::Builder::new_current_thread()` 要启用 `enable_all`。
- `connect_async` 的 WSS 需 rustls webpki roots（依赖已配置）；HTTP 注册调用使用 `api.register_stream()`；注意 `ureq` 阻塞调用可放在 `tokio::task::spawn_blocking` 里。
- URL 拼接使用 `url::Url::parse(&endpoint.url)` + `query_pairs_mut().append_pair("ticket", &endpoint.ticket)`；不要手工拼未转义 ticket。
- 测试只测纯函数；`run_stream` 的结构保证停止/重连/顺序可在真机验收。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil channels::dingtalk::stream`
Expected: PASS；`cargo check --locked -p anvil` 通过。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/Cargo.toml Cargo.lock src-tauri/src/channels/dingtalk/stream.rs src-tauri/src/channels/dingtalk/mod.rs
git commit -m "feat(channels): connect DingTalk Stream with reconnect and ACK [DINGTALK-IM-05]"
```

---

### Task 6: 渠道监督运行时与状态流转（[DINGTALK-IM-06]）

**Files:**
- Create: `src-tauri/src/channels/runtime.rs`
- Create: `src-tauri/src/channels/commands.rs`（只放 DTO/overview 构造/命令在 Task 7；本任务可先建空文件或在 Task 7 创建）
- Modify: `src-tauri/src/channels/mod.rs`（`pub mod runtime; pub const CHANNELS_EVENT: &str = "anvil://channels";`）
- Modify: `src-tauri/src/desktop.rs`（`.setup` 末尾 `crate::channels::runtime::start(app.handle().clone())`；`RunEvent::Exit` 在 `workers::shutdown()` 前后调用 `crate::channels::runtime::shutdown()`）
- Test: `runtime.rs` 内 `#[cfg(test)]`（fake `ChannelControl`/`ChannelDriver`，不启动 Tauri/网络）

**Interfaces:**
- Consumes: Task 1 store/ChannelRecord；Task 3 `DingTalkApi::preflight` / `DingTalkConfig::from_channel`；Task 4 `ChannelEngine`/`ChannelSessionBridge`/`CatalogEvents`/`DingTalkReplier`；Task 5 `run_stream`/`StreamObserver`/`StreamUpdate`。
- Produces:
  - `pub trait ChannelControl: Send + Sync { fn channels(&self) -> Result<Vec<ChannelRecord>, String>; fn channel(&self, id: &str) -> Result<Option<ChannelRecord>, String>; fn set_status(&self, id: &str, status: &str, error: Option<&str>, connected_at: Option<&str>) -> Result<(), String>; }`
  - `pub trait ChannelDriver: Send + Sync { fn preflight(&self, channel: &ChannelRecord) -> Result<(), String>; fn spawn(&self, channel: ChannelRecord, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()>; }`
  - `pub struct ChannelSupervisor { pub fn new(control: Arc<dyn ChannelControl>, driver: Arc<dyn ChannelDriver>) -> Self; pub fn start_all(&mut self); pub fn reload(&mut self, id: &str); pub fn stop(&mut self, id: &str); pub fn shutdown(&mut self); }`
  - `pub struct CatalogControl`（生产实现，持 `AppHandle`）：`channels`/`channel` 走 `CatalogState.with_service(|s| s.store().channels())`；`set_status` 调 `set_channel_status` + `app.emit(CHANNELS_EVENT, json!({"channelId": id, "status": status}))`
  - `pub struct DingTalkDriver`（生产实现，持 `AppHandle` + `Arc<dyn ChannelControl>`）：`preflight` 调 `DingTalkConfig::from_channel` + `DingTalkApi::preflight`；`spawn` 构造 `DingTalkApi`、`ChannelSessionBridge`、`CatalogEvents`、`DingTalkReplier`、`ChannelEngine`、实现 `StreamObserver` 的 wrapper，起命名线程跑 `run_stream`；observer `Connected` → status `running`, error None, connected_at now；`Reconnecting(msg)` → `reconnecting`, error Some(msg), connected_at None
  - `pub fn start(app: AppHandle)`（幂等 `OnceLock`；接收命令队列的 supervisor 线程；`start_all`）
  - `pub fn reload(app: &AppHandle, channel_id: &str)`（无 runtime/未启动时 no-op，不报错）
  - `pub fn stop_channel(app: &AppHandle, channel_id: &str)`
  - `pub fn shutdown()`（发送 Shutdown、join；幂等）

`ChannelSupervisor` 行为：
- `start_all`: 读全部 channels；对每个：`status != STOPPED` 的 disabled 设 `stopped`；enabled 调 `reload(id)`。`reload`: 若已在 running，先 `stop_handle`（置 stop=true + join）；`control.channel(id)` 无/未启用 → 设 `stopped` 返回；`driver.preflight(&channel)` Err → `set_status(id, "error", Some(err), None)` 返回（不 spawn）；Ok → `set_status(id, "starting", None, None)`；`let stop=Arc::new(AtomicBool::new(false)); let handle=driver.spawn(channel, stop.clone());` 插入 running；若 `spawn` 线程立即失败由 driver/observer 处理。
- `stop(id)`: 取 running，置 stop=true，`join`，从 map 删，`set_status(id, "stopped", None, None)`；长连接线程应保证 stop 后 <1s 退出；不要在持全局锁时 join（避免 observer 回调死锁：observer 只调 control，不调 supervisor）。
- `shutdown`: 所有 running 置 stop/join，清 map；
- 构造生产 `start` 线程时先做一次 `prune_channel_events` 吗？可在 `CatalogControl` 或 `start` 中通过 store 清理 24h 前事件：`mark seen` 时或 `start` 用 `anvil_catalog::clock::rfc3339(now - 86400)` 调 `store.prune_channel_events`（可选，但做在上电一次避免表增长）。

测试 fake：
```rust
#[test]
fn enabled_channels_start_and_disabled_are_reset() { /* fake control with one enabled one disabled; fake driver records spawn; assert statuses */ }
#[test]
fn preflight_failure_sets_error_with_real_message_and_does_not_spawn() { /* fake driver preflight Err("invalidClientIdOrSecret"); assert status error, last_error contains */ }
#[test]
fn reload_stops_old_thread_before_spawning_new_one() { /* fake driver spawn thread loops on stop flag; reload enabled twice; assert first handle stopped and two status transitions */ }
#[test]
fn stop_and_shutdown_clear_running_threads() { /* stop -> status stopped; shutdown no handles left */ }
```

- [ ] **Step 1: Write the failing tests**
- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil channels::runtime`
Expected: FAIL。

- [ ] **Step 3: Implement runtime.rs + desktop wiring**

- `DingTalkDriver::spawn` 里每渠道 `DingTalkConfig::from_channel` 失败也返回线程并在内部 observer 报 error/或 panic? 由于 `spawn` 返回 JoinHandle 没有 Result，可在 `preflight` 已校验；若 `spawn` 构造失败，起一个立即把状态设 error 的线程并退出；记录 `eprintln!`。生产 `StreamObserver` 结构体实现 `update(channel_id, update)` 调 `control.set_status`，不要持锁调 supervisor。
- 全局 runtime 状态用 `OnceLock<Mutex<Option<RuntimeHandle>>>`，`RuntimeHandle { tx: Sender<RuntimeCommand>, join: JoinHandle<()> }`；`start` 单次；`reload/stop_channel` 若 sender 存在 send；`shutdown` take handle，send Shutdown，join（忽略错误），不阻塞 UI 超过必要时间；desktop `.setup` 在 `workers::start` 之后启动 channels，`RunEvent::Exit` 调 `channels::runtime::shutdown()`。
- 注意 `desktop.rs` 的 `Exit` 里 `_exit(0)` 之前要停止 channel 线程；加入 `crate::channels::runtime::shutdown();`。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil channels::runtime`、`cargo test --locked -p anvil`（此时未注册命令，现有 host_contract 不应受影响）
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels/runtime.rs src-tauri/src/channels/mod.rs src-tauri/src/desktop.rs
git commit -m "feat(channels): supervise DingTalk Stream lifecycle and status [DINGTALK-IM-06]"
```

---

### Task 7: Tauri 渠道命令、权限与宿主契约（[DINGTALK-IM-07]）

**Files:**
- Create: `src-tauri/src/channels/commands.rs`
- Modify: `src-tauri/src/channels/mod.rs`（`pub mod commands;` + re-export if needed）
- Modify: `src-tauri/src/lib.rs`（`APP_COMMANDS` 增加命令）
- Modify: `src-tauri/src/desktop.rs`（`invoke_handler!` 增加命令）
- Modify: `src-tauri/permissions/anvil.toml`（新增 `[[permission]]` 与 `[default]` 列表）
- Modify: `src-tauri/capabilities/main.json`（permissions 增加）
- Modify: `src-tauri/tests/host_contract.rs`（更新硬编码的命令/permission 预期列表；测试会强制三处同步）
- Test: `commands.rs` 内 `#[cfg(test)]` + `cargo test --locked -p anvil tests::host_contract`（实际测试名以 crate 为准）

**Interfaces:**
- Consumes: Task 1 `channel::*` + `Store`、Task 6 `runtime::reload` / `stop_channel`、`anvil_catalog::model::AgentRecord`。
- Produces（serde camelCase）：
  - `pub struct ChannelOverview { pub types: Vec<anvil_catalog::channel::ChannelType>, pub channels: Vec<ChannelView>, pub agents: Vec<ChannelAgentView> }`
  - `pub struct ChannelView { pub id: String, pub kind: String, pub kind_name: String, pub name: String, pub agent_id: String, pub agent_name: String, pub enabled: bool, pub status: String, pub last_error: Option<String>, pub last_connected_at: Option<String>, pub config: Map<String, Value>, pub secrets_set: Vec<String>, pub peer_count: u64, pub created_at: String, pub updated_at: String }`
  - `pub struct ChannelAgentView { pub id: String, pub name: String, pub runtime_id: String, pub model_id: String, pub permission: String, pub enabled: bool }`
  - `pub struct ChannelPeerView { pub peer_key: String, pub peer_kind: String, pub peer_name: String, pub session_id: String, pub last_active_at: String }`
  - `pub struct ChannelDraft { pub id: Option<String>, pub kind: String, pub name: String, pub agent_id: String, pub enabled: bool, pub config: Map<String, Value> }`
  - 命令：
    - `#[tauri::command] pub async fn channels_overview(state: State<'_, CatalogState>) -> Result<ChannelOverview, String>`
    - `#[tauri::command] pub async fn channel_save(app: AppHandle, state: State<'_, CatalogState>, draft: ChannelDraft) -> Result<ChannelOverview, String>`
    - `#[tauri::command] pub async fn channel_delete(app: AppHandle, state: State<'_, CatalogState>, id: String) -> Result<ChannelOverview, String>`
    - `#[tauri::command] pub async fn channel_toggle(app: AppHandle, state: State<'_, CatalogState>, id: String, enabled: bool) -> Result<ChannelOverview, String>`
    - `#[tauri::command] pub async fn channel_restart(app: AppHandle, state: State<'_, CatalogState>, id: String) -> Result<ChannelOverview, String>`
    - `#[tauri::command] pub async fn channel_peers(state: State<'_, CatalogState>, id: String) -> Result<Vec<ChannelPeerView>, String>`
    - `#[tauri::command] pub async fn channel_rename_peer(app: AppHandle, state: State<'_, CatalogState>, id: String, peer_key: String, name: String) -> Result<Vec<ChannelPeerView>, String>`
  - 纯 helper：`pub fn build_overview(rows: Vec<ChannelRecord>, agents: Vec<AgentRecord>, peers: Vec<ChannelPeerRecord>) -> ChannelOverview`（测试可直接调用）

命令行为：
- `channel_save`：`descriptor(&draft.kind)` 必须存在且等于 `KIND_DINGTALK_BOT`；name/agent_id trim 非空；agent 必须存在于 catalog 且 `enabled`；`kind.validate(&draft.config, existing.config)`；normalize 保留旧 secret；新建 id `ch_<millis>_<seq>`（进程内原子 seq + store 查重）；updated_at now；保存后 `runtime::reload(&app, &id)`（若 enabled）或 `stop_channel`（若 disabled）；返回最新 overview。
- `channel_delete`：先 `runtime::stop_channel(&app,&id)`，再删除 store（cascade peers/events），返回 overview。
- `channel_toggle`：`set_channel_enabled`；enabled true → `runtime::reload` else `stop_channel`；返回 overview。
- `channel_restart`：`runtime::reload`；返回 overview。
- `channel_peers`：返回该渠道 peers（按 `last_active_at DESC`），不存在渠道报错；`channel_rename_peer` name trim 1..=128 chars、检查归属，更新后返回 peers 并 emit `CHANNELS_EVENT`。
- 全部命令必须只返回脱敏配置（`kind.public_config`），错误不含 secret。
- 权限 ID：`allow-channels-overview`, `allow-channel-save`, `allow-channel-delete`, `allow-channel-toggle`, `allow-channel-restart`, `allow-channel-peers`, `allow-channel-rename-peer`；`permissions/anvil.toml` 中每个 `commands.allow = ["..."]`，并加进 `[default]` 的 permissions 列表；`capabilities/main.json` 加入同一组；`host_contract.rs` 两处预期列表（`APP_COMMANDS` 对应 permission 列表与 capability 列表）同步。

- [ ] **Step 1: Write the failing tests（示例）**

```rust
#[test]
fn build_overview_masks_secrets_and_resolves_agent_and_peer_count() {
    // ChannelRecord with config { appSecret: "secret", appKey: "k", ...}, enabled true, status "running"
    // AgentRecord id "agent-1" name "值班助手"
    // one peer
    // let view = build_overview(...);
    // assert_eq!(view.channels[0].agent_name, "值班助手");
    // assert_eq!(view.channels[0].config["appSecret"], "");
    // assert_eq!(view.channels[0].secrets_set, vec!["appSecret"]);
    // assert_eq!(view.channels[0].peer_count, 1);
    // assert_eq!(view.agents[0].name, "值班助手");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil channels::commands`
Expected: FAIL；同时 `cargo test --locked -p anvil host_contract` 会因新权限未同步失败（按 TDD 先加断言/权限列表）。

- [ ] **Step 3: Implement commands + register everything**

- 注意 `CatalogState.with_service` 的 closure 里 `service.store()` 返回 `&Store`，`Store::save_channel` 需要 `&self` 已是这样；`channel_save` 编辑时保存 `created_at`、保留旧 `last_error`/`last_connected_at`/status（新记录 `status: stopped`, `last_connected_at: None`, `last_error: None`）；保存时如果 `enabled=false` 同步 `status` 由 runtime stop 处理。
- `channel_save` 返回前重新读 overview，确保 secret 不回显；agent 列表包含所有 catalog agents（保持 `ChannelAgentView`）。
- 更新 `permissions/anvil.toml` 与 `capabilities/main.json` 保持一致；`host_contract.rs` 的预期 permission 列表加这 7 个；跑 `cargo test --locked -p anvil host_contract` 验证。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil channels::commands`、`cargo test --locked -p anvil host_contract`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels/commands.rs src-tauri/src/channels/mod.rs src-tauri/src/lib.rs src-tauri/src/desktop.rs \
  src-tauri/permissions/anvil.toml src-tauri/capabilities/main.json src-tauri/tests/host_contract.rs
git commit -m "feat(channels): expose channel management commands and permissions [DINGTALK-IM-07]"
```

---

### Task 8: 前端「渠道」页面、路由与 i18n（[DINGTALK-IM-08]）

**Files:**
- Create: `frontend/src/pages/channels/client.ts`
- Create: `frontend/src/pages/channels/ChannelsPage.tsx`
- Create: `frontend/src/pages/channels/channels.css`
- Create: `frontend/src/pages/channels/__tests__/channels.test.tsx`
- Modify: `frontend/src/App.tsx`（route `/channels` → `<ChannelsPage />`）
- Modify: `frontend/src/shell/routes.ts`（`CHANNELS_ROUTE` 加入 `PRODUCT_ROUTES`、`SIDE_NAV_ROUTES` 末尾、`ROUTE_ICONS.channels = 'link'`）
- Modify: `frontend/src/shell/__tests__/shell.test.tsx`、`sidebarPolish.test.tsx`、`frontend/src/pages/meetings/__tests__/meetings.test.tsx`（更新产品路由/侧栏条目数量与 id 断言）
- Modify: `frontend/src/design/__tests__/tokens.test.ts`（把 `channelsDir` 纳入无 raw colour 检查）
- Modify: `frontend/src/i18n/catalogue.ts` 与 `frontend/src/i18n/CATALOGUE.md`（中英成对 key）
- Test: `frontend/src/pages/channels/__tests__/channels.test.tsx`

**Interfaces:**
- Consumes: `invokeHost`, `listenHost`, `isTauriHost` from `../../host/tauri`；Task 7 command JSON shape。
- Produces:
  - `client.ts`:
    - types `ChannelFieldKind = 'text' | 'password' | 'select'`, `ChannelFieldOption`, `ChannelField`, `ChannelType`, `ChannelStatus = 'stopped' | 'starting' | 'running' | 'reconnecting' | 'error'`, `ChannelRecord`, `ChannelAgent`, `ChannelOverview`, `ChannelPeer`, `ChannelDraft`
    - `hasChannelHost(): boolean`、`loadChannels(): Promise<ChannelOverview>`（`invokeHost('channels_overview')`）、`saveChannel(draft)`、`deleteChannel(id)`、`toggleChannel(id, enabled)`、`restartChannel(id)`、`loadChannelPeers(id)`、`renameChannelPeer(id, peerKey, name)`
    - `export const CHANNELS_EVENT = 'anvil://channels'`
  - `ChannelsPage.tsx`:
    - `section[data-testid="channels-page"][data-sample="false"]`，`page-marker` `DINGTALK-IM channels · /channels`
    - 标题 `t('channels.title')`、描述、按钮 `channels-add`
    - 渠道卡片/列表 `data-testid="channel-card"` / `data-channel` / `data-status`：名称、kindName、绑定 agent 名、状态 badge（`channels.status.*`）、peer 数、`lastError`（带 `title` 完整）、最后连接时间；按钮 `channel-toggle-<id>`、`channel-restart-<id>`、`channel-edit-<id>`、`channel-delete-<id>`（两次点击确认，或确认对话框）、`channel-peers-<id>`
    - 新建/编辑对话框：name、agent `<select>`（`overview.agents` 中 enabled 的 Agent）、按 `overview.types[0].fields` 渲染字段：secret input type=password、已存 secret placeholder `channels.form.secretStored`、`permission` 为 select（`fully` 选项用 danger 提示 class/警告文案）、保存后立即启用 checkbox；提交 `saveChannel({ id?, kind: type.id, name, agentId, enabled, config })`，错误 `role="alert"`
    - 会话对话框：`channel-peers-dialog`、peer 行显示显示名、单聊/群聊、peerKey、sessionId、lastActiveAt；每行有“改名”编辑（`channel-peer-rename-*`）与输入保存；空态文案
    - 初次加载调用 `loadChannels`；`listenHost(CHANNELS_EVENT, () => void reload())`，卸载时调用 unsubscribe；API 失败显示 `channel-error` role=alert；操作成功后刷新并显示 `channel-notice` role=status
    - 空态 `channel-empty` 说明配置步骤（AppKey/AppSecret/RobotCode + 白名单 + Agent）
  - `routes.ts` route：
    ```ts
    export const CHANNELS_ROUTE: ShellRoute = {
      id: 'channels', path: '/channels', source: '', role: 'product', title: '渠道',
      navLabel: '渠道', navKey: 'nav.channels', titleKey: 'page.channels.title',
      breadcrumbKey: 'nav.channels', group: 'primary', breadcrumbParent: '自动化',
      topbarActions: [], chrome: 'shell', futureTask: 'DINGTALK-IM-08',
      marker: 'DINGTALK-IM channels · /channels',
    }
    ```
    `PRODUCT_ROUTES = [MEETINGS_ROUTE, CHANNELS_ROUTE]`；`SIDE_NAV_ROUTES` 在 agents 后加 CHANNELS_ROUTE。
  - i18n keys（中文/英文都加）：`nav.channels`, `page.channels.title`, `channels.title`, `channels.description`, `channels.add`, `channels.empty`, `channels.emptyBody`, `channels.loading`, `channels.status.{stopped,starting,running,reconnecting,error}`, `channels.action.{enable,disable,restart,edit,delete,peers}`, `channels.form.{addTitle,editTitle,name,namePlaceholder,agent,enabled,secretStored,stored,save,saving,cancel,deleteConfirm,required}`, `channels.peers.{title,empty,rename,save,cancel,direct,group,session,key,lastActive}`, `channels.notice.{saved,toggled,restarted,deleted,renamed,failed}`, `channels.permission.{readonly,full,hint}`, `channels.fields.*`（字段 label/hint 可由后端 descriptor 提供，但 UI 固定 key 的按钮/标题必须有 i18n）。

- [ ] **Step 1: Write failing tests（示例）**

```tsx
// channels.test.tsx
it('renders channels, secret masking, status and peers', async () => {
  installHostWithOverview(view)
  renderPage('/channels')
  await waitFor(() => expect(screen.getAllByTestId('channel-card')).toHaveLength(2))
  expect(screen.getByText('运行中')).toBeInTheDocument()
  expect(screen.getByText(longError)).toHaveAttribute('title', longError)
  expect(screen.queryByText('secret-value')).toBeNull()
  // click peers → dialog with peerName / peerKey / sessionId
})

it('saves a new channel through the host with typed fields', async () => {
  // open add, fill name/agent/appKey/appSecret/robotCode/allowedStaffIds/groupId, toggle permission
  // await expect(invoke).toHaveBeenCalledWith('channel_save', { draft: expect.objectContaining({ kind: 'DINGTALK_BOT', config: expect.objectContaining({ appSecret: '...' }) }) })
})

it('toggles, restarts, renames peer and deletes through the host commands', async () => { /* ... */ })
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd frontend && ./node_modules/.bin/vitest run src/pages/channels/__tests__/channels.test.tsx`
Expected: FAIL（页面/组件/路由/i18n 不存在）。

- [ ] **Step 3: Implement client/page/CSS/route/i18n/tests**

- CSS 仅使用 `--surface`、`--border`、`--accent`、`--danger`、`--muted`、`--r-*`、`--space-*` 等已有 semantic tokens；可复用 `connectors.css` 的类名命名空间或新建 `.ch-*` 前缀，不要改 connectors 样式。
- `ChannelsPage` 的 status badge/按钮 testid 必须与测试一致；`listenHost` 使用 `useEffect` cleanup 避免测试泄漏；Tauri 非主机环境调用 `loadChannels` 失败时保持空态/host disabled 文案。
- 更新 `shell.test.tsx`/`sidebarPolish.test.tsx`/`meetings.test.tsx` 的 PRODUCT_ROUTES/SIDE_NAV 断言；`tokens.test.ts` 把 `channelsDir = join(srcRoot,'pages','channels')` 加进 `files`；i18n `CATALOGUE.md` 追加两语言对照行（至少包含新 key）。

- [ ] **Step 4: Run tests to verify they pass**

Run:
```bash
cd frontend
./node_modules/.bin/tsc -b
./node_modules/.bin/vitest run src/pages/channels/__tests__/channels.test.tsx src/shell/__tests__/shell.test.tsx src/shell/__tests__/sidebarPolish.test.tsx src/i18n/__tests__/catalogue.test.ts src/design/__tests__/tokens.test.ts
./node_modules/.bin/vite build
```
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add frontend/src/pages/channels frontend/src/App.tsx frontend/src/shell/routes.ts \
  frontend/src/shell/__tests__/shell.test.tsx frontend/src/shell/__tests__/sidebarPolish.test.tsx \
  frontend/src/pages/meetings/__tests__/meetings.test.tsx frontend/src/design/__tests__/tokens.test.ts \
  frontend/src/i18n/catalogue.ts frontend/src/i18n/CATALOGUE.md
git commit -m "feat(channels): add IM channels page and navigation [DINGTALK-IM-08]"
```

---

### Task 9: 一期真实端到端验收与文档（[DINGTALK-IM-09]）

**Files:**
- Create: `docs/tasks/2026-12-23-dingtalk-im-channel.md`（任务清单、证据占位、环境/限制）
- Modify: `docs/superpowers/specs/2026-12-23-anvil-dingtalk-im-channel-design.md`（若验收发现偏差，回写实现事实）
- Test: 自动化全套 + 真实钉钉手动验收（记录命令/退出码/证据路径，不伪造）

**Interfaces:**
- Consumes: Tasks 1–8 全部产物；真实企业内部应用机器人（Client ID / Client Secret / RobotCode），钉钉测试账号的 `senderStaffId`。
- Produces: 验收记录和可交付一期；若没有真实凭据，在 `docs/tasks/2026-12-23-dingtalk-im-channel.md` 明确记 `BLOCKED`（缺企业钉钉应用凭据/测试账号），不得用本地 mock 冒充端到端 PASS。

验收步骤（真实环境，优先 Windows 10 22H2；macOS 本地开发按仓库约定记录平台）：
1. 应用启动 `cargo build --locked -p anvil`，打开 `/channels`；新建渠道填假 AppSecret → 启用后状态变 `error`，`lastError` 含钉钉真实鉴权错误（不含 secret）。
2. 保存正确 AppKey/AppSecret/RobotCode、`allowedStaffIds` 填本人 `senderStaffId`、`allowedGroupIds` 留空、`permission=readonly` → 启用；状态 `starting` → `running`。
3. 钉钉客户端单聊机器人发 `你好` → 收到最终回复；Anvil `/chat` 历史出现标题 `钉钉 · <昵称>` 的会话，用户/助手消息完整；状态日志出现 turn 记录。
4. 同一单聊再发 `第二条` → 不新建会话，复用同一 session id；Anvil 历史中同一会话追加。
5. 非白名单账号发单聊 → 不运行 Agent，收到拒绝提示；发群消息 @ 不在白名单 → 无回复。
6. 加群到 `allowedGroupIds`，群内 @ 机器人 → 群会话创建，回复回到群；停用/删除渠道后不再回复；重启渠道重新连上。
7. 长回答 ≥ 4000 字（让 Agent 生成）→ 钉钉收到多条 `（i/N）` 消息，不截断；思考/工具调用不出现在钉钉。
8. 发送网络切换/重启（可选）验证重连状态与恢复。

- [ ] **Step 1: 跑自动化全套**

```bash
cargo test --locked --workspace
cd frontend && ./node_modules/.bin/tsc -b && ./node_modules/.bin/vitest run && ./node_modules/.bin/vite build
```
Expected: 全部 PASS（或明确记录与本任务无关的既存失败；不得 `|| true`）。

- [ ] **Step 2: 执行真实钉钉验收**

按上方 1–8 步骤记录实际结果、钉钉消息截图/日志（脱敏）到 `docs/tasks/2026-12-23-dingtalk-im-channel.md`（凭据不写入文件）。

- [ ] **Step 3: 记录 BLOCKED/修复**

缺钉钉凭据或企业权限则记录 `BLOCKED` 与需要的操作；若发现协议/会话/白名单问题，先修复并补测试再重跑；不得改口径。

- [ ] **Step 4: 更新任务文档并检查 git status**

确认只提交本任务文档/必要修复；不提交 `.qa/`、`build/` 或日志里的秘密。

- [ ] **Step 5: Commit**

```bash
git add docs/tasks/2026-12-23-dingtalk-im-channel.md docs/superpowers/specs/2026-12-23-anvil-dingtalk-im-channel-design.md
git commit -m "test(channels): record DingTalk IM phase-1 acceptance [DINGTALK-IM-09]"
```

---

### Task 10: 二期媒体 API 与文件安全落盘（[DINGTALK-IM-10]）

**Files:**
- Create: `src-tauri/src/channels/media.rs`
- Modify: `src-tauri/src/channels/dingtalk/api.rs`（增加 `download_media`、`upload_media`、`send_media`；OAPI token 缓存）
- Modify: `src-tauri/src/channels/dingtalk/mod.rs`（保持 `DingTalkApi` 导出）
- Modify: `src-tauri/src/channels/mod.rs`（`pub mod media;`）
- Test: `api.rs` / `media.rs` 内 `#[cfg(test)]`（本地 HTTP fixture）

**Interfaces:**
- Consumes: Task 2 `InboundMedia`、Task 3 `DingTalkApi` token/http helper、`ureq`。
- Produces:
  - `pub const MAX_MEDIA_BYTES: usize = 20 * 1024 * 1024;`、`pub const MAX_MEDIA_COUNT: usize = 4;`
  - `media.rs`:
    - `pub fn is_image_name(name: &str) -> bool`（png/jpg/jpeg/gif/bmp/webp/heic/tif/tiff）
    - `pub fn safe_upload_name(name: &str) -> String`（trim、取最后文件名、替换路径分隔符/控制字符、拒绝空/`.`/`..`、Windows 设备名加后缀、最长 80 chars 保留扩展名）
    - `pub fn save_unique_upload(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String>`（创建 `uploads` 目录、重名追加 `-1` 等；写文件失败返回可读错误）
    - `pub fn read_media_files(paths: &[String], workspace: &Path) -> Result<Vec<(PathBuf, String, Vec<u8>)>, String>`（canonicalize 每个路径；必须 `starts_with(workspace)`；只读常规文件；最多 `MAX_MEDIA_COUNT`；每个 ≤ `MAX_MEDIA_BYTES`；返回 `(path, file_name, bytes)`；越界/不存在/超限拒绝）
  - `DingTalkApi` 新增：
    - `pub fn download_media(&self, download_code: &str) -> Result<Vec<u8>, String>`（POST `/v1.0/robot/messageFiles/download` JSON `{downloadCode, robotCode}`；读 `downloadUrl` 后 GET；> MAX_MEDIA_BYTES 拒绝）
    - `pub fn upload_media(&self, file_name: &str, bytes: &[u8]) -> Result<String, String>`（OAPI token：GET `/gettoken?appkey=...&appsecret=...` 缓存；multipart POST `/media/upload?access_token=...&type=image|file`，字段名 `media`，读 `media_id`；> MAX_MEDIA_BYTES 拒绝）
    - `pub fn send_media(&self, peer_kind: PeerKind, peer_key: &str, file_name: &str, bytes: &[u8]) -> Result<(), String>`（先 `upload_media`；图片 `msgKey=sampleImageMsg` `msgParam={"photoURL":mediaId}`；其它 `sampleFile` `msgParam={"mediaId":mediaId,"fileName":file_name,"fileType":extension}`；单聊 `userIds:[peer_key]` / 群聊 `openConversationId:peer_key`；仍带 `robotCode`）
  - `DingTalkConfig` 已带 `oapi_base`（Task 3），媒体测试通过覆盖 `api_base`/`oapi_base` 指本地 fixture。

- [ ] **Step 1: Write the failing tests（示例）**

```rust
#[test]
fn safe_upload_name_blocks_traversal_and_windows_devices() {
    assert_eq!(safe_upload_name("../../etc/passwd"), "passwd");
    assert_eq!(safe_upload_name(r"C:\tmp\a.txt"), "a.txt");
    assert_eq!(safe_upload_name(".."), "file");
    assert!(safe_upload_name("CON.txt").starts_with("CON-"));
    assert_eq!(safe_upload_name(" 讲话!.txt ").ends_with(".txt"));
}

#[test]
fn save_unique_upload_adds_suffix_and_never_escapes() { /* temp dir; save same name twice -> a.txt, a-1.txt */ }

#[test]
fn read_media_files_rejects_outside_workspace_and_oversize() { /* temp workspace; outside path -> Err; 20MB+1 -> Err */ }

#[test]
fn media_api_uses_post_for_download_and_uploads_multipart() {
    // 本地 TcpListener fixture: /v1.0/robot/messageFiles/download 只接受 POST JSON 且带 token -> 返回 downloadUrl；下载 GET 返回字节
    // /gettoken 返回 access_token；/media/upload 校验 query type 和 body 包含 filename/字节 -> 返回 media_id
    // send_media 之后 fixture 收到 groupMessages/send 或 oToMessages/batchSend 的 sampleImageMsg/sampleFile
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --locked -p anvil channels::media channels::dingtalk::api`
Expected: FAIL。

- [ ] **Step 3: Implement media.rs + API additions**

- `ureq` 发送 multipart：用 `Vec<u8>` 手写 boundary 与 `--boundary\r\nContent-Disposition...`；`Content-Type: multipart/form-data; boundary=...`；不把 bytes 转 String；不把 token 写日志。
- OAPI token cache 独立于 v1 token；401/err 让 token 缓存失效（至少 `upload_media` 遇到 token 错误可重试一次）。
- `download_media` 与 `upload_media` 均先做大小检查（下载后检查字节数，上传前检查）。
- 测试 fixture 使用 `std::net::TcpListener`，每个请求 handshake 读 headers/body 后返回固定 JSON；避免测试访问外网。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --locked -p anvil channels::media channels::dingtalk::api`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels/media.rs src-tauri/src/channels/mod.rs src-tauri/src/channels/dingtalk/api.rs src-tauri/src/channels/dingtalk/mod.rs
git commit -m "feat(channels): add DingTalk media download and upload [DINGTALK-IM-10]"
```

---

### Task 11: 二期入站媒体与出站产物接入（[DINGTALK-IM-11]）

**Files:**
- Modify: `src-tauri/src/channels/engine.rs`（`ChannelSessions`/`ChannelReplier` 扩展；媒体分支；发送附件）
- Modify: `src-tauri/src/channels/bridge.rs`（下载入站媒体为 `ContextRef`；运行前后产物差集；实现 `send_file`）
- Modify: `src-tauri/src/channels/dingtalk/mod.rs`/`api.rs` 仅按需调整（保持 Task 10 接口）
- Test: `engine.rs` / `bridge.rs` 测试更新与新增（fake replier 记录文本+文件；pure artifact diff；media save test）

**Interfaces:**
- Consumes: Task 2 `InboundMessage.media`/`InboundMedia`、Task 10 `DingTalkApi::download_media`/`send_media`、`media::save_unique_upload`/`read_media_files`、`anvil_session::rail::build`、现有 `SessionState::send` 的 `ContextRef`。
- Produces:
  - `pub struct TurnReply { pub text: String, pub files: Vec<std::path::PathBuf> }`（`bridge` 返回；`files` 是绝对路径且已校验在当前渠道工作区内、最多 4、图片优先）
  - `ChannelSessions` trait 更新：
    - `fn ensure_session(...) -> Result<String, String>` 不变
    - `fn attachments(&self, channel: &ChannelRecord, inbound: &InboundMessage) -> Result<Vec<anvil_session::model::ContextRef>, String>`（一期默认实现返回空；二期实现下载并保存）
    - `fn run_turn(&self, session_id: &str, text: &str, context: &[ContextRef], permission: &str) -> Result<TurnReply, String>`
  - `ChannelReplier` trait 增加：`fn send_file(&self, peer_kind: PeerKind, peer_key: &str, file: &std::path::Path) -> Result<(), String>;`（默认实现返回 Err 或允许 fake；生产实现 `DingTalkReplier::send_file` 读取文件并 `api.send_media`，超过 20MiB 拒绝）
  - `bridge.rs` 纯 helper：`pub fn new_artifacts(before: &BTreeSet<(String, u64)>, after: &[RailArtifact]) -> Vec<PathBuf>`（按新增/变化、图片优先、limit 4、仅 `Path::is_file` 且 inside channel workspace）
  - `ChannelSessionBridge` 使用 Task 4 已保留的 `api: Arc<DingTalkApi>` 字段；`attachments`: 对每个 `InboundMedia` 调 `download_media`，文件名/默认名用 `safe_upload_name`，写入 `uploads`，返回 `ContextRef { kind: File, path: saved_abs, label: Some(name) }`；总计算/个数超限返回 Err/可读提示；`run_turn`：运行前 `artifacts_snapshot`（通过 `SessionState::with_reader` 读取 `session.project_path`/messages/runs/events 并 `rail::build`），`state.send(session_id, text, context.to_vec(), Some(permission.to_string()), None)`，运行后再 `rail::build` 计算新增 artifacts，返回 `TurnReply { text: outcome_text(&report)?, files }`；`send_file` 使用该文件 bytes。
  - 入站图片降级：若 `state.send` 返回含 `cannot attach images` 的错误，则去掉 `ContextKind::File` 的图片引用（保留普通文件引用），把正文追加 `\n（用户发来图片，已保存到 uploads/<name>，当前运行时/模型不能看图）` 后重试一次；若仍失败再回错误。
  - `engine.rs` worker：
    - 有 media 时不再直接回 `UNSUPPORTED_MEDIA_TEXT`（仅当 `attachments` 返回 Err 且无文本时返回可读附件失败文案）；先 `ensure_session`；`let refs = sessions.attachments(&channel, &inbound)?`；`run_turn(..., &refs, channel.permission())`；先 `replier.reply` 文本分段，再 `for file in turn.files { replier.send_file(...) }`；
    - 附件失败/文件发送失败只记录错误，不让主回复消失；`TurnReply` 文本为空使用 `EMPTY_REPLY_TEXT`。
- 测试：
```rust
#[test]
fn inbound_image_is_downloaded_saved_and_passed_as_context() { /* fake ChannelSessions receives ContextRef; model images path */ }
#[test]
fn new_artifacts_returns_changed_files_images_first_limited_to_four() { /* before/after sets; missing/outside filtered */ }
#[test]
fn engine_sends_text_then_files_and_keeps_text_when_file_send_fails() { /* fake replier records order; send_file Err still text delivered */ }
```
- [ ] **Step 1: Write failing tests**

Run: `cargo test --locked -p anvil channels::engine channels::bridge`

Expected: FAIL（trait 签名/新增行为未实现）。

- [ ] **Step 2: Implement modifications**

- 所有路径比较用 `std::fs::canonicalize` + `starts_with`（与 `file_actions`/rail 一致）；不存在文件跳过不报错。
- `rail::build` 读取 via `SessionState.with_reader`：`let session = store.session(id)?; let messages=...; runs=...; events=...; Ok(rail::build(&session.project_path,...))`，注意 `with_reader` 闭包不能返回 `RailView` 以外的错误处理；用 `map_err(|e| e.to_wire().to_string())`。
- 保持文本拆分 Task 2 不变；附件单独发。

- [ ] **Step 3: Run tests to verify pass**

Run: `cargo test --locked -p anvil channels::engine channels::bridge`
Expected: PASS。

- [ ] **Step 4: 补跑 `cargo test --locked -p anvil channels::`**
Expected: PASS（Task 4 旧测试随 trait 更新但仍保证一期文本行为）。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels/engine.rs src-tauri/src/channels/bridge.rs
git commit -m "feat(channels): support inbound media and outbound artifacts [DINGTALK-IM-11]"
```

---

### Task 12: 主动推送、loopback CLI 与 Agent 提示（[DINGTALK-IM-12]）

**Files:**
- Create: `src-tauri/src/channels/push.rs`
- Modify: `src-tauri/src/channels/mod.rs`（`pub mod push;`）
- Modify: `src-tauri/src/bridge.rs`（`GET /channels`、`POST /channel/send`；`write_render` 写 `anvil-channel.mjs`；常量 `CHANNEL_CLI`）
- Modify: `src-tauri/src/session.rs`（`PANE_TOOLS` 增加 IM 渠道 CLI 说明）
- Modify: `src-tauri/src/channels/commands.rs`（增加 `channel_push` Tauri 命令；权限 `allow-channel-push` 加入三处列表）
- Modify: `src-tauri/permissions/anvil.toml`、`src-tauri/capabilities/main.json`、`src-tauri/tests/host_contract.rs`（新增 `channel_push`）
- Modify: `frontend/src/pages/channels/client.ts`、`ChannelsPage.tsx`（peer 对话框加“推送测试”输入框/按钮，调用 `channel_push`；i18n 增加 `channels.push.*`）
- Test: `push.rs` / `bridge.rs` / `session.rs` 测试 + 前端 channels 测试补充

**Interfaces:**
- Consumes: Task 1 store、Task 3 `DingTalkApi`、Task 2 `split_text`、Task 10 `media::read_media_files`/`send_media`、现有 `bridge.rs` loopback 模式。
- Produces:
  - `pub fn list_for_agent(app: &AppHandle) -> serde_json::Value`：`{ok:true, channels:[{id,name,kind,status,enabled,peers:[{peerKey,peerKind,peerName,sessionId}]}]}`（只 enabled 渠道、不含 config/secret）
  - `pub fn send_from_bridge(app: &AppHandle, body: &str) -> serde_json::Value`：解析 `{channel, peer, text, paths?}`；调 `push_text`；返回 `{ok:true, sent}`；错误返回 `{ok:false,error}`
  - `pub fn push_text(app: &AppHandle, channel_selector: &str, peer_selector: &str, text: &str, paths: &[String]) -> Result<usize, String>`
  - `#[tauri::command] pub async fn channel_push(app: AppHandle, state: State<'_, CatalogState>, id: String, peer_key: String, text: String) -> Result<usize, String>`（UI 测试；只允许已存在 peer、enabled 渠道；空文本拒绝）
  - `bridge.rs` CLI `anvil-channel.mjs`：
    - `node ~/.anvil/bin/anvil-channel.mjs list`
    - `node ~/.anvil/bin/anvil-channel.mjs send '{"channel":"...","peer":"...","text":"...","paths":["..."]}'`
  - `session.rs` `PANE_TOOLS` 增加：
    ```
    ## IM 渠道（钉钉）
    用户说“发到钉钉 / 完成后通知我 / 提醒我”且当前有已连接的钉钉渠道时，先 list 再 send：
      node ~/.anvil/bin/anvil-channel.mjs list
      node ~/.anvil/bin/anvil-channel.mjs send '{"channel":"ch_...","peer":"...","text":"...","paths":["out/result.png"]}'
    channel 可用渠道 id 或名称；peer 可用 peerKey 或显示名；paths 只能是当前渠道工作区内相对/绝对路径；不要编造 peer，没有渠道就如实说明。
    ```

`push_text` 规则：
- 读 `catalog.channels()` 过滤 enabled；`channel_selector` 按 id 或 name 精确匹配（大小写不敏感 trim；多候选报“渠道不唯一”）；`peer_selector` 在该渠道 peers 中按 `peer_key` 或 `peer_name` 匹配，多候选报错；不存在/渠道 disabled → Err。
- `text` trim 非空；`split_text` 逐段 `DingTalkApi::send_text`；`paths` 用 `read_media_files(paths, &channel_workspace)`（workspace = `state.state_dir()/channels/<channel.id>`）校验并 `send_media`；总发送条数 = 文本分段数 + 文件数；任何一步失败返回 Err（已发送条数不隐瞒，错误信息带原因）。
- `channel_push` Tauri 命令：按 id 查渠道 + peer，要求 enabled，调用同逻辑（可共用 `push_text` 但需要 `AppHandle` 或直接 `SessionState`/`CatalogState`；实现时让 `push_text` 接受 `&AppHandle`，command 用 `State` 时把 AppHandle 传入）。
- `bridge.rs` route 注册 `("GET", "/channels") => crate::channels::push::list_for_agent(app).to_string()`, `("POST", "/channel/send") => ...`。
- `write_render` 写 `anvil-channel.mjs`；注意 CLI 与已有脚本一样从 `~/.anvil/bridge.json` fallback `browser.json` 读 port；输出 JSON/exit code 规则一致。
- `PANE_TOOLS` 是每个 session 的 prompt 一部分，更新测试 `every_session_is_told_about_the_pane_browser` 断言含 `anvil-channel.mjs`。

测试：
```rust
#[test]
fn push_resolves_channel_and_peer_and_rejects_ambiguous_or_disabled() { /* pure resolve helper with temp store records */ }
#[test]
fn push_splits_long_text_and_validates_workspace_paths() { /* fake DingTalkApi? use trait? 或者解析 helper + media::read_media_files tests */ }
```
为了可单测 `push_text` 可注入 `pub trait ChannelSender { fn send_text...; fn send_media... }` 或让 `push.rs` 的纯解析/发送循环通过 `DingTalkApi` 但测试用 `#[cfg(test)]` fake？计划建议定义 `pub trait PushTransport: Send + Sync { fn send_text(&self, peer_kind: PeerKind, peer_key: &str, text: &str) -> Result<(), String>; fn send_media(...); }`，生产 `DingTalkPushTransport` 包装 `DingTalkApi`，让 `push_text_with(transport, ...)` 可测；`push_text` 读 app/store 构造 transport。

- [ ] **Step 1: Write the failing tests**

Run: `cargo test --locked -p anvil channels::push`（先失败）；前端补一个 `channel_push` 调用测试。
- [ ] **Step 2: Implement push.rs + bridge + CLI + prompt + command + UI**
- [ ] **Step 3: Run tests**

```bash
cargo test --locked -p anvil channels::push
cargo test --locked -p anvil host_contract
cd frontend && ./node_modules/.bin/tsc -b && ./node_modules/.bin/vitest run src/pages/channels/__tests__/channels.test.tsx src/i18n/__tests__/catalogue.test.ts
```
Expected: PASS。

- [ ] **Step 4: Verify existing loopback tests still pass**

Run: `cargo test --locked -p anvil bridge`
Expected: PASS；真实 `anvil-channel.mjs list/send` 在 Task 13 真机验收覆盖。

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/channels/push.rs src-tauri/src/channels/mod.rs src-tauri/src/channels/commands.rs \
  src-tauri/src/bridge.rs src-tauri/src/session.rs src-tauri/src/lib.rs src-tauri/src/desktop.rs \
  src-tauri/permissions/anvil.toml src-tauri/capabilities/main.json src-tauri/tests/host_contract.rs \
  frontend/src/pages/channels/client.ts frontend/src/pages/channels/ChannelsPage.tsx \
  frontend/src/pages/channels/__tests__/channels.test.tsx frontend/src/i18n/catalogue.ts frontend/src/i18n/CATALOGUE.md
git commit -m "feat(channels): add proactive DingTalk push and agent CLI [DINGTALK-IM-12]"
```

---

### Task 13: 定时任务投递到钉钉渠道 + 二期验收（[DINGTALK-IM-13]）

**Files:**
- Modify: `crates/anvil-session/src/schedule.rs`（schema/Record/Draft/SQL/ensure_schema 补列/测试）
- Modify: `src-tauri/src/schedules.rs`（`run_one(app, state, record)`；`output_target == "im"` 投递；bridge create 解析 channel/recipient；测试）
- Modify: `frontend/src/pages/schedules/client.ts`、`NewScheduleDialog.tsx`、`SchedulesPage.tsx`、`__tests__/*`（输出选项 `im`、渠道/peer 下拉、详情展示）
- Modify: `frontend/src/i18n/catalogue.ts` + `CATALOGUE.md`（schedules IM keys）
- Modify: `docs/tasks/2026-12-23-dingtalk-im-channel.md`（二期验收记录/限制）
- Test: `schedule.rs` 测试、`schedules.rs` 测试、Schedules 前端测试

**Interfaces:**
- Consumes: Task 12 `channels::push::push_text`/`list_for_agent`；Task 7 channel commands/peers；现有 `SessionState`/`schedules` execution.
- Produces:
  - `ScheduleRecord`/`ScheduleDraft` 新增 `channel_id: String`、`channel_peer_key: String`（serde default 空串）；`schedules` 表新增列：
    ```sql
    channel_id TEXT NOT NULL DEFAULT '',
    channel_peer_key TEXT NOT NULL DEFAULT ''
    ```
    `ensure_schema` 对已有库补列（先 `PRAGMA table_info(schedules)` 检查列，再 `ALTER TABLE schedules ADD COLUMN ...`，复用 meetings/store 或 catalog add_column 的做法；`CREATE TABLE IF NOT EXISTS` 新库直接包含列）。
  - `ScheduleRecord` 读取/保存/更新 SQL、`COLUMNS` 包含新列；`validate`：`output_target == "im"` 时 `channel_id`/`channel_peer_key` 非空（否则 `Error::Rejected("output_target=im requires channel_id and channel_peer_key")`）；其他 target 保持原行为。
  - `schedules::run_one(app: &AppHandle, state: &SessionState, record)`：turn 完成后 `if record.output_target.eq_ignore_ascii_case("im")` 调 `crate::channels::push::push_text(app, &record.channel_id, &record.channel_peer_key, &final_text, &[])`；成功保持 `success`；失败 occurrence `failed`，reason 含推送错误；注意冒烟测试 `run_one` 需要会失败 type signature 多处调用点（`schedule_run_now` 和 `tick`）同步传入 `&app`（`tick` 有 app；run_now 有 app）。
  - `create_from_bridge` 解析 `channel`/`recipient` 可选字段：按渠道 id/name 与 peerKey/peerName 解析；解析逻辑复用 `channels::push` 的 resolve helper；`output` 为空且给了 channel/recipient 时可默认 `"im"`（或要求显式 `output:"im"`，计划采用 `output` 字段 `"im"` + `channel`/`recipient`，桥接 CLI 可传 `output:"im"`）。
  - 前端 `ScheduleRecord` 加字段；`NewScheduleDialog` `OUTPUTS` 增加 `'im'`，选中 `im` 时加载 `channels_overview()`（仅 enabled 渠道）和 `channel_peers(id)`，显示渠道/接收人下拉，提交 `outputTarget:'im', channelId, channelPeerKey`；`SchedulesPage` 详情显示 IM 目标名称（渠道名 + peer 名或 key）；sample 模式不触发 host 调用。
  - 验收：更新 `docs/tasks/2026-12-23-dingtalk-im-channel.md` 记录二期步骤：
    - 钉钉发图片/文件 → workspace `uploads/...` 出现文件，聊天记录上下文引用/Rail references 可见；
    - Agent 在完全访问渠道生成文件 → 钉钉收到图片/文件（最多 4，图片优先）；
    - `anvil-channel.mjs list` 返回渠道/peer；`send` 成功推文本/文件；非法路径被拒绝；
    - 定时任务 `output_target=im` 到点后钉钉收到结果，Anvil 定时页详情显示渠道/接收人；
    - 真实凭据缺失时记录 BLOCKED，不伪造 PASS。

测试示例：
```rust
#[test]
fn schedule_im_target_roundtrips_and_validates_required_peers() {
    // save draft outputTarget="im", channelId="ch-1", channelPeerKey="staff-1"
    // get/list 保留字段；outputTarget="im" 缺 channel/peer 报错；旧 db 补列后仍可读取旧行（空 strings）
}
#[test]
fn schedule_run_with_im_target_pushes_text_on_success() {
    // 通过 fake push/或测试 run_one 的投递决策 helper；不要把真实网络放进单测
}
```
（前端测试：NewScheduleDialog 选 IM 后显示渠道/接收人，saveSchedule 调用 payload 带新字段。）

- [ ] **Step 1: Write failing tests**
- [ ] **Step 2: Run them, verify they fail**

Run: `cargo test --locked -p anvil-session schedule`、`cargo test --locked -p anvil schedules`、`frontend vitest src/pages/schedules`
Expected: FAIL。

- [ ] **Step 3: Implement schema + backend executor + frontend + bridge parsing**

注意 `ensure_schema` 在旧库上补列，不能只改 `CREATE TABLE`（老用户已有 `sessions.sqlite`）；SQL 参数顺序按 `COLUMNS`/`read_record`/`save` 全量核对，避免字段错位。`run_one` 的交付失败不得吞掉 turn 状态；保留原 `output_target` library/inline/mail 原样存值、不改变现有 UI 标签（只是新增 im 选项）。

- [ ] **Step 4: Run tests + full verification**

```bash
cargo test --locked --workspace
cd frontend && ./node_modules/.bin/tsc -b && ./node_modules/.bin/vitest run && ./node_modules/.bin/vite build
```
Expected: PASS。然后按 `docs/tasks/2026-12-23-dingtalk-im-channel.md` 记录二期真实/阻塞验收（缺凭据写 BLOCKED）。

- [ ] **Step 5: Commit**

```bash
git add crates/anvil-session/src/schedule.rs src-tauri/src/schedules.rs \
  frontend/src/pages/schedules frontend/src/i18n/catalogue.ts frontend/src/i18n/CATALOGUE.md \
  docs/tasks/2026-12-23-dingtalk-im-channel.md docs/superpowers/specs/2026-12-23-anvil-dingtalk-im-channel-design.md
git commit -m "feat(channels): deliver scheduled tasks to DingTalk and record phase-2 acceptance [DINGTALK-IM-13]"
```

---

## 交付与派发顺序

按 Task 1 → Task 13 顺序派发；Task 1/2/3 可并行（接口已冻结），Task 4 依赖 1/2/3，Task 5/6 依赖 4，Task 7/8 依赖 6/7，Task 9 在一期 8 后做真实验收。二期 Task 10/11 可在 9 后顺序做；Task 12 依赖 1/3/10，Task 13 依赖 12/7/8。每个 task 完成后必须由独立 reviewer 检查接口一致性、测试是否真跑以及是否修改技术栈；最后再跑 `cargo test --locked --workspace`、前端全套与真实钉钉验收。未过真实钉钉验证前不要称一期/二期完成。
