# Anvil 钉钉 IM 渠道设计（DINGTALK-IM）

> 状态：设计基线，供实施计划 [2026-12-23-anvil-dingtalk-im-channel-plan.md](../plans/2026-12-23-anvil-dingtalk-im-channel-plan.md) 使用。
> 参考实现：`/Volumes/work/projects/my-agent`（commit `452e275`）的 Phase 19/20 渠道实现与 `docs/技术方案.md`。

## 1. 目标

让 Anvil 用户可以在钉钉里直接和企业内部应用机器人单聊（或群聊 @ 机器人），消息进入 Anvil 的一个真实会话，Agent 回复最终答案回钉钉，同时在 Anvil 聊天历史里保留完整会话记录。

### 一期（DINGTALK-IM-01 ~ 09）

- 钉钉企业内部应用机器人，**Stream 模式**（不需要公网入口）
- 文本消息与 `richText` 文本片段；语音消息取钉钉自带 `recognition` 文本
- 单聊 + 白名单群聊
- 允许发送者白名单；渠道权限配置默认只读
- 按 `msgId` 去重、按 peer 串行队列
- 最终回复（`sampleText` / `sampleMarkdown`），长消息拆分
- 独立的「渠道」管理页、状态/错误展示、启停/重载/删除、会话列表

### 二期（DINGTALK-IM-10 ~ 13）

- 入站图片/文件/视频下载并落到渠道工作区，图片作为多模态上下文、文件作为工作区引用
- 出站本轮新增产物：图片用 `sampleImageMsg`、其它用 `sampleFile`
- 主动推送：loopback bridge `GET /channels`、`POST /channel/send`，生成 `~/.anvil/bin/anvil-channel.mjs`，Agent 可在会话里主动发钉钉消息
- 定时任务投递目标增加钉钉渠道 + peer：定时任务跑完后把结果发到指定钉钉单聊/群聊
- 钉钉管理页会话对话框里可做推送测试

### 非目标（不在一/二期）

- 钉钉互动卡片 / AI 卡片流式输出（普通机器人消息不支持编辑）
- HTTP 回调模式
- 飞书 / 其他 IM 渠道
- 多副本部署；Anvil 是单机桌面应用，token 缓存可在进程内
- 不引入 Java/Node 服务、不更换 SQLite / Rust / Tauri / React 技术栈；协议层用 Rust crate 实现

## 2. 为什么新增「渠道」而不是塞进连接器

连接器是 Agent → 外部服务的工具授权（邮箱、Notion、钉钉文档）；IM 渠道是外部消息 → 本机 Agent 的反向入口，需要常驻长连接、会话映射、去重、队列、生命周期和更强的访问控制。my-agent 也把两者分成 `connectors` 和 `channels` 两个模块，本方案沿用该边界。

现有 `DINGTALK_DOC` 连接器保持不动。钉钉机器人作为新的 `DINGTALK_BOT` 渠道类型，可复用同一个企业内部应用的 AppKey/AppSecret（该应用同时开文档权限和机器人能力时），但配置与审计独立。

## 3. 架构与数据流

```
钉钉 App 机器人 (Stream 模式)
  ↓ WSS: api.dingtalk.com 注册 → wss-open-connection
Anvil Rust ChannelRuntime（每渠道一个监督线程）
  ↓ 收到 CALLBACK 帧：先 ACK，再非阻塞交给 ChannelEngine
ChannelEngine（每渠道一个实例）
  ├─ parse payload / 自身消息过滤
  ├─ 直接/群聊白名单
  ├─ catalog.sqlite: channel_events 去重 (msgId)
  ├─ 按 (channel_id, peer_key) 内存队列串行处理
  ├─ ChannelSessionBridge
  │    ├─ channel_peers 映射：peer ↔ Anvil session_id
  │    ├─ 首次创建 session：state_dir/channels/<channel_id> 独立工作区
  │    └─ SessionState.run_turn：send(..., permission=Some("readonly"))
  ├─ 取 SendReport.message 的最终正文（不含思考/工具过程）
  └─ ChannelReplier → DingTalkApi（accessToken + OpenAPI 发送）
       ├─ 单聊：POST /v1.0/robot/oToMessages/batchSend
       └─ 群聊：POST /v1.0/robot/groupMessages/send

Anvil 聊天历史：同一 session，标题带「钉钉 · 昵称 / 钉钉群 · 群名」前缀
```

关键原则：

