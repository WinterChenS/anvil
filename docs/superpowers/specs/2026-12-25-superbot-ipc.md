# 超级 Bot 宿主 IPC 与动作契约

2026-12-25 立项；2026-12-26 SUPERBOT-GATE 按已落地实现核对更新；2026-12-27 SUPERBOT-BROWSER-FIX 更新原生默认引擎、终态反馈与观察重试；2026-12-27 SUPERBOT-AGENT-EVENTS 补充宿主生命周期事件唤醒与实时委托会话 steer/stop。本文是宿主、前端与合约测试共同的契约说明，不再使用“草案默认 10 分钟”“命令未注册”“前端未写”等停工现场的过期描述。实现核对范围：`src-tauri/src/superbot/`、`src-tauri/src/lib.rs`、`src-tauri/src/desktop.rs`、`src-tauri/permissions/anvil.toml`、`src-tauri/capabilities/main.json`、`src-tauri/tests/host_contract.rs`、`frontend/src/pages/superbot/`。

- **命令已注册且只授信主窗口**：`superbot_snapshot`、`superbot_command`、`superbot_submit_credential` 在 `desktop.rs` 的 invoke handler 与 `lib.rs::APP_COMMANDS` 中登记；`permissions/anvil.toml` 只新增最小权限 `allow-superbot-snapshot`、`allow-superbot-command`、`allow-superbot-submit-credential`，`capabilities/main.json` 只把它们授给 `main` webview（浏览器子 webview 没有权限），`tests/host_contract.rs` 断言三处清单一致。
- **`anvil://superbot-changed` 只是失效信号**：宿主在配置、消息、任务、审批变化或工作取消后发出；UI 收到后重新调用 `superbot_snapshot()`，不从事件负载读取业务结果。读取失败必须可见，不把未知展示成空/0，也不静默重试写操作。
- **审批时限统一为 5 分钟**：CORE 的 `APPROVAL_TTL_MS` 与动作层的 `ACTION_TTL_MS` 都等于 5 分钟（`300000 ms`）。`actions::prepare` 按实际准备时刻生成 `expiresAt`（Unix ms）并保存宿主持有的一次性 prepared token；协调器优先使用 `prepared.expiresAt`，缺失时才退回“输入时间 + TTL”（测试用可控时钟）。批准只来自本机 UI 的 `decide`，模型、网页和子任务结果都不能提供或伪造批准。审批只在内存中，重启清空不重放。
- **默认启用但空闲无副作用**：新安装 `enabled=true`，但发送消息前不启动 Pi、不跑调度 tick（`proactive` 默认关闭）、不读会话账本、不创建 `<dataDir>/superbot/state.json`；显式停用后同样不启动任何工作；退出时只有真正取消/改变了任务才写存储。
- **前端已实现**：`/superbot` 是独立懒加载路由（`frontend/src/pages/superbot/`），只通过上述两条命令和失效事件工作；不硬编码 TTL，只用宿主 `expiresAt`。宿主发出 `anvil://browser-show` 时，页面在右侧打开宿主拥有的浏览器面板并上报 `browser_bounds`，专用隔离标签因此在同一右侧面板可见；排队/运行中的浏览器任务会锁定面板保持可见，等待接管的任务保持打开但用户可收起；离开页面、失焦、隐藏或卸载时发送 `visible:false` 归还控制并把面板矩形归零。
- **浏览器控制消息**：CORE 通过任务内 `mpsc::Receiver<Value>` 发送 `{type:'steer',text}`、`{type:'stop'}`、`{type:'handoff',reason?}`；接收端断开也按停止处理（并兼容 `{type:'visible',visible:false}` / `hidden` 等显式停止形状）。`stop` 或页面隐藏/离开会取消规划子进程并不再执行剩余计划；`host.check` 与 bridge 绑定校验失败时安全暂停/接管，不重放结果不确定的写入。
- **浏览器终态反馈主 Bot**：`finish_browser_task` 在 `completed`/`handoff`/`failed` 时把有界、脱敏的结构化终态结果写入 `queue_result` 并唤醒 worker（header/详情沿用同类子任务结果语义），用户主动 `stopped` 与已停止任务的迟到结果永不交付/不重复。handoff 保留净化后的 `credentialRequest` 附件，文本说明需要用户接管页面或填写凭证卡（不含凭证值/页面正文/secret）；failed 明确写浏览器任务失败与有界脱敏原因。主 Bot 系统提示与任务上下文说明显著标注：只有 `queued/running` 实时浏览器任务可 steer/stop，`handoff/completed/failed/stopped` 为终态，不得 steer/stop 或声称仍在运行；收到终态结果需向用户简述实际结果与下一步（handoff 说明接管/凭证卡，failed 说明原因与建议），除非用户明确要求或方案有实质变化不要重复派发同一任务。对终态任务的 steer/stop 返回清晰安全错误（单 `superbot:` 前缀，无重复前缀、无副作用）。
- **宿主生命周期事件唤醒主 Bot**：`command_decide` 在有效批准并成功投递执行任务后把一条有界、脱敏的 `【宿主事件】` 输入写入 `queue_result` 并唤醒 worker（拒绝同样写入事件但绝不执行；过期满/已停止/重放不产生事件）；`finish_action_task` 对执行器路径（`announce=true`）在成功或失败（`ok=false`/`status=failed`/`Err`）时更新任务并写入一条有界、脱敏的完成/失败事件，模型据此生成自然语言回复或下一步操作；宿主从不伪造 assistant 回复。同回合同步动作（`announce=false`）不唤醒模型并保留原失败系统行；用户已 `stopped` 的任务永不复活、不播报、迟到结果不交付；`announce=true` 的失败不再重复写原始 `superbot: 动作执行失败` 系统行。事件队列沿用 `queue_result` 上限 32（满时丢弃最旧）。
- **实时委托会话 steer/stop**：`Backend` 新增默认方法 `perform_with_progress`/`steer_session`/`abort_session`；动作执行器把 `delegate_to_bot`（新会话 id）与 `send_existing_session`（既有 sessionId）在阻塞运行前上报为进度，协调器记录任务 `sessionId`、保持 `running` 并持久化。`steer` 对 `queued/running` 的 action/subagent 任务且带 `sessionId` 时调用宿主 `SessionState::steer`（不新增审批，仍为该任务既有只读授权）：`Ok(true)` 成功，`Ok(false)` 返回“委托会话已结束”并提示可用 `send_existing_session` 引用该 sessionId，错误有界脱敏且单 `superbot:` 前缀；`awaiting_approval` 与终态任务返回清晰安全错误（不再出现“不是浏览器任务”死路）。`stop`（单个或全部）在释放锁后调用 `abort_session`，停用/退出同样 abort 活动委托会话；任务立即 stopped，迟到结果永不播报。
- **瞬态观察重试**：`browser/operator.rs` 的纯分类器只把页面未加载完成、snapshot 超时、页面到宿主通道沉默、导航中归为瞬态；`observe_with_pointer` 最多额外重试 2 次（间隔 600 ms，有界总等待），每次重试前重查 host-block；安全/丢失/隐藏/tab-gate/策略/凭证/过期引用错误立即 fail-closed handoff，不重试；失败后沿用既有 forced handoff 与主 Bot 终态反馈。Page guard/stale-ref/sensitive-action/清理语义不变。
- 从普通输入实测会话时间只保留粗粒度时间戳，不保存键盘字符；UI 只在 `enabled && proactive` 时发送 `{type:'activity'}`，且不含按键/文本内容。

