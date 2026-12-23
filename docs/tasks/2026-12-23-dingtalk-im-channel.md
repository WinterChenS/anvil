# 2026-12-23 Anvil 钉钉 IM 渠道任务记录

状态约定：TODO / DOING / REVIEW / PASS / FAIL / BLOCKED。PASS 只由实际执行证据支持，真实端到端验收缺凭据或权限时记为 BLOCKED，不用 mock 或静态界面冒充。

## Task 状态

| Task | ID | 范围 | 状态 | 证据 / 说明 |
|------|----|------|------|-------------|
| 01 | [DINGTALK-IM-01] | 渠道目录类型与 SQLite 存储 | PASS | commit `aabcb74`；catalog 单元测试覆盖 descriptor/校验/脱敏/密文/peer/去重/sweep |
| 02 | [DINGTALK-IM-02] | 钉钉协议解析、ACK 帧与长文本拆分 | PASS | commit `2223a14`；协议解析与 split 自动测试 |
| 03 | [DINGTALK-IM-03] | 钉钉 HTTP API（token/发送/Stream 注册） | PASS | commit `ed8fff1`；API 自动测试 |
| 04 | [DINGTALK-IM-04] | 渠道会话桥接、串行队列与引擎 | PASS | commits `c54e709`、`32b287d`；桥接/队列/去重/错误回复自动测试 |
| 05 | [DINGTALK-IM-05] | 钉钉 Stream WebSocket 客户端 | PASS | commit `654d9e7`；重连、ACK、协议自动测试 |
| 06 | [DINGTALK-IM-06] | 渠道监督运行时与状态流转 | PASS | commit `86a49db`；supervisor 状态迁移自动测试 |
| 07 | [DINGTALK-IM-07] | Tauri 渠道命令、权限与宿主契约 | PASS | commit `278207d`；host_contract 校验命令/权限/capability |
| 08 | [DINGTALK-IM-08] | 前端「渠道」页面、路由与 i18n | PASS | commit `24c6b97`；前端 channels/shell/i18n 测试 |
| 09 | [DINGTALK-IM-09] | 一期真实端到端验收与文档 | BLOCKED | 缺真实企业钉钉应用凭据及测试账号，真实钉钉收发未验收；自动测试已通过 |
| 10 | [DINGTALK-IM-10] | 二期媒体 API 与文件安全落盘 | PASS | commit `c091718`；下载/上传/文件安全落盘自动测试 |
| 11 | [DINGTALK-IM-11] | 二期入站媒体与出站产物接入 | PASS | commit `f8252e9`；入站媒体/出站产物自动测试 |
| 12 | [DINGTALK-IM-12] | 主动推送、loopback CLI 与 Agent 提示 | PASS | commit `f6ab3eb`；push/bridge/session/host_contract 及前端 channels 测试 |
| 13 | [DINGTALK-IM-13] | 定时任务投递到钉钉渠道 | PASS | 自动实现与测试通过；真实钉钉/agent-desktop 验收 BLOCKED（见下）。schedule schema 补列、`output_target=im` 投递、bridge `channel`/`recipient` 解析、前端 IM 渠道/接收人选择与详情、i18n |
| 16 | [DINGTALK-IM-16] | 渠道权限默认跟随绑定 Agent 权限 | PASS | 自动测试与隔离实例 agent-desktop 真机编辑通过；渠道新增 `inherit` 默认项，显式 `readonly`/`full` 保留覆盖 |
| 17 | [DINGTALK-IM-17] | 钉钉 IM 入站媒体解析与诊断日志 | PASS | commit `9d3542e`；richText 内嵌图片、`content` JSON 字符串、数字 `conversationType`、嵌套媒体字段及诊断日志；自动测试与隔离实例重启通过 |
| 18 | [DINGTALK-IM-18] | 带附件 follow-up 优先 steering | PASS | 自动测试通过；媒体 follow-up 在独立线程下载/保存附件后携带 `ContextRef` steering 当前运行 turn，失败回退串行队列；隔离实例重启运行 |
| 19 | [DINGTALK-IM-19] | steering 附件上下文在会话与前端保留显示 | PASS | 自动测试通过；`SessionAdapter::steer_turn` 携带 resolved context，`user_steer` 事件与 steered 用户消息 meta 保留 `context`，前端在单条 steer note 内显示附件 chips；隔离实例重启运行 |

## Task 13 自动验证记录

实现内容：