1. **Stream 读循环绝不等待 Agent**：收到 `CALLBACK` 立即 ACK；解析、白名单、去重后只入队，队列 worker 在线程里跑 Agent。
2. **一个 peer 一个串行队列**：Anvil `SessionState` 同一 session 同时只允许一个 turn；同 peer 后续消息排队，不同 peer 可并行。
3. **每个钉钉会话对应一个持久 Anvil session**：首次创建，后续复用；会话历史只在 Anvil 本地，DingTalk 侧不依赖历史接口。
4. **默认只读**：渠道 turn 固定 `permission = "readonly"`；不把外部消息接到需要人工审批或全权限的工具模式。
5. **只发正文**：回复取 `SendReport.message` 最终助手消息；不发送思考、工具调用、工具结果。
6. **渠道权限是显式开关**：默认 `readonly`；只有用户显式选择 `full` 才允许写入/命令/生成产物，UI 必须标红警告。

## 4. 数据模型（`catalog.sqlite`）

所有渠道配置、peer 映射和去重记录放在现有 `catalog.sqlite`，与连接器/模型凭据同库；会话仍由 `sessions.sqlite` 拥有。

### 4.1 `channels`

| 字段 | 说明 |
|---|---|
| `id` | `ch_<millis>_<seq>`，进程内唯一 |
| `kind` | `DINGTALK_BOT` |
| `name` | 用户给渠道起的名字 |
| `agent_id` | 绑定的 Agent id（catalog agent） |
| `config_enc` | BLOB：JSON 配置经 `anvil_catalog::secrets::protect` 加密 |
| `enabled` | 是否启用 |
| `status` | `stopped` / `starting` / `running` / `reconnecting` / `error` |
| `last_error` | 最近错误（连接/鉴权/发送失败说明） |
| `last_connected_at` | 最近成功连上 Stream 的 RFC3339 时间 |
| `created_at`, `updated_at` | 时间戳 |

配置字段（`DINGTALK_BOT` descriptor）：

- `appKey` 文本，必填
- `appSecret` 密码，必填，保存后 UI 只看到 `***`
- `robotCode` 文本，必填（通常与 AppKey 相同）
- `allowedStaffIds` 文本，必填：`senderStaffId` 白名单，逗号或换行分隔
- `allowedGroupIds` 文本，可选：群 `conversationId` 白名单，逗号或换行分隔；留空 = 不使用群聊
- `permission` select，可选：`readonly`（默认，只读工具）/ `full`（完全访问，允许写入、命令和生成产物；UI 标红警告）

### 4.2 `channel_peers`

| 字段 | 说明 |
|---|---|
| `channel_id` | 外键 → `channels.id` |
| `peer_key` | 单聊 = `senderStaffId`；群聊 = `conversationId` |
| `peer_kind` | `direct` / `group` |
| `peer_name` | 展示名：发送者昵称或群标题，可修改 |
| `session_id` | 映射的 Anvil session id |
| `last_active_at` | 最近消息时间 |
| `created_at` | 创建时间 |
| PK | `(channel_id, peer_key)` |

### 4.3 `channel_events`

| 字段 | 说明 |
|---|---|
| `channel_id` | 外键 → `channels.id` |
| `event_key` | 钉钉 `msgId`（截断到 256 字符） |
| `seen_at` | 首次处理时间；清理超过 24 小时记录 |
| PK | `(channel_id, event_key)` |

## 5. 钉钉协议要点（已对照官方协议与 my-agent/AgentScope 实现）

### 5.1 创建与凭据

- 企业内部应用 → 应用信息取 Client ID/AppKey、Client Secret/AppSecret
- 应用能力 → 机器人 → 消息接收模式选择 **Stream 模式** → 发布
- RobotCode 通常等于 AppKey，但必须作为发送参数保存并校验

### 5.2 Stream 连接

- 注册：`POST https://api.dingtalk.com/v1.0/gateway/connections/open`
  - body：`clientId`（appKey）、`clientSecret`（appSecret）、`ua: "anvil/<version>"`、`subscriptions: [{type:"CALLBACK", topic:"/v1.0/im/bot/messages/get"}]`
  - 返回 `endpoint`（wss URL）+ `ticket`（90 秒有效、单次使用）
- WebSocket：连接 `endpoint?ticket=...`
- 帧 envelope：`type` = `SYSTEM` / `EVENT` / `CALLBACK`；`headers.messageId`、`headers.topic`；`data` 为 JSON 字符串
- 处理：
  - `SYSTEM` `ping`：原样回显 `data`，`code: 200`，headers 回传 `messageId`
  - `SYSTEM` `disconnect`：立即关闭并重新注册（新 ticket）
  - `CALLBACK` `/v1.0/im/bot/messages/get`：**先回 ACK**（`code:200`, `data:"{\"response\":null}"`），再解析 `data` 并交给 Engine
  - `CALLBACK` 其他 topic：ACK 404
  - `EVENT`：ACK `{"status":"SUCCESS"}`，不订阅 `*`
