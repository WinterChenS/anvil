# 超级 Bot 宿主 IPC 与动作草案

2026-12-25 停工交接。基于 CORE 的 `.tmp/superbot-contract.md` 和暂停时源码整理，尚未进行编译、类型生成、端到端契约或桌面权限验证。接口不是已提供能力，可随评审调整，但修改后须同步宿主、前端与合约测试。

**注意：草案写审批默认 10 分钟，现实现 ACTION_TTL_MS 为 5 分钟。必须核对实际 TTL 与测试断言，只保留一个。** 审批原型里的 unix ms 与 expiresAt 单位一致，不可误用秒。动作 prepare 返回实际 prepared token，不得把草案示例当作模型可以自行生成的批准标记。模型只选择动作、操作和自己的任务 ID，批准由 UI 发出。前端改动未写，任何 event 名称、导航或命令名都要以主分支真实 Tauri 注册表为准。

- `superbot_snapshot` 和 `superbot_command` 尚未注册到停止现场的主分支。已落地的方法签名与命令边界须按源码重新核对。
- `anvil://superbot-changed` 只是失效信号，不能作为业务结果来源。读取请求遇到失败必须可见，不把未知展示为 0 或静默重试写操作。
- 浏览器 command 的 control 队列是任务内补充；stop 或隐藏必须取消子进程且不再执行剩余计划。改变文档或标签的中间窗口见浏览器增强计划。
- 从普通输入实测会话时间只保留粗粒度时间戳，不保存键盘字符；该项目前无 UI 实现验证。

---

## snapshot 形状

```ts
interface SuperbotSnapshot {
  enabled: boolean;          // 默认 false；关闭时不启动 Pi、不轮询、不写存储
  proactive: boolean;        // 主动跟进独立开关，默认 false
  idleMinutes: number;       // 默认 60，范围 1..=1440
  busy: boolean;             // 主 Bot 推理中、有排队/运行中任务或待处理审批执行中
  messages: { id: string; role: 'user' | 'assistant' | 'followup' | 'system'; text: string; at: number }[]; // at=Unix ms
  tasks: {
    id: string;
    kind: 'browser' | 'action';
    title: string;
    status: string;          // queued | running | completed | failed | stopped | handoff
    detail: string;
    plan?: string[];
    step?: number;
    tabId?: string;
  }[];
  approvals: { id: string; title: string; preview: string; expiresAt: number }[]; // expiresAt=Unix ms
  capabilities: Value;       // 宿主能力清单（来自 actions::catalog()，只读）
}
```

`messages`、`tasks` 有界（默认上限 200 / 100，保存时裁剪）；`approvals` 只在内存中，重启不重放，过期即移除；`expiresAt` 默认 10 分钟（600000 ms）。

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

所有命令成功时返回**最新的 snapshot 对象**（同 `superbot_snapshot()` 形状）。
未知 `type`、缺失/非法字段、对已结束/不存在的任务 `steer`/`stop`/`handoff`、过期或已处理审批的 `decide` 都返回 `Err(String)`。
`send` 在 `enabled=false` 时返回错误（不启动 Pi、不写状态）。
`configure` 字段缺省保持原值；`idleMinutes` 必须是 1..=1440 的整数；类型不对返回错误。
`decide` 一次性：通过/拒绝后 id 立即失效，重复调用返回错误且无副作用；过期返回错误且不执行；拒绝无副作用。
审批执行仅来自宿主保存的 `prepared`，模型输出与网页/子任务结果都不能提供授权。
`activity` 只在 `enabled && proactive` 时更新时间戳；不保存任何内容。
`visible=false`、`configure enabled=false`、窗口隐藏/退出都会向浏览器任务发 `stop` 并保留记录（不删除消息/任务）。
重启时未完成任务标记 `failed`（detail 含 `interrupted by restart`），未完成审批清空，不自动重放。

## 主 Bot 结构化输出（宿主校验，模型只能提交操作请求）

主 Bot 的本机 Pi 子进程只使用结构化 JSON 输出，宿主解析并校验：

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

最多 8 个 operation；`requiresApproval` 由 `actions::prepare` 决定，缺省视为需要审批；模型不能提交 `approved`/`decide`/任意 execute。
子任务结果经有界队列回到同一主 Bot，用户消息优先于子任务结果。

## 主动跟进

仅在 `enabled && proactive` 时，由宿主单一调度线程（应用运行期间，退出不运行）检查：
本机时间 22:00–08:00 免打扰；空闲至少 `idleMinutes`（默认 60）；无普通对话运行、无超级 Bot 任务/推理、无审批执行；
存在未决事项；同一未决事项（按标题/背景内容键）跨重启仅提醒一次；每天最多一次。
生成并落地为一条 `role:'followup'` 消息（含背景、选项、下一步），不触发新的模型运行、不发外部消息、不做业务写入。
新输入/活动重置空闲计时；时间回退不补发积压提醒；无待决事项、暂停或关闭时保持安静。