- `crates/anvil-session/src/schedule.rs`：`schedules` 表新增 `channel_id` / `channel_peer_key`；`ensure_schema` 用 `PRAGMA table_info` 检查后对旧库 `ALTER TABLE` 补列；`ScheduleRecord` / `ScheduleDraft` / `COLUMNS` / `read_record` / `save` 全链路补齐；`output_target=im` 要求渠道与 peer 非空，其余 target 行为不变；覆盖 roundtrip、旧库迁移、缺 peer 报错测试。
- `src-tauri/src/schedules.rs`：`run_one(&AppHandle, &SessionState, &ScheduleRecord)`；turn 成功后 `output_target` 忽略大小写等于 `im` 时调用 `crates::channels::push::push_text(app, channel_id, channel_peer_key, final_text, &[])`；最终文本取 `SendReport.message`，为空时使用完成提示 fallback；推送失败将 occurrence 标为 `failed` 且 reason 含推送错误；其他 target 不触发推送。bridge `create_from_bridge` 在 `output=im` 时复用 `resolve_channel` / `resolve_peer` 解析 `channel` / `recipient`。
- 前端：`ScheduleRecord` / `ScheduleDraft` 增加 `channelId` / `channelPeerKey`（可选默认空）；`NewScheduleDialog` 输出选项增加 `im`，选择后通过 `channels_overview` 加载 enabled 渠道、`channel_peers` 加载接收人，required 校验并提交 `outputTarget: 'im'`、`channelId`、`channelPeerKey`；sample 模式不调用 host；`SchedulesPage` 详情显示 IM 渠道名与接收人显示名/键；i18n 中英文与 `CATALOGUE.md` 成对补齐。
- 测试：`cargo test --locked -p anvil-session schedule`（18 passed，exit 0）、`cargo test --locked -p anvil -- schedules`（6 passed，exit 0）、`cargo check --locked -p anvil`（exit 0）、`cargo test --locked --workspace`（833 passed / 0 failed / 11 ignored，exit 0）；前端 `tsc -b`（exit 0）、schedules/channels/shell/i18n vitest（15 files / 107 tests passed，exit 0）、全量 vitest `--maxWorkers=4`（108 files / 962 tests passed，exit 0）、`vite build`（exit 0）。

## 真实端到端验收（BLOCKED）

以下真实钉钉 / 桌面验收当前 **BLOCKED**，未伪造 PASS：

- 缺真实企业内部应用凭据：`AppKey` / `AppSecret` / `RobotCode` 及测试账号 `senderStaffId`（企业内部应用机器人、测试群）。因此一期 1–8 步真实钉钉收发、白名单拒绝、群聊、长文本拆分，以及二期 9（真实 `anvil-channel.mjs send`、定时任务到点后钉钉收到结果、入站媒体落盘、Agent 出站产物）均无法执行。
- 前端 `agent-desktop` 真实桌面自测在 macOS 本机被系统权限阻塞：`permissions` 返回 `accessibility: denied`、`screen_recording: denied`；`status` 同样为 denied；`list-windows` 返回 host reply lost（`INTERNAL`）；`snapshot --app Anvil` 返回 `PERM_DENIED: Accessibility permission not granted`。未修改用户真实配置/登录，未启动或操作真实渠道，未使用外部浏览器。
- 解除阻塞所需操作：在 System Settings > Privacy & Security 为运行 agent-desktop 的终端/宿主授予 Accessibility 与 Screen Recording 权限，并提供隔离的 Anvil 配置和真实钉钉测试应用凭据后，再按 Task 09 / Task 13 验收步骤在真实桌面验证 `/schedules` 的 IM 输出选择、`/channels` 推送测试及到点钉钉消息。


## Task 16 记录（[DINGTALK-IM-16]）

**问题**：用户在 Agent 设置里把默认 Agent「阿梅」权限设为 `full`（isolated catalog：`agents.permission=full`，工具含 `read/write/edit/bash/grep/find/ls/subagent`），但钉钉渠道里的机器人回答自己只有 `read/grep/find/ls` 四个只读工具。

**根因**：

- 渠道有独立的 `permission` 配置，创建渠道时 descriptor 选项第一项是 `readonly`，空值 normalize 也写成 `readonly`。
- `ChannelEngine::handle_message` 把 `self.channel.permission()` 直接传给每轮 `SessionState::send(..., Some(permission), ...)`，覆盖了绑定 Agent 自身的 `permission` 设置；因此 Agent 页面看起来是 `full`，渠道运行时却默认按 `readonly` 收窄工具白名单。

