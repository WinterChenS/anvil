# Subagent official sync/async + Windows/UI hardening plan (2027-01-01)

## 背景与当前基线
- 当前工作树：`修复`（基于 `94bcd55`，已有未提交改动）。
- 已完成：Pi 1.11/schema 2 严格要求、官方 `pi-subagents` native 路径、Windows native 进程监督、移除自研 `background_worker` 安装、native roster/旧提示改写、输入框上方计数与轮询同步、native 模式隐藏旧扩展提示。
- 本计划目标：把仍然存在的问题分组交给 implementation subagent 修复，由 coordinator 复核；最后构建隔离桌面 app，由验收 subagent 通过 `agent-desktop` 在真实桌面跑验收，输出测试报告和证据截图。

## Task 1 — Windows browser/operator 兼容与测试修复
负责人：Rust implementation subagent

范围：
- `src-tauri/src/superbot/browser/operator_server.rs`：Windows 缺失 OS 熵源，不能只在 Unix 打开 `/dev/urandom`；实现 Windows 安全随机源（不新增网络/运行时依赖；可用 Windows API 封装或已有依赖能力），保留 fail-closed 语义和长度/校验。
- `src-tauri/src/superbot/browser/operator_tests.rs`：把依赖 Unix `/tmp/...` 的路径测试改成跨平台临时路径/平台可用绝对路径；不得削弱安全断言。
- `src-tauri/src/superbot/attachment_tests.rs`（必要时 `superbot/store.rs`）：修复 Windows 下 `/tmp` 绝对路径/规范化断言导致的失败；不得放宽路径边界。
- `src-tauri/src/connectors/mod.rs`：调查并修复 `http_connector_bounds_oversize_responses_and_timeouts` 在 Windows 上超时被误报连接失败/测试不稳定问题；必须保留超时/大小限制安全断言。
- 验证：在 D 盘临时 worktree 或本工作树可行时跑对应 focused tests；不得触碰真实用户 `.anvil`。

## Task 2 — 官方 subagent 结果归一化修复
负责人：Rust implementation subagent

范围：
- `crates/anvil-session/src/subagents.rs`：
  - 移植/实现结果归一化修复：成功结果文本中出现 `timeout`/`stopped` 等词不得被误判为超时/停止；只有显式错误/状态/标志才能推出失败/超时/中断；
  - `stderr` 仅作诊断，不得单独把成功结果变成失败；
  - 保留/新增针对同步/异步 pi-subagents 结果与旧 legacy 形状的单元测试，确保错误、超时、停止、成功四态正确。
- 可参考同仓库另一 worktree 中已存在的同类修复思路，但只改上述文件与必要测试；不得改事件协议。

## Task 3 — 前端 native 状态与旧后台任务清理
负责人：前端 implementation subagent

范围：
- `frontend/src/catalog/CatalogPanels.tsx`（及必要测试）：native 模式下设置页不应提示安装/更新旧的 Pi `examples/extensions/subagent` 示例；显示官方 bundled `pi-subagents` 已启用。保留 legacy 模式原有安装/更新行为。
- `frontend/src/pages/chat/ChatPage.tsx` / `frontend/src/pages/chat/SubAgents.tsx`（及必要测试）：
  - 验证 native 模式隐藏旧扩展 notice 的条件和测试；
  - 旧 `background_worker` 只是兼容显示，不再新增轮询开销/默认文案误导；保持 `subagentNative.test.tsx`、`subagent.test.tsx` 通过；
  - 不改变现有“行只显示任务、模型、状态”的精简约定。
- 验证：`D:\Program Files\nodejs\node.exe` 运行 focused vitest；`tsc -b --pretty false` 尽量验证。

## Task 4 — Pi 1.11 运行时 staging 与隔离构建（协调者/worker）
- 用 `anvil-devtools bundle-pi --target=win-x64` 生成 schema 2 / Pi 1.11.0 / pi-subagents 0.91.0 / Node 24.16.0 暂存树到 D 盘。
- 校验 manifest 与 `--check-only`。
- 构建包含本工作树全部改动的隔离 app（D 盘 target，必要时使用 ASCII 路径临时 worktree/build），提供可执行路径与启动参数。

## Task 5 — 真实桌面验收 + 证据（验收 subagent，通过 agent-desktop）
- 使用隔离 data dir / 隔离 Pi agent dir / D 盘临时 workspace；不得触碰真实 `C:\Users\Administrator\.anvil` 登录与历史。
- 启动隔离 app，若模型配置可用则复制/构造隔离测试模型配置（不泄露/提交凭证）。
- 通过 `agent-desktop`：
  1. 打开普通对话，验证输入框上方无旧 subagent 安装提示，发送消息能正常得到对话回复；
  2. 验证官方 `subagent` 同步与异步：至少验证输入框上方显示/计数/状态变化、同步等待结果、异步后台完成后自动唤醒/完成状态与右侧/面板内容；
  3. 验证失败路径/停止或至少完成态，不编造结果；
  4. 截图保存到 `D:\anvil-evidence\subagent-official-20270101\`。
- 产出 Markdown 测试报告：环境、命令、实际退出码、截图路径、通过/失败/未验证项、限制。

## Task 6 — 复核与收尾
- 独立 reviewer 复核 diff（spec + code quality + 安全边界）；coordinator 修复阻塞项并重跑 focused/full 可行测试。
- 最终报告给出 PASS/FAIL/BLOCKED/NOT_RUN、命令、证据路径。

## 全局约束
- Windows 写入/构建/证据在 D 盘；测试使用隔离目录，不碰真实用户配置/登录。
- 不提交/推送 git，不改版本号/依赖（除非明确批准），不删测试/不削弱断言。
- 官方 `pi-subagents` 同步/异步必须保持为唯一新 subagent 路径；Pi 必须 1.11.0。
