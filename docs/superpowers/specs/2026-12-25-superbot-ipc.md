# 超级 Bot 宿主 IPC 与动作契约

2026-12-25 立项；2026-12-26 SUPERBOT-GATE 按已落地实现核对更新。本文是宿主、前端与合约测试共同的契约说明，不再使用“草案默认 10 分钟”“命令未注册”“前端未写”等停工现场的过期描述。实现核对范围：`src-tauri/src/superbot/`、`src-tauri/src/lib.rs`、`src-tauri/src/desktop.rs`、`src-tauri/permissions/anvil.toml`、`src-tauri/capabilities/main.json`、`src-tauri/tests/host_contract.rs`、`frontend/src/pages/superbot/`。

- **命令已注册且只授信主窗口**：`superbot_snapshot`、`superbot_command` 在 `desktop.rs` 的 invoke handler 与 `lib.rs::APP_COMMANDS` 中登记；`permissions/anvil.toml` 只新增最小权限 `allow-superbot-snapshot`、`allow-superbot-command`，`capabilities/main.json` 只把它们授给 `main` webview（浏览器子 webview 没有权限），`tests/host_contract.rs` 断言三处清单一致。
- **`anvil://superbot-changed` 只是失效信号**：宿主在配置、消息、任务、审批变化或工作取消后发出；UI 收到后重新调用 `superbot_snapshot()`，不从事件负载读取业务结果。读取失败必须可见，不把未知展示成空/0，也不静默重试写操作。
- **审批时限统一为 5 分钟**：CORE 的 `APPROVAL_TTL_MS` 与动作层的 `ACTION_TTL_MS` 都等于 5 分钟（`300000 ms`）。`actions::prepare` 按实际准备时刻生成 `expiresAt`（Unix ms）并保存宿主持有的一次性 prepared token；协调器优先使用 `prepared.expiresAt`，缺失时才退回“输入时间 + TTL”（测试用可控时钟）。批准只来自本机 UI 的 `decide`，模型、网页和子任务结果都不能提供或伪造批准。审批只在内存中，重启清空不重放。
- **默认关闭无副作用**：未启用时不启动 Pi、不跑调度 tick、不读会话账本、不创建 `<dataDir>/superbot/state.json`；退出时只有真正取消/改变了任务才写存储。
- **前端已实现**：`/superbot` 是独立懒加载路由（`frontend/src/pages/superbot/`），只通过上述两条命令和失效事件工作；不硬编码 TTL，只用宿主 `expiresAt`。宿主发出 `anvil://browser-show` 时，页面在右侧打开宿主拥有的浏览器面板并上报 `browser_bounds`，专用隔离标签因此在同一右侧面板可见；排队/运行中的浏览器任务会锁定面板保持可见，等待接管的任务保持打开但用户可收起；离开页面、失焦、隐藏或卸载时发送 `visible:false` 归还控制并把面板矩形归零。
- **浏览器控制消息**：CORE 通过任务内 `mpsc::Receiver<Value>` 发送 `{type:'steer',text}`、`{type:'stop'}`、`{type:'handoff',reason?}`；接收端断开也按停止处理（并兼容 `{type:'visible',visible:false}` / `hidden` 等显式停止形状）。`stop` 或页面隐藏/离开会取消规划子进程并不再执行剩余计划；`host.check` 与 bridge 绑定校验失败时安全暂停/接管，不重放结果不确定的写入。
- 从普通输入实测会话时间只保留粗粒度时间戳，不保存键盘字符；UI 只在 `enabled && proactive` 时发送 `{type:'activity'}`，且不含按键/文本内容。

---

## snapshot 形状

```ts
interface SuperbotSnapshot {
  enabled: boolean;          // 默认 false；关闭时不启动 Pi、不轮询、不写存储
  proactive: boolean;        // 主动跟进独立开关，默认 false
  idleMinutes: number;       // 默认 60，范围 1..=1440
  busy: boolean;             // 主 Bot 推理中、有排队/运行中任务或审批执行中
  messages: { id: string; role: 'user' | 'assistant' | 'followup' | 'system'; text: string; at: number }[]; // at=Unix ms
  tasks: {
    id: string;
    kind: 'browser' | 'action' | 'subagent';
    title: string;
    status: 'queued' | 'running' | 'awaiting_approval' | 'completed' | 'failed' | 'stopped' | 'handoff';
    detail: string;          // 含 'interrupted by restart' 表示上次运行在重启时中断
    plan?: string[];
    step?: number;
    tabId?: string;
    runId?: string;          // subagent：宿主绑定的 native run id（启动后）
  }[];
  approvals: { id: string; title: string; preview: string; expiresAt: number }[]; // expiresAt=Unix ms，5 分钟
  capabilities: {
    version: 1;
    scope: 'superbot_main_actions';
    actions: {
      name: string;
      description: string;
      category: string;
      permission: 'readonly' | 'approval';
      requiresApproval: boolean;
      parameters: Record<string, unknown>;
    }[];
    capabilities: {
      id: string;            // chat/bots/browser/workbench/history/memory/library/connectors/schedules/channels/meetings/skills/mcp/models/subagents/settings
      title: string;
      access: 'read' | 'confirm' | 'guide'; // 可读 / 需确认 / 仅能引导用户操作；未接入动作不列在 actions
      actions: string[];
      note: string;
    }[];
  };
}
```