**修复**：

- `crates/anvil-catalog/src/channel.rs`：`ChannelRecord::permission()` 将空/未知/`inherit` 归一为 `inherit`，保留显式 `readonly`/`full`；`permission` descriptor 选项顺序改为 `inherit`（跟随 Agent 权限）/`readonly`（只读）/`full`（完全访问），空值 normalize 为 `inherit`，validate 仅接受三者（空值由 normalize 补齐默认）。
- `src-tauri/src/channels/engine.rs`：`ChannelSessions` 新增 `permission(&self, channel)`（默认返回 `channel.permission()`）；`handle_message` 改为通过 `self.sessions.permission(&self.channel)` 获取本轮权限后传给 `run_turn`，不再直接透传渠道配置。
- `src-tauri/src/channels/bridge.rs`：`ChannelSessionBridge::permission` 对显式 `readonly`/`full` 直接返回；`inherit` 时从 `CatalogState` 的 agent 行读取 `agent.permission`（`readonly|medium|high|full`），缺失/空/未知/找不到 Agent 一律安全回退 `readonly`。新增纯函数 `resolve_permission(channel_permission, agent_permission)` 与单元测试。
- 前端 `ChannelsPage.tsx` 与 i18n：`inherit` 显示「跟随 Agent 权限」，`readonly` 显示「只读」，`full` 保留「完全访问」与 danger 警告；hint 说明默认跟随绑定 Agent、显式只读/完全访问会覆盖 Agent。中英文 `catalogue.ts` 与 `CATALOGUE.md` 同步。
- 测试：catalog 默认权限期望更新为 `inherit` 并覆盖显式 `readonly`/`full`；engine 新增 `inherit` 由 sessions 解析为 Agent 有效权限（fake 返回 `full`）与显式权限透传测试；bridge 新增 `resolve_permission` 继承/覆盖/回退测试；前端 channels 测试覆盖新建默认 `inherit`、编辑回显与保存 payload、选项文案与 full 警告。