- 心跳：服务端 `ping` 回显；客户端每约 20 秒发送 WebSocket `Ping` 保活；断线/错误用指数退避 1s → 60s 重连，每次重连重新注册新 ticket；成功后退避归零
- 桌面端注意：休眠、断网、Wi-Fi 切换后要能恢复；停止时通过取消信号退出，不留下后台连接

### 5.3 入站消息

文本取 `text.content`；`richText` 拼接文字片段；`audio` 有 `recognition` 时取转写文本；`picture`/`file`/`video` 在二期下载（一期回“当前只支持文字消息”）。`msgtype` 与 `content` 字段同时兼容顶层与 `content` 嵌套位置。

- `conversationType = "1"` 单聊：peer_kind `direct`；peer_key = `senderStaffId`
- `conversationType = "2"` 群聊：peer_kind `group`；peer_key = `conversationId`
- 自身消息过滤：`senderId == chatbotUserId` 或 `senderStaffId == chatbotUserId` 丢弃
- 文本清理：去首尾空白、把 `U+2005`（钉钉 @ 后四分之一空格）归一为普通空格
- `msgId` 必填；缺失则丢弃
- 媒体附带 `downloadCode`、`fileName`（file/audio/video）、`pictureDownloadCode`（picture）

### 5.4 白名单与拒绝

- 单聊：`senderStaffId` 必须存在于 `allowedStaffIds`；不存在则不创建会话、不跑 Agent；可回一条“你不在允许名单中”的拒绝消息（仅单聊，群聊不回复避免刷屏）
- 群聊：`conversationId` 必须存在于 `allowedGroupIds`，且 `senderStaffId` 必须存在于 `allowedStaffIds`；不满足直接丢弃
- 缺失 `senderStaffId`（例如外部联系人）直接丢弃，不能用 senderId 代替白名单判断

### 5.5 回复

- 先用 `POST https://api.dingtalk.com/v1.0/oauth2/accessToken`（body `{appKey, appSecret}`）换 token，缓存到过期前 120 秒；同一实例 token 失效/401 时清缓存并重试一次
- 出站统一加 `x-acs-dingtalk-access-token`
- 单聊：`POST /v1.0/robot/oToMessages/batchSend`
  - `{robotCode, userIds:[peer_key], msgKey, msgParam}`
- 群聊：`POST /v1.0/robot/groupMessages/send`
  - `{robotCode, openConversationId:peer_key, msgKey, msgParam}`