`messages`、`tasks` 有界（上限 200 / 100，保存与加载时裁剪最旧条目）；`tasks[].kind` 为 `browser`（专用浏览器子代理）、`action`（16 个既有应用动作）或 `subagent`（PI-SUBAGENT-08 受限通用子代理分派）；`approvals` 只在内存中，重启不重放，快照/决定时过期即移除。`capabilities` 来自 `actions::catalog()`，是只读能力清单，不含凭据；动作名不得包含通用 `shell`/`invoke`/脚本入口。`approvals[].expiresAt` 与 `messages[].at` 都是 Unix 毫秒，不可误用秒。动作 `prepare` 返回的 `token` 只保存在宿主内存和内部 prepared payload 中，模型输出和 UI 均不能自行构造批准标记。

## command 请求

```ts
type SuperbotCommand =
  | { type: 'configure'; enabled?: boolean; proactive?: boolean; idleMinutes?: number }
  | { type: 'send'; text: string }
  | { type: 'steer'; taskId: string; text: string }
  | { type: 'stop'; taskId?: string }       // 省略 taskId 停止超级 Bot 自己的全部活动任务
  | { type: 'handoff'; taskId: string }
  | { type: 'decide'; id: string; approve: boolean } // 仅本机 UI 可发
  | { type: 'activity' }                    // 仅时间戳，不携带按键/文本内容
  | { type: 'visible'; visible: boolean };  // false 时立即停止浏览器任务
```

所有成功命令返回**最新的 snapshot 对象**（同 `superbot_snapshot()` 形状）。
- 未知 `type`、缺少/类型非法的已知字段返回 `Err(String)`；未知的额外字段按实现被忽略。
- `configure` 字段缺省保持原值；`idleMinutes` 必须是 1..=1440 的整数；任意 `configure` 会重置空闲计时。`enabled=false` 立即取消浏览器/动作任务、清空内存审批与排队输入，但保留消息、任务与未决事项记录。
- `send` 在 `enabled=false` 或队列已满（上限 32）时返回错误且不启动 Pi/不写状态；空文本（裁剪空白后）返回错误。
- `steer`/`handoff` 只接受运行中或排队的浏览器任务；对不存在、非浏览器或已结束任务返回 `Err`。`stop` 对任意活动任务生效（browser 活动态为 queued/running；action 与 subagent 另含 awaiting_approval），不存在的任务或已结束任务返回 `Err`；省略 `taskId` 停止全部活动任务。停止 `subagent` 会通过宿主取消路径终止已校验归属的 dispatcher/runner 并标记 binding cancelled（不交付迟到结果）；停用或应用退出同样取消活动子代理。
- `decide` 一次性：审批在 `now >= expiresAt` 时返回过期错误、移除该审批并把等待确认的 action 任务标为 stopped，不执行任何副作用；拒绝同样停止任务且无副作用；批准后 action 任务变为 running 并只执行宿主保存的 prepared，`execute` 再次校验 token、动作名、公开参数、前置条件和 `approved=true`，拒绝或冲突都会消耗 token 并需要重新准备。
- `activity` 只在 `enabled && proactive` 时更新活动时间戳；不保存任何内容。
- `visible=true` 无副作用；`visible=false` 会向浏览器任务发 `stop` 并把活动浏览器任务记录为 stopped（保留消息/任务）。窗口隐藏/最小化/退出以及离开超级 Bot 页面同样释放浏览器控制。
- 重启时未完成任务标记 `failed`（detail 含 `interrupted by restart`），未完成审批清空，不自动重放；已有消息/任务/配置恢复。

## 主 Bot 结构化输出（宿主校验，模型只能提交操作请求）

主 Bot 的本机 Pi 子进程（`superbot/pi.rs`）只使用结构化 JSON 输出；隔离参数固定关闭扩展、MCP、默认工具、项目指令与会话记录，并限制输出字节和 120 秒超时。宿主逐项校验，单个无效 operation 会被忽略并记一条 system 消息，不影响其余有效项：

```json
{
  "reply": "给用户的简短回复（可为空）",
  "operations": [
    { "op": "action", "name": "动作名", "args": {} },
    { "op": "browser", "title": "任务标题", "goal": "浏览器目标" },
    { "op": "steer", "taskId": "task-…", "text": "补充要求" },
    { "op": "stop", "taskId": "task-…" },
    { "op": "pending", "title": "待决策标题", "background": "背景", "options": ["选项"], "next": "下一步" },
    { "op": "clear_pending", "id": "pending-…" }
  ]
}
```

最多 8 个 operation；`action` 的 `name` 必须在能力清单内、`args` 必须是对象且由 `actions::prepare` 严格校验（拒绝未知键如 `approved`/权限覆盖）；`requiresApproval` 由 `actions::prepare` 决定，缺省按 true 处理。模型不能提交 `approved`/`decide`/token/任意 execute；网页步骤只能通过 `browser` 操作派给专用子代理。子任务结果经有界队列（上限 32）回到同一主 Bot，用户消息优先于子任务结果。