**自动验证**：

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil-catalog`（exit 0；macOS 本机需用环境变量覆盖 `.cargo/config.toml` 的 Windows `D:/anvil-target`，否则 cargo 的 `DYLD_FALLBACK_LIBRARY_PATH` 解析失败）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil -- channels::engine channels::bridge channels::commands`（exit 0；30 passed）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo check --locked -p anvil`（exit 0）
- `frontend`：`./node_modules/.bin/tsc -b`（exit 0）、`./node_modules/.bin/vitest run src/pages/channels/__tests__/channels.test.tsx src/i18n/__tests__/catalogue.test.ts`（exit 0；2 files / 22 tests passed）、`./node_modules/.bin/vite build`（exit 0）
- 重建 debug 二进制：`CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo build --locked -p anvil`（exit 0）

**隔离实例真机验证**：

- 实例根目录 `.tmp/anvil-dingtalk-e2e`，数据 `data/`、webview `webview/`、Pi stage 布局与 `ANVIL_INITIAL_URL=/channels` 保持不变；更新 `stage/target/debug/anvil` 后重启隔离实例，并恢复 `~/.anvil/bridge.json` / `browser.json` 为真实用户端口 53066（未打印 secret/ticket）。
- 使用 `agent-desktop`（权限 granted）打开 `/channels`，编辑 `my-agent 钉钉机器人`，渠道权限从旧配置改为「跟随 Agent 权限」并保存；保存后渠道卡片状态保持「运行中」，重新打开编辑对话框确认权限值为「跟随 Agent 权限」（持久化成功）。
- 截图：`.tmp/anvil-dingtalk-e2e/channel-inherit-permission.png`（编辑对话框显示跟随 Agent 权限）；辅助截图 `.tmp/anvil-dingtalk-e2e/channel-inherit-permission-running.png`。
- 新实例：pid `71766`，窗口 `w-26201`（Anvil，1180x820，focused），状态 running。


## Task 17 记录（[DINGTALK-IM-17]）

**问题**：用户钉钉单聊发送图片/文件时 Anvil 未收到媒体消息（`channel_events` 无对应行，日志无 error），文字消息正常。

**修复与防御性解析**（`src-tauri/src/channels/dingtalk/protocol.rs`）：

- 保留并整理 richText 内嵌图片提取：`richText` 数组中的 `picture`/`file`/`video` 项提取为 `InboundMedia`，纯图片 richText 也作为媒体消息进入附件链路。
- `content` 为 JSON 字符串时先 `serde_json::from_str`，解析为对象则按对象处理；顶层与嵌套字段共用解析路径。
- `conversationType` 兼容字符串 `"1"`/`"2"` 与数字 `1`/`2`，其他值继续拒绝。
- `picture`/`file`/`video` 的 `downloadCode`、`pictureDownloadCode`、`fileName` 保持顶层优先、`content` 嵌套兼容；白名单、自身消息过滤与 `peer_key`（direct=`senderStaffId` / group=`conversationId`）保持不变。

**诊断日志**（`src-tauri/src/channels/engine.rs`、`src-tauri/src/channels/bridge.rs`）：

- `dispatch_payload` 解析返回 `None` 时打印 channel id、`msgId` 是否存在（不打印值）、`msgtype`、`conversationType`、顶层 keys、`content` 类型及结构 keys（`content` 为 JSON 字符串时含解析后的 keys）；不打印文本内容、下载码或凭据。
- 媒体消息解析成功时打印 channel id、msgId、媒体数量和类型列表。
- 会话建立、附件下载/保存/大小校验失败、媒体轮次失败均打印 channel id、msgId、媒体类型和错误；下载码/路由仍脱敏。
- 用户重发图片/文件后查看 `.tmp/anvil-dingtalk-e2e/anvil.log`：出现 `dropped unparsed robot payload` 表示 parser 丢弃（看其结构摘要）；出现 `inbound media msg ... kinds=[...]` 后接 `attachments failed` 或 `media kind=...: 下载/保存...` 表示解析成功但下载/保存失败；无下载错误且出现入站媒体行则说明进入附件上下文与 agent 轮次。

**自动验证**：

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil channels::`（exit 0；82 passed / 0 failed）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo check --locked -p anvil`（exit 0）
- 协议新增覆盖：richText 图文/仅图片、JSON 字符串 content（picture/file/video/richText 及嵌套 payload）、数字 conversationType 1/2；engine 新增 richText 图片与字符串 content+数字 conversationType 走 attachments 集成测试。

**隔离实例**：

- 重建 debug 二进制：`CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo build --locked -p anvil`（exit 0），更新 `.tmp/anvil-dingtalk-e2e/stage/target/debug/anvil`。
- 重启 isolated 实例：pid `83113`（`.tmp/anvil-dingtalk-e2e/pid`），窗口 `w-26763`（Anvil，1180x820，visible）；渠道 `ch_1798023623243_0` 状态 `running`，`last_connected_at=2026-12-23T12:34:33Z`；stdout/stderr 追加到 `.tmp/anvil-dingtalk-e2e/anvil.log`。
- 已恢复 `~/.anvil/bridge.json` / `browser.json` 为真实用户实例端口 `53066`。
- `agent-desktop status` 显示 accessibility/screen_recording 均 granted；`list-windows` 确认 isolated 窗口 `w-26763`（pid 83113）；`list-apps` 确认 isolated Anvil 进程。当前系统无活动显示器（`list-displays` 返回空），`snapshot` 对该 WKWebView 窗口返回 `ACTION_NOT_SUPPORTED`（`accessible:false`），`screenshot` 返回 `CoreGraphics returned no active displays`，未取得新截图（非代码问题，需活动桌面会话后重试）。


## Task 18 记录（[DINGTALK-IM-18]）

**问题**：同一 peer 已有运行中的 turn 时，带图片/文件的 follow-up 没有 steering 到当前 turn，而是等整轮结束后作为新的 turn 运行，导致用户追加的文件/图片消息延迟处理。

**根因**：`ChannelEngine::dispatch_payload` 只对纯文本 follow-up 调用 `ChannelSessions::steer`；带附件的 follow-up 被刻意绕过 steer 直接进入 per-peer 串行队列。同时 `ChannelSessions::steer` 签名没有 `context`，桥接层无法把下载保存的附件 `ContextRef` 交给正在运行的 pi turn。

**修复**：

- `ChannelSessions::steer` 扩展为 `fn steer(&self, session_id: &str, text: &str, context: &[ContextRef]) -> Result<bool, String>`（默认 `Ok(false)`）；`ChannelSessionBridge::steer` 原样传递 `context` 调用 `SessionState::steer(session_id, text, context)`。
- `ChannelEngine`：纯文本 active follow-up 继续同步 `sessions.steer(session_id, text, &[])`；带附件 follow-up 在独立线程中调用 `sessions.attachments(&channel, &inbound)` 下载并保存附件，再 `sessions.steer(session_id, text, &refs)`（空文本使用 `请查看附件`，有 caption 保留原文本）。`Ok(true)` 不入队、不创建第二个 turn、不单独回复；`Ok(false)` 或 attachments/steer 失败（含线程创建失败）安全回退原 per-peer 串行队列并记录日志，消息不丢。`dispatch_payload` 不等待附件下载，保持非阻塞。
- 抽取 `try_steer_follow_up` / `steer_now` / `run_media_steer` / `follow_up_text` / `thread_key` helper；白名单、`msgId` 去重、peer 队列、不同 peer 并发行为保持不变。
- `engine.rs` 测试 fake 适配新签名并记录 steer 的 `ContextRef`；新增媒体 follow-up steering 成功（含非阻塞 dispatch、refs 传递、空文本默认文案、richText caption）、attachments 失败回退、steer false 回退、steer Err 回退、不同 peer 不误 steer 等测试。

**自动验证**：

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil -- channels::engine channels::bridge`（exit 0；36 passed / 0 failed）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil channels::`（exit 0；88 passed / 0 failed）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo check --locked -p anvil`（exit 0）