- `msgKey`：文本用 `sampleText`（`msgParam = {"content":"..."}`）；包含 Markdown 特征（换行、`**`、```、`[` 等）时用 `sampleMarkdown`（`msgParam = {"title":"Anvil","text":"..."}`）
- `msgParam` 必须是 JSON 字符串
- 长文本：按 `DEFAULT_MAX_CHARS = 2000` 拆成多条，每段 `（i/N）\n` 前缀；优先级：空行 > 换行 > 句末标点 > 字符硬切；按 Rust `char` 切分避免截断 emoji；内容不丢
- 发送失败记录错误并尽量更新状态；不重试整轮 Agent

## 6. 会话桥接

- 渠道工作区：`<state_dir>/channels/<channel_id>`（`state_dir` 来自 `SessionState`，即 Anvil data dir 下 `workspace`）
- 首次消息用 `SessionState::open_for_agent(channel.agent_id, workspace, Some(title))` 创建真实会话
- 标题：单聊 `钉钉 · {senderNick | senderStaffId}`；群聊 `钉钉群 · {conversationTitle | conversationId}`；最多 40 个字符
- 已有 peer 且 `session_id` 对应的会话仍存活 → 复用
- 每轮 `SessionState::send(session_id, text, context_refs, Some(permission), None)`；`permission` 来自渠道配置（默认 `readonly`）
- 成功后从 `SendReport.message` 取最终正文；`status != "completed"` 或发送错误时返回可读失败文案
- 会话在 Anvil 聊天列表可见，并保留消息记录；peer 列表展示对应 session id
- 二期：入站媒体保存到 `<channel_workspace>/uploads/<safe_name>`，并通过 `ContextRef { kind: File, path, label }` 交给现有上下文解析（图片自动成为附件块）；出站产物从 `anvil_session::rail::build` 的 artifacts 差集提取本轮新增文件

## 7. 生命周期与管理接口

运行时由 `desktop.rs` 的 `.setup` 启动，`RunEvent::Exit` 调用 `shutdown`。

- 启动时读取所有 enabled 渠道：
  1. 先 `preflight()` 调 `accessToken` 验证凭据（失败 → `status=error` + 真实错误）
  2. 成功则设定 `starting`，起渠道线程连接 Stream；连接成功 → `running` + `last_connected_at`；断线重连 → `reconnecting` + 错误
  3. 未启用渠道的状态归一为 `stopped`
- 配置变更（保存/启停/删除/重启）通过命令队列串行处理：先停旧线程，再按新配置启动或保持停止；避免同一渠道启动两次
- 运行状态变化 emit `anvil://channels`（payload `{channelId, status}`）；前端收到后重拉 overview
- Tauri 命令（全部仅 main window 权限）：
  - `channels_overview` → `{ types, channels, agents }`
  - `channel_save` → 校验/脱敏/生成 id/保存并通知 reload
  - `channel_delete`
  - `channel_toggle`
  - `channel_restart`
  - `channel_peers`
  - `channel_rename_peer`

## 8. UI

新增产品路由 `/channels`（不改冻结的 `routes.json` 原型九屏；作为 `PRODUCT_ROUTES` / 侧栏入口），页面：

- 渠道列表：名称、状态、绑定 Agent、peer 数、最近错误、最后连接时间
- 操作：启用/停用、重载、编辑、删除（确认）、查看会话
- 新建/编辑对话框：渠道名、Agent 下拉、按 descriptor 动态渲染字段（secret 只显示“已保存/留空不改”）、保存后立即启用开关
- 会话对话框：peer 列表（单聊/群聊、显示名、peerKey、映射 sessionId、最近活跃），支持改名
- 不使用原始颜色值；样式使用现有 semantic tokens
- i18n 中英文成对补齐

## 9. 二期能力设计

### 9.1 入站媒体

- `DingTalkApi::download_media(downloadCode)`：`POST /v1.0/robot/messageFiles/download`，body `{downloadCode, robotCode}`，header `x-acs-dingtalk-access-token`，取 `downloadUrl` 后用 `ureq` 下载
- 文件上限 20 MiB；保存到 `<channel_workspace>/uploads/`，文件名清洗：去路径分隔符/控制字符、Windows 保留名处理、重名加 `-1/-2`；拒绝 `..` 逃逸
- 图片/文件/视频统一转为 `ContextRef { kind: File, path, label: Some(fileName) }`：现有 `anvil_session::context` 会识别图片为附件、文本为内联、二进制为路径说明
- 如果运行时或模型不能 attach 图片：降级为不带图片上下文，正文追加“收到图片已保存到 uploads/<name>”并重试一次（避免整个消息失败）
- 语音有 `recognition` 直接用转写文本，不下载音频；没有识别文本时回“语音无法识别”
- 单条消息多个附件时全部保存并作为多个 `ContextRef`；总大小/数量做上限保护（单条最多 4 个、合计 20 MiB）

### 9.2 出站产物

- 每轮运行前对 session 的 `rail::build(...).artifacts` 做 `(path, bytes)` 快照；运行后取新增/变化的产物
- 最多发送 4 个，图片优先；忽略用户上传的 SOURCE 文件（没有 artifact 记录即天然排除）
- 发送方式：先文本（拆分后）再逐个媒体；每个媒体通过 `DingTalkApi::send_media(peer_kind, peer_key, file_name, bytes)`：
  - `oapi` 取 token：`GET https://oapi.dingtalk.com/gettoken?appkey=...&appsecret=...`
  - `POST https://oapi.dingtalk.com/media/upload?access_token=...&type=image|file`（multipart，字段名 `media`）得到 `media_id`
  - 图片：`sampleImageMsg`，`msgParam = {"photoURL": mediaId}`
  - 其他文件：`sampleFile`，`msgParam = {"mediaId": ..., "fileName": ..., "fileType": 扩展名}`
  - 单聊/群聊分别走 `oToMessages/batchSend` / `groupMessages/send`，peer id 必须是裸 id
- 失败只记日志并提示，不能把主回复变成失败；文件不存在/超限/越界跳过

### 9.3 主动推送与 Agent 工具

沿用现有 loopback bridge 模式（同 `anvil-connector.mjs` / `anvil-memory.mjs`）：

- `GET /channels`：返回 enabled 渠道（id、name、kind、status）与 `channel_peers`（peerKey、peerKind、peerName、sessionId），不返回凭据
- `POST /channel/send`：body `{channel, peer, text, paths?: [string]}`；channel/peer 支持按 id/name/peerKey/peerName 解析，多候选拒绝；要求渠道 enabled、peer 已存在、运行中或可发送
- 文本用 `split_text` 拆分；`paths` 仅允许渠道工作区内文件（canonicalize + `starts_with`），最多 4 个，按图片/文件发送
- 生成 `~/.anvil/bin/anvil-channel.mjs`：`list`、`send '{"channel":"...","peer":"...","text":"..."}'`
- `session.rs` 的 `PANE_TOOLS` 增加 IM 渠道段落，告诉 Agent 怎么在会话里主动发钉钉消息（“结果发到钉钉 / 完成后通知我”）；更新现有 prompt 测试
- Anvil Channels 页 peer 对话框提供“推送测试”输入框调用 `channel_push` Tauri 命令（同一 `push` 实现）

### 9.4 定时任务投递到钉钉

沿用 `anvil-session::schedule` 和 `src-tauri/src/schedules.rs`：

- `schedules` 表增加 `channel_id TEXT NOT NULL DEFAULT ''`、`channel_peer_key TEXT NOT NULL DEFAULT ''`；`ensure_schema` 对已有库用 `ALTER TABLE` 补列
- `ScheduleRecord` / `ScheduleDraft` / SQL / bridge create 增加同名字段；`output_target = "im"` 时要求 channel_id + peer_key 合法
- `schedules::run_one` 拿到 `AppHandle`；turn 成功且 `output_target == "im"` 后调用同一 `channels::push::push_text`，把最终正文（可选本轮产物）发到指定渠道 peer；推送失败把 occurrence 标 failed 并写原因
- 前端 `NewScheduleDialog` 的“输出到”增加 `IM 渠道`，选择渠道和接收人（读取 `channels_overview` / `channel_peers`）；`SchedulesPage` 详情显示对应渠道/接收人；更新 schedule 测试与 i18n
- 保持 `output_target = library/inline/mail` 的现有行为不变（目前这些字段只是标签，im 是第一个真实投递分支）

## 10. 验证与限制

自动验证：

- `anvil-catalog`：descriptor/校验/脱敏/密文存储/peer/去重/sweep
- `src-tauri`：协议解析与 ACK、发送 payload、长文本拆分、队列/白名单/去重/错误回复（fake session/replier）、supervisor 状态迁移（fake driver/control）
- `host_contract`：命令/权限/capability 三处同步
- 前端：Channels 页 API/表单/状态/操作/peers/事件刷新；`tsc -b`、vitest、`vite build`

真实端到端验收（需要真实企业钉钉应用凭据；没有则记录 `BLOCKED`，不得用 mock 冒充通过）：

1. 假 AppSecret 启渠道 → UI 显示 `error` 且 `lastError` 含钉钉真实鉴权错误
2. 正确凭据 + 本人 staffId 白名单 → 钉钉单聊发消息 → Anvil 收到并回复；Anvil 历史出现 `钉钉 · ...` 会话
3. 同一钉钉单聊再发第二条 → 复用同一 Anvil session，上下文连续
4. 非白名单用户发消息 → 不跑 Agent（单聊有拒绝提示）
5. 群聊 @ 机器人：群在 `allowedGroupIds` 且发送者在 `allowedStaffIds` 才处理
6. 停用/删除渠道 → 停止长连接，不再回复
7. 长回答拆分、不截断；思考/工具调用不出现在钉钉
8. 二期：钉钉发图片/文件 → Anvil 工作区出现 `uploads/...` 且模型能引用；开启完全访问权限的 Agent 写出文件 → 钉钉收到图片/文件
9. 二期：`anvil-channel.mjs send` 主动推送到已有 peer；定时任务 `output_target=im` 到点后钉钉收到结果

已知限制（一/二期文档要写清）：

- Anvil 进程退出/电脑休眠时机器人离线；钉钉机器人无历史消息拉取接口，离线消息不会补跑
- 每 peer 队列是进程内内存队列；崩溃时未处理队列丢弃（已处理 `msgId` 去重持久化）
- 非流式：一条最终回复；不支持打字机编辑
- 钉钉组织可能有消息推送配额/频控，实际以组织后台为准
- 外部联系人无 `senderStaffId` 时不支持
- 入站文件二进制/Office 在只读渠道下不会自动解析成文本（模型只能看到路径说明）；需要 Office 解析或写入时用户显式开启完全访问权限，或回到 Anvil 桌面会话处理
- 互动卡片审批、飞书渠道仍不在本轮范围