---

## snapshot 形状

```ts
interface SuperbotSnapshot {
  enabled: boolean;          // 默认 true 但空闲；关闭时不启动 Pi、不轮询、不写存储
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
    sessionId?: string;      // 实时委托/动作任务驱动的 Bot 会话 id（宿主进度上报后持久化，上限 160；浏览器任务与旧数据无）
    anchorMessageId: string | null; // 创建该任务的当前回合 assistant 回复 id；该回合无回复或旧数据为 null
    createdAt: number;       // 创建时刻 Unix ms；旧数据为 0
    attachments?: (            // 仅由宿主真实动作结果/浏览器登录交接派生；上限 8，旧任务可无
      | { kind: 'schedule'; scheduleId: string; name: string; cron?: string; nextRunAt?: string; detail?: string; recurrence?: string }
      | { kind: 'html' | 'image' | 'file'; name: string; path: string; relative?: string; ext?: string; typeLabel: string; bytes?: number }
      | {
          kind: 'credential_request';
          requestId: string;          // 宿主持久化的稳定编号 `cred-<taskId>`
          site: string;               // 规范化 http/https 来源（origin）
          displaySite?: string;       // 界面显示的主机名（可带端口）
          title?: string;
          actionLabel?: string;
          fields: {                   // 1..=6 项；只含元数据，绝不含输入值
            key: string;              // 提交时 values 的键，唯一
            type: 'password' | 'account' | 'email' | 'username' | 'tel' | 'otp' | 'code' | 'text';
            label: string;
            placeholder?: string;
            required: boolean;
            secret: boolean;          // password 强制为 true；前端显示显示/隐藏切换
          }[];
          createdAt: number;          // Unix ms
          resolvedAt: number | null;  // 未保存为 null；保存后为宿主时刻
          savedAt?: number;           // 仅保存成功后由宿主写入
          savedFields?: string[];     // 仅保存成功的字段键，绝不含值
        }
    )[];
  }[];
  approvals: {
    id: string;
    title: string;
    preview: string;
    expiresAt: number;       // Unix ms，5 分钟
    anchorMessageId: string | null; // 当前回合 assistant 回复 id；无回复为 null（旧宿主快照缺字段时前端按旧布局回退到最后一条 assistant）
    createdAt: number;       // 创建时刻 Unix ms
  }[];
  approvalHistory: {        // 已决策/过期审批历史，最新在前；持久化于 state.json，上限 100
    id: string;             // 审批 id（去重键；同一 id 只记一条）
    taskId: string;
    anchorMessageId: string | null; // 决策卡挂载的 assistant 消息 id；旧记录可无
    title: string;
    preview: string;        // 宿主持久化前已脱敏并截断；绝不含 prepared/token/前置条件
    decision: 'approved' | 'rejected' | 'expired';
    decidedAt: number;      // Unix ms
  }[];
  pending: {                // 未决事项（结构化；选项可选，只是快捷入口）；持久化、有界（上限 50）
    id: string;             // 待决策 id（pending-…），choose_pending/clear_pending 的键
    title: string;
    background: string;     // 快照输出前已脱敏并截断
    options: string[];      // 最多 6 项；选项序号即 choose_pending.optionIndex；前端把缺失/空列表当作 []（未来卡片可无选项）
    next: string;
    at: number;             // Unix ms，最近一次记录时刻
    anchorMessageId: string | null; // 记录时的 assistant 消息 id；无回复时为 null（前端在锚点无回复时渲染无锚点合成气泡）
  }[];
  pendingHistory: {         // 已选择的待决策历史，最新在前；持久化，上限 100
    id: string;             // 待决策 id（去重键；同一 id 只记一条）
    title: string;
    background: string;     // 脱敏截断
    options: string[];      // 脱敏截断
    next: string;
    selectedIndex: number;  // 0 基选项序号
    selectedText: string;   // 所选选项文本（脱敏截断）
    anchorMessageId: string | null;
    at: number;             // Unix ms，选择时刻
  }[];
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

`tasks[].anchorMessageId`/`createdAt` 在浏览器或动作任务创建时由宿主捕获并持久化（旧任务为 null/0）；`approvals[].anchorMessageId`/`createdAt` 为宿主内存审批的锚点与创建时刻，`approvalHistory` 沿用既有 `anchorMessageId`/`decidedAt`。`messages`、`tasks` 有界（上限 200 / 100，保存与加载时裁剪最旧条目）；`tasks[].kind` 为 `browser`（专用浏览器子代理）、`action`（16 个既有应用动作）或 `subagent`（PI-SUBAGENT-08 受限通用子代理分派）；`tasks[].attachments` 只来自宿主真实动作结果或浏览器登录交接（每个任务最多 8 条，空数组不序列化），协调器在动作完成后写回并持久化：`create_schedule` 从真实返回的 `schedule` 对象生成 `kind:'schedule'` 卡（`scheduleId/name/cron/nextRunAt/detail(=timeZone)/recurrence` 仅在可用时给出）；`read_session` 在结果中返回由会话账本 `anvil_session::rail::artifact_files` 计算、再次 canonicalize 校验且限定在会话项目目录内、仍存在且非 scratch 的最近最多 8 个产物，映射为 `html`（`.html/.htm`）、`image`（png/jpg/jpeg/gif/webp/bmp/avif/svg）或 `file`，并带 `name/relative/ext/typeLabel/bytes`。协调器只接受已知 `kind`、绝对且不含 `..` 的真实路径；未知 kind、相对路径和失败动作都不会产生附件，也绝不接受模型文本里的路径。- **登录凭证交接卡**：浏览器专用子代理的观察在出现密码输入框且当前 URL 是可解析的 http/https 来源（拒绝 file/javascript/相对地址/userinfo/空主机）时，确定性地由观察到的输入框元数据构造 `credentialRequest`：password → `password`（secret），email/邮箱 → `email`，account/账号 → `account`，username/用户名 → `username`，手机/电话/tel → `phone`（type `tel`），验证码/otp/verification/2fa → `otp`，code/pin → `code`，其余有标签的普通文本框 → `text`；键去重、字段最多 6 个、标签/占位符净化截断，绝不读取或携带输入值；无可用标签时回退 `account + password`。runner 仅在登录接管的返回值中附带该 `credentialRequest`（其余接管原因不带）。协调器 `finish_browser_task` 重新校验并把 `requestId` 固定为 `cred-<taskId>`、`createdAt` 记为宿主观察时刻、`resolvedAt` 强制为 `null`，只保留已知字段的 `key/type/label/placeholder/required/secret`，丢弃额外键与任何传入值；未知 kind、非法站点/字段/类型、重复键、超 6 字段、空字段都 fail closed（不产生附件）。加载 `state.json` 时再次按所属任务重校验 `requestId` 并丢弃值字段，因此失败/损坏/伪造的附件不会被展示或持久化。
- **严格时间线锚点与时间戳**：主 Bot 每回合的 `anchorMessageId` 只取该回合刚追加的 assistant 回复（回复为空时为 null），绝不沿用更早回合的 assistant 消息；任务、待审批和待决策卡在创建/记录时保存该锚点与宿主时刻。前端只按宿主消息顺序、`at`/`createdAt`/`decidedAt` 与锚点构建一条统一时间线：新用户回复出现在已有卡片/任务之后，未决审批/待决策卡留在原 assistant 气泡，即使之后到达新的用户消息与 assistant 回复也不会移动；已决策卡留在原锚点，用户回显出现在真实决定/消息时刻；无锚点卡片按自身时刻插入合成气泡。旧快照缺字段时用确定性的时间/末尾回退，不崩溃也不依赖临时 React 状态。**待决策/确认卡永不阻塞输入框**：用户可忽略、自由文字回复或稍后点选；选项只是可选快捷入口，不要求匹配选项文字。主 Bot 提示词要求：当用户文字已在语义上回答/决定/取代某条未决事项时，用 `clear_pending` 引用【未决事项】里的真实 id 清除。前端不做关键词或选项文本匹配自动关闭卡片；`pending` 只由宿主通用操作（`choose_pending`/`clear_pending`/状态更新）改变，审批授权仍只来自受信 UI 的 `decide`，输入文字不能批准。
`approvals` 只在内存中，重启不重放，快照/决定时过期即移除。`approvalHistory` 有界（上限 100，裁剪最旧条目），由 `decide`（批准/拒绝/到期）和快照/定时过期清理写入并在该次变化时落盘；`decide` 重放或已被过期清理的审批不会产生重复历史。重启后待审批清空且不可重放，历史保留用于界面重建已选决策卡和批准记录标签页。`pending` 与 `pendingHistory` 都持久化并有界（上限 50 / 100，裁剪最旧条目）；`pending` 的内部内容去重键不进入快照，快照与历史中的文本在输出/保存前脱敏并截断。`pendingHistory` 由 `choose_pending` 写入，`id` 为待决策 id（同一 id 只记一条）；重启后待选与被选状态都可恢复，已选卡片按 history 重建、用户回显是宿主真实追加的 `user` 消息，不在前端伪造第二条。`capabilities` 来自 `actions::catalog()`，是只读能力清单，不含凭据；动作名不得包含通用 `shell`/`invoke`/脚本入口。`approvals[].expiresAt` 与 `messages[].at` 都是 Unix 毫秒，不可误用秒。动作 `prepare` 返回的 `token` 只保存在宿主内存和内部 prepared payload 中，模型输出和 UI 均不能自行构造批准标记。

## command 请求

```ts
type SuperbotCommand =
  | { type: 'configure'; enabled?: boolean; proactive?: boolean; idleMinutes?: number }
  | { type: 'send'; text: string }
  | { type: 'steer'; taskId: string; text: string }
  | { type: 'stop'; taskId?: string }       // 省略 taskId 停止超级 Bot 自己的全部活动任务
  | { type: 'handoff'; taskId: string }
  | { type: 'decide'; id: string; approve: boolean } // 仅本机 UI 可发
  | { type: 'choose_pending'; id: string; optionIndex: number } // 仅本机 UI 可发；0 基整数
  | { type: 'activity' }                    // 仅时间戳，不携带按键/文本内容
  | { type: 'visible'; visible: boolean };  // false 时立即停止浏览器任务