**隔离实例**：

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo build --locked -p anvil`（exit 0），更新 `.tmp/anvil-dingtalk-e2e/stage/target/debug/anvil`。
- 重启 isolated 实例：pid `98145`（写入 `.tmp/anvil-dingtalk-e2e/pid`），窗口 `w-27047`（Anvil，snapshot bounds 1180x820，complete=true，页面显示「渠道 / my-agent 钉钉机器人 / 运行中」）；日志追加到 `.tmp/anvil-dingtalk-e2e/anvil.log`；渠道 `ch_1798023623243_0` 状态 `running`，`last_connected_at=2026-12-23T13:33:15Z`。
- `~/.anvil/bridge.json` 与 `browser.json` 已恢复为真实用户端口 `53066`；截图 `.tmp/anvil-dingtalk-e2e/screenshot-task18.png`，快照 `.tmp/anvil-dingtalk-e2e/snapshot-task18.json`。


## Task 19 记录（[DINGTALK-IM-19]）

**问题**：钉钉带附件同一 peer follow-up steering 已注入当前 turn，Agent 也读到了附件，但 Anvil 会话的 steering 行只显示纯文字（如「请查看附件」），不显示附件 chip/文件信息。

**根因**：`Steers::steer` 用 `context::plan` 解析了 `ContextRef` 并传给 adapter，但只把折叠后的 prompt/display 文本和图片路径传入；`Feed::Steer(String)`/`UserSteer` 事件 payload 只有 `{"text":...}`，service 写 steered 用户消息时 meta 只有 `{"steer":true}`，前端 `TurnPart steer` 也只有 `text`，`chat-steer-note` 只渲染文本。

**修复**：

- `crates/anvil-session/src/adapter.rs`：`SessionAdapter::steer_turn` 增加 `context: &[ResolvedRef]` 参数（默认实现仍回退 `steer`），明确把解析后的上下文元数据交给 adapter 供 ledger 记录。
- `crates/anvil-session/src/service.rs`：`Steers::steer` 将 `prepared` 的 `resolved` 收集为 `Vec<ResolvedRef>` 传给 `steer_turn`，runtime 实际收到的 `folded` prompt 与 `images` 不变；sink 处理 `UserSteer` 时保留 `text`，非空 `context` 原样写入事件 payload，并将 steered 用户消息 meta 写成 `{"steer":true,"context":[...]}`，纯文本 steer 仍保持旧 `{"steer":true}` 形状。
- `crates/anvil-session/src/adapters/pi.rs`：`Feed::Steer { text, context }`；`PiAdapter::steer_turn` 接收 resolved context 并随 feed 发送；`steer_event()` 生成 `UserSteer` payload 为 `{"text":display}`，有非空 context 时追加 `context` 数组（形状与普通用户消息 meta.context 相同）；`message_command("steer", ...)` 实际传给 pi 的文本/图片内容保持不变。
- 前端 `frontend/src/chat/useChatSession.ts`：`TurnPart steer` 增加可选 `context?: ResolvedRef[]`，`buildTurnParts` 从 `user_steer` 事件 payload 解析 `context`（过滤无效项，兼容旧事件无 context），历史 ledger 与实时事件走同一路径。
- 前端 `frontend/src/pages/chat/ChatPage.tsx` / `chat.css`：`chat-steer-note` 内按需渲染 `<ContextChips meta={{ context: part.context }} />`，仅在 notes 内显示附件 chips；隐藏的 steered 用户消息过滤逻辑保持不变，steer 只渲染一次；补 chips 在 note 内的 semantic token 间距/布局。

**新增/更新测试**：

- Rust `service.rs`：`a_steer_carries_its_files_and_images_into_the_running_turn` 断言 adapter 收到 resolved context；新增 `a_steered_user_message_and_event_keep_the_resolved_context` 覆盖带 context 的 `UserSteer` 事件 payload、steered 用户消息 meta 以及纯文本 steer 的旧形状兼容。
- Rust `pi.rs`：新增 `a_steer_feed_event_carries_its_context_metadata` 覆盖带 context 的 `Feed::Steer` → `UserSteer` payload 与纯文本无 `context` 字段。
- 前端新增 `frontend/src/chat/__tests__/steerContext.test.tsx`：`buildTurnParts` 解析/兼容事件；完整 `AppRoutes` 历史 ledger 路径渲染单条 `chat-steer-note` 内 `chat-context-chips` 与 `spec.txt`，隐藏的 steered user row 不重复显示；无 context 时不渲染 chips。
- `frontend/src/pages/chat/__tests__/turnActivity.test.ts` fixture 类型保持兼容，无需变更。

**自动验证**：

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil-session`（exit 0；lib 260 passed / 0 failed，contract 19 passed，live suites 按既有约定 ignored）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil -- channels::`（exit 0；88 passed / 0 failed）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo check --locked -p anvil`（exit 0；仅既有 warnings）
- `frontend`：`./node_modules/.bin/tsc -b`（exit 0）、`./node_modules/.bin/vitest run src/chat src/pages/chat src/pages/channels`（exit 0；51 files / 491 tests passed）、`./node_modules/.bin/vite build`（exit 0）