## 主动跟进

仅在 `enabled && proactive` 时，由宿主单一调度线程（应用运行期间每约 30 秒检查一次，退出不运行）执行 `tick`：
- 使用本地时间；偏移来自 `ANVIL_UTC_OFFSET`（缺省 +480 分钟，与现有连接器约定一致），本机时间 22:00–08:00 免打扰。
- 空闲至少 `idleMinutes`（默认 60）；普通会话存在运行中（账本最近 200 条查询）或有排队/运行中的超级 Bot 任务、推理中或审批执行中时保持安静。
- 存在未决事项（`pending`）且该事项尚未跟进过；同一未决事项按“标题 + 背景”归一化内容键跨重启仅提醒一次（`followed` 持久化）；每天（本地日期）最多一次。
- 只生成并落地一条 `role:'followup'` 消息（含背景、选项、下一步），不触发新的模型运行、不发外部消息、不做业务写入。
- 新输入/活动重置空闲计时；时间回退只采纳新时间、不补发积压提醒；无待决事项、暂停或关闭时保持安静。

## 受限通用子代理分派（PI-SUBAGENT-08 新增）

- `dispatch_subagent` 动作（`permission: approval`，需本机 UI 一次性确认，TTL 仍为 5 分钟）只分派只读通用子代理：`mode` 必须显式 `sync|async`（无默认），`agent` 为 `scout`（默认）或 `reviewer`（`worker`/写权限/fork/worktree/外部 CLI 不开放），`model` 必须是宿主目录中精确 `provider/id`（拒绝 `inherit`、裸 id、歧义/不可用模型和带 thinking 后缀），`thinking` 必须显式且受模型支持，`brief` 为唯一传入的 fresh 简报（≤4000 字符，绑定 SHA-256 摘要），`label`（≤80）与 `timeoutMs`（1000–1800000，缺省 600000）可选。
- 主 Bot 的 Pi 进程保持无工具隔离（`--no-tools -ne --no-mcp --no-session` 等）；宿主为一次分派启动独立的 Anvil 内置 Pi 1.11.0 + pi-subagents 0.91.0 dispatcher，使用硬化 native policy、每次分派生成的精确请求策略扩展、`--tools subagent` 与隔离 HOME/agent/temp/workspace；不暴露 Anvil 浏览器/shell/连接器/bridge/worker 工具或凭据，`extensionBindings` 在 schema、策略扩展和 native disabledFeatures 中均被拒绝/禁用。分派策略在子进程启动前强制精确角色/模式/模型/思考/label/timeout 与简报摘要；模型偏离调用被拒绝且不产生子进程。
- 同一 Super Bot 时间线只允许一个活动（queued/running/awaiting_approval）子代理任务。同步结果经有界结果队列回到主 Bot（用户输入始终优先）；异步启动后由宿主 observer 以既有一次性 delivery ledger 只认领一次 `host_wake`，结果同样进入同一队列，不自动重试/重放、不调用 Pi `resume`；重启未完成任务标记 `interrupted by restart` 不重跑。结果文本/证据不含简报正文、子任务输出或思考文本（测试断言）。
- **原生执行门禁当前关闭**（`native_execution_enabled()==false`，默认运行时开关 `legacy`）：生产 `dispatch_subagent` 在 `prepare` 阶段即失败关闭并返回诚实原因，不会生成审批卡或启动进程；`actions::catalog()` 仍如实列出动作并在说明/能力行标注门禁关闭时失败。测试通过隔离的 gate-open seam（临时 native 策略 + staged bundled Pi）验证真实同步/异步分派；门禁与默认开关未被本任务翻转。

## 已知实现限制（不声称完成）

- `superbot/state.json` 的 200 条消息上限会裁剪最旧条目，尚无独立长期归档/分页；若要长期保留策略需单独设计。
- 浏览器专用子代理依赖主窗口内 `/superbot` 页面在收到 `anvil://browser-show` 后打开右侧面板并上报矩形；`AppHost::prepare` 等待面板挂载有 3 秒上限，超时则取消任务并向 UI 显示失败。真实桌面/WebView2、真实 Pi 模型与真实连接器/渠道账号仍需真机验收（见 `docs/evidence/superbot-gate/decision.md`）。
- Linux 的嵌入式原生浏览器面板本来就不可用（既有平台限制），专用浏览器子代理会 fail-closed。
- PI-SUBAGENT-08 通用子代理生产路径仍受原生执行门禁阻塞（macOS 真实桌面验收、Windows/Linux 真机与用户翻转决定未完成）；`dispatch_subagent` 仅支持只读角色，`worker`、fork、worktree、外部 CLI、workflow 脚本和 `extensionBindings` 保持禁用。真实隔离桌面与真实模型/凭据验收仍 BLOCKED（见 `docs/evidence/pi-subagent-08/decision.md`）。