```

所有成功命令返回**最新的 snapshot 对象**（同 `superbot_snapshot()` 形状）。
- 未知 `type`、缺少/类型非法的已知字段返回 `Err(String)`；未知的额外字段按实现被忽略。
- `configure` 字段缺省保持原值；`idleMinutes` 必须是 1..=1440 的整数；任意 `configure` 会重置空闲计时。`enabled=false` 立即取消浏览器/动作任务、清空内存审批与排队输入，但保留消息、任务与未决事项记录。
- `send` 在 `enabled=false` 或队列已满（上限 32）时返回错误且不启动 Pi/不写状态；空文本（裁剪空白后）返回错误。
- `steer` 对 `queued/running` 的浏览器任务沿用原控制通道；对 `queued/running` 且带 `sessionId` 的 action/subagent 任务调用宿主委托会话 steer（`Ok(false)` 返回委托会话已结束并提示 `send_existing_session` 或重新发起，不产生副作用）；`handoff` 仍只接受运行中或排队的浏览器任务。不存在、`awaiting_approval`、无委托会话的非浏览器任务或已结束任务返回 `Err`（终态任务错误明确写出 `已结束（handoff|completed|failed|stopped）` 与不能补充要求/接管/停止，提示向用户说明当前结果，且不产生副作用）。`stop` 对任意活动任务生效（browser 活动态为 queued/running；action 与 subagent 另含 awaiting_approval），不存在的任务或已结束任务返回 `Err`；省略 `taskId` 停止全部活动任务。停止委托会话任务、`subagent` 任务、停用或应用退出都会在锁外调用对应取消/abort 路径（不交付迟到结果）。
- `decide` 一次性：审批在 `now >= expiresAt` 时返回过期错误、移除该审批并把等待确认的 action 任务标为 stopped，不执行任何副作用也不产生宿主事件；拒绝同样停止任务且无副作用，并向主 Bot 排入一条拒绝宿主事件由模型生成回复；批准后 action 任务变为 running 并只执行宿主保存的 prepared（执行任务入队成功后向主 Bot 排入批准宿主事件），`execute` 再次校验 token、动作名、公开参数、前置条件和 `approved=true`，拒绝或冲突都会消耗 token 并需要重新准备。
- `choose_pending` 只来自本机受信主窗口（没有模型路径）。`optionIndex` 必须是 0 基 JSON 整数且在 `pending[id].options` 范围内；未启用、队列已满、id 不存在/已被选择、序号非法或重放都返回 `Err` 且无任何副作用（不删事项、不写历史、不追加消息、不入队、不落盘、不发事件）。成功时原子地：移除该 pending → 追加一条有界 `pendingHistory`（脱敏）→ 追加真实 `role:'user'` 消息（所选选项文本）→ 经与 `send` 相同的 `queue_user` 路径入队一次真实用户回合 → 落盘并返回最新快照。已选事项不再参与主动跟进（从 `pending` 移除，并把其脱敏内容键记入 `followed` 去重）。
- `activity` 只在 `enabled && proactive` 时更新活动时间戳；不保存任何内容。
- `visible=true` 无副作用；`visible=false` 会向浏览器任务发 `stop` 并把活动浏览器任务记录为 stopped（保留消息/任务）。窗口隐藏/最小化/退出以及离开超级 Bot 页面同样释放浏览器控制。
- 重启时未完成任务标记 `failed`（detail 含 `interrupted by restart`），未完成审批清空，不自动重放；已有消息/任务/配置恢复。

## 登录凭证提交（`superbot_submit_credential`，仅本机受信主窗口）

```ts
// invokeHost('superbot_submit_credential', { request: { requestId, site, values, save } })
interface SuperbotCredentialSubmission {
  requestId: string;                 // 必须是当前 state 中未解决的 `cred-<taskId>`
  site: string;                      // 必须与请求附件中的 site 完全一致
  values: Record<string, string>;    // 键集合必须与请求 fields 完全一致
  save: boolean;                     // 未勾选保存时传 false，宿主 fail closed 拒绝
}
interface SuperbotCredentialResult { // 成功返回值只有这些，不含任何输入值
  ok: true;
  requestId: string;
  site: string;
  savedFields: string[];             // 实际写入的字段键
  savedAt: number;                   // Unix ms
}
```

- **校验与边界**：提交必须是仅含 `requestId/site/values/save` 的 JSON 对象；`save` 必须为 `true`（`false` 返回 `未勾选保存到安全凭证存储，未写入任何凭据`）；`requestId` 必须对应当前未解决的任务凭证附件且站点完全一致；`values` 键集合与请求字段完全一致（未知键/缺键/非字符串都拒绝），必填字段非空，可选字段可为空且空值不写入密文载荷；单字段最多 4096 字符、总值最多 16384 字符，拒绝 NUL、无效字段名与超过上限的载荷；未知顶层字段拒绝。所有错误只包含字段键/标签等元数据，绝不回显任何提交值。
- **一次性与无副作用失败**：请求不存在、已解决（重放）、站点不匹配、字段非法、`save=false` 或加密/写库失败都返回 `Err`，不调用凭证存储、不修改附件状态、不落盘、不发事件；成功后在同一协调器锁内把附件标记 `resolvedAt`/`savedAt`/`savedFields`（仅键）并持久化，随后再次提交同一 `requestId` 一律拒绝。重启后已解决状态保留，重放仍拒绝。
- **加密存储**：宿主把 `{site, requestId, savedAt, fields:{key:value}}` 序列化为 JSON，经现有 `anvil_catalog::secrets::protect(<catalog 目录>)` 加密后调用 `anvil_catalog::Store::store_credential("superbot-login:<site>", ciphertext, nowRFC3339)` 写入现有 catalog 凭证表；不新增表、不引入依赖。`state.json`、快照、返回值、日志和错误里都不含明文或密文；测试校验 `catalog.sqlite` 字节中无明文、`unprotect` 往返一致。
- **无模型路径**：该命令只授给 `main` webview（`allow-superbot-submit-credential`），浏览器子 webview 与其他窗口没有权限；主 Bot/子代理/网页不能调用，提交值不会进入任何模型提示、对话消息或任务附件。前端只在本机模态框中收集输入，提交失败在模态框内联显示并保留表单，复选框未勾选时禁用提交并明确提示不会写入或自动填充。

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

最多 8 个 operation；`action` 的 `name` 必须在能力清单内、`args` 必须是对象且由 `actions::prepare` 严格校验（拒绝未知键如 `approved`/权限覆盖）；`requiresApproval` 由 `actions::prepare` 决定，缺省按 true 处理。模型不能提交 `approved`/`decide`/token/任意 execute；网页步骤只能通过 `browser` 操作派给专用子代理；浏览器终态 `completed`/`handoff`/`failed` 结果也经同一有界队列（上限 32）回到主 Bot 并唤醒自动回复，用户消息优先。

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
- **原生执行默认启用（2026-12-27 SUPERBOT-BROWSER-FIX 更新）**：`native_execution_enabled()==true`；`runtime-mode.json` 缺失时默认运行时在 `native_platform_supported()`（macOS arm64）为 `native`，其他平台为 `legacy`；显式 persisted `legacy` 与损坏/未知/错误 schema 开关 fail-closed 到 `legacy`。生产 `dispatch_subagent`/`browser-operator` 仍逐次校验平台、switch、policy 预检、lifecycle gate 与 `autoResume:false`；不支持平台或显式 legacy 在 `prepare` 阶段失败关闭并返回诚实原因，不生成审批卡或启动进程；已验证平台默认 `native` 且 policy/lifecycle 通过时正常进入批准/执行路径。测试通过隔离的 gate-open seam（临时 native 策略 + staged bundled Pi）验证真实同步/异步分派；平台/策略/开关失败路径仍 fail-closed。

## 已知实现限制（不声称完成）

- `superbot/state.json` 的 200 条消息上限会裁剪最旧条目，尚无独立长期归档/分页；若要长期保留策略需单独设计。
- 浏览器专用子代理依赖主窗口内 `/superbot` 页面在收到 `anvil://browser-show` 后打开右侧面板并上报矩形；`AppHost::prepare` 等待面板挂载有 3 秒上限，超时则取消任务并向 UI 显示失败。真实桌面/WebView2、真实 Pi 模型与真实连接器/渠道账号仍需真机验收（见 `docs/evidence/superbot-gate/decision.md`）。
- Linux 的嵌入式原生浏览器面板本来就不可用（既有平台限制），专用浏览器子代理会 fail-closed。
- 原生执行默认仅在已验证平台（macOS arm64）启用；Windows/Linux/macOS x64 仍由平台门禁 fail-closed 并保持 legacy fallback。真实桌面与真实模型复验（含浏览器修复后 handoff/failed 反馈与瞬态重试）留待后续任务（见 `docs/evidence/superbot-full-flow/browser-fix.md`）；`dispatch_subagent` 仅支持只读角色，`worker`、fork、worktree、外部 CLI、workflow 脚本和 `extensionBindings` 保持禁用。