**隔离实例**：

- 重建 debug 二进制：`CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo build --locked -p anvil`（exit 0），复制到 `.tmp/anvil-dingtalk-e2e/stage/target/debug/anvil`（sha256 `5e6edfc48059355ffa0a1aa8abdc3be013bd5a0d3dda31aabb71f17dc4260164`）。
- 重启隔离实例：pid `9871`（写入 `.tmp/anvil-dingtalk-e2e/pid`），保留 `data/`、`webview/`、渠道配置与 Pi stage 布局，日志追加到 `.tmp/anvil-dingtalk-e2e/anvil.log`；已恢复 `~/.anvil/bridge.json` 与 `~/.anvil/browser.json` 为真实用户端口 `53066`。
- `agent-desktop status` 权限 granted；`list-windows` 确认 `w-27163`（Anvil，pid 9871，1180x820，focused，visible，accessible）；`snapshot --window-id w-27163` 与 `screenshot` 成功，保存 `.tmp/anvil-dingtalk-e2e/snapshot-task19.json`、`.tmp/anvil-dingtalk-e2e/screenshot-task19.png`；日志确认渠道 `ch_1798023623243_0` 状态 `running`，`last_connected_at=2026-12-23T13:55:12Z`。
- 未执行真实钉钉消息复测，等待用户发送带附件 follow-up 后验证会话 steering note 中显示附件 chip；真实端到端凭据限制仍按 Task 09/13 BLOCKED 记录。


## Task 20 记录（[DINGTALK-IM-20]）

**目标**：让现有 `DINGTALK_DOC` 连接器复用已启用钉钉机器人渠道（`DINGTALK_BOT`）的企业应用凭据与最近直聊用户身份，并修复与真实钉钉文档 API 不兼容的读写解析。

**实现**：

