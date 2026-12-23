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