- `crates/anvil-catalog/src/connector.rs`：`DINGTALK_DOC` 的 `appKey`、`appSecret`、`operatorId` 改为非必填并更新 hint（留空复用已启用的钉钉机器人渠道凭据 / 自动取该渠道最近直聊用户）；保留 `maxBlocks` 默认 300 与 `allowWrite`；工具增加 `dingtalk_list_workspaces`、`dingtalk_get_doc_by_url`，保留 `dingtalk_search_docs`、`dingtalk_read_doc`；能力保持只读 `read/search`；同步 catalog 测试。
- `src-tauri/src/connectors/mod.rs`：在 `connector_probe` 与 `call_tool` 前解析 `DINGTALK_DOC` 有效配置——`row.config` 留空的 `appKey`/`appSecret` 从已启用 `DINGTALK_BOT` channel（store 已解密配置）补齐；`operatorId` 留空时取该渠道 `channel_peers` 最近活跃 direct peer 的 `peer_key`（staffId）；手动填写值优先；不记录/返回 secret。
- `src-tauri/src/connectors/dingtalk.rs`：
  - 保留 v1 accessToken 缓存；新增 oapi gettoken + `/topapi/v2/user/get` 的 staffId→unionId 换算，按 `(appKey, raw)` 缓存 6 小时，失败回退 raw；所有文档接口的 `operatorId` 使用解析后的 unionId；错误信息脱敏（不包含 AppSecret/accessToken）。
  - probe 使用 unionId 调 `mineWorkspaces`，兼容 `workspace`/`workspaces`/`result` 计数；缺少操作人/换算权限时给出明确提示。
  - search 修复真实响应 `docs[].workspaceBO/nodeBO`（兼容旧扁平字段），docKey 优先 `nodeBO.nodeId`/`docKey`/`dentryUuid`，返回 name/workspaceId/url/updatedAt；keyword 为空直接给出清晰错误。
  - read_doc 支持 docKey 或钉钉链接（`/nodes/`、`/docs/`、`/i/` 等提取）；请求 blocks 带 `startIndex=0&endIndex=limit`；解析 `result.data`/`data`/`blocks`；按参考 `DingTalkDocMarkdown` 宽容转换标题/列表/待办/引用/代码/分割线/图片/段落，递归 `content`/`text`/`textRun.content`/`richText` 且跳过 children 重复；空/权限/格式错误返回可读说明并提示 blocks 对「我的文档」等既有文档的平台限制。
  - list_workspaces 仅调用 `mineWorkspaces`（不依赖缺权限的 `/v1.0/doc/workspaces`），返回 `workspaces[{workspaceId,name,url,type,role}]/count/text`。
  - get_doc_by_url 调 `/v2.0/wiki/nodes/queryByUrl` 解析节点（兼容 `result`/`nodeBO`/`node`），找到 docKey/nodeId 后复用 read_doc，失败时返回明确限制说明与可重试提示。
  - 新增本地 fixture/纯函数测试：嵌套搜索解析、块 Markdown 转换、unionId 解析/缓存/回退（注入 fake fetcher，不访问外网）、workspace 解析、ID 提取、错误脱敏、渠道配置回退与手动优先。

**已证实的真实 API 兼容点（依据任务前实测，本任务未直接调用生产钉钉修改文档）**：

- 文档 OpenAPI 的 `operatorId` 需要 unionId；机器人渠道 peer_key 是 staffId，需经 oapi `gettoken` + `/topapi/v2/user/get` 的 `result.unionid` 换算。
- `GET /v2.0/wiki/mineWorkspaces?operatorId=<unionId>` 可用作探测与列知识库。
- `GET /v1.0/doc/docs?operatorId=<unionId>&keyword=...` 返回 `docs[].workspaceBO/nodeBO` 嵌套结构（`nodeBO.nodeId/name/docType/url/lastEditTime`）。
- `GET /v1.0/doc/suites/documents/{id}/blocks` 需要 `startIndex`/`endIndex`，返回 `result.data` 数组；既有「我的文档」等非 API 创建文档可能受权限/参数限制。
- `/v1.0/doc/workspaces` 与 `recentEditDocs` 当前应用缺 `Document.Workspace.Read` 返回 403，list_workspaces 不依赖它们。

**遗留限制**：仍为只读（未实现写工具）；blocks 对 API 创建的文档可用，对既有「我的文档」/表格等可能读不到正文，错误已人话化；真实隔离实例配置重启与真实只读接口验证由协调者后续执行（未触碰当前 `.tmp/anvil-dingtalk-e2e` 运行实例 pid 9871）。

**自动验证**：

- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil-catalog`（exit 0）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo test --locked -p anvil -- connectors::dingtalk connectors::`（exit 0；30 passed，其余 target 过滤后 0）
- `CARGO_TARGET_DIR=/Volumes/work/anvil-target cargo check --locked -p anvil`（exit 0）
