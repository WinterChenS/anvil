# MEMORY-SILENT-01 — 读取/保存记忆静默执行（无确认卡）

## 用户要求与结论
用户反馈：“是否保存读取记忆都是不需要用户确认的，直接静默执行就好了。”
本任务把 legacy `save_memory` 从“需本机 UI 批准”的审批动作改为**静默自动保存**；`search_memory`（legacy action）与 `memory.search`（tool Read）保持静默只读、无需确认/审批卡。安全边界与提示词中的显式请求、凭据脱敏、既有注入开关、参数 fail-closed、只写 `scope=user` 等规则保持不变。

- 结论：**PASS**（Rust 后端/提示词/测试/隔离 host 级验证；真实桌面与真模型主观行为未在本任务执行，见限制）。

## 行为变化（前后对比）

| 路径 | 修改前 | 修改后 |
|---|---|---|
| `save_memory` schema | `permission: "approval"`, `requires_approval: true`，description 含“需本机 UI 批准” | `permission: "automatic"`, `requires_approval: false`，description 明确“静默保存（自动保存，不生成确认卡）”，仍限定用户明确要求、不存凭据、不得自动推断 |
| `save_memory` preview | `保存长期记忆（需确认）：...` | `保存长期记忆（自动保存）：...`，仍脱敏、截断，仍绑定 `textDigest/textChars/kind/pinned` 等 preconditions |
| coordinator `apply_action` 路径 | 因 `requiresApproval=true` 创建 `awaiting_approval` 任务与 `确认动作：save_memory` 审批卡，需用户点击“批准执行” | 走既有 `requiresApproval=false` 同步分支：同一回合直接 `prepare → perform → execute_save_memory` 写入 memory；**不创建 `approvals` 卡、不写 `approvalHistory`、无 `awaiting_approval` 任务、不排额外宿主事件/不触发第二轮模型** |
| `search_memory` action | `permission: "readonly"`, `requires_approval: false`（已有） | 保持只读静默；preview 无确认文案；继续遵守 `inject` 开关、`enabled`、用户 scope、5 条/PROMPT_BUDGET 与脱敏 |
| `memory.search` tool | `ToolRisk::Read`（自动允许，已有） | 保持只读自动允许；`work_tools.rs` 更新过时“approval-gated save_memory”注释；不产生审批卡/确认 |
| capability catalogue | `memory.access="confirm"`，note 含“经本机 UI 确认” | `memory.access="execute"`，note 说明读写均静默自动执行、不需要确认或确认卡、仅用户明确要求时保存且不得保存凭据 |
| system prompt (`pi.rs`) | `save_memory`/`search_memory` 仅说明显式请求与禁存凭据；通用句写“需要写/敏感动作时…生成审批请求” | 明确“`save_memory` 与读取记忆无需审批，会静默执行”“用户明确要求记住时直接请求 `save_memory` 静默保存：不生成确认卡，不要要求用户再确认，也不要在 reply 里反问是否保存”“`search_memory` 与 `memory.search` 静默检索…无需用户确认”；保留显式请求/禁存凭据/注入开关规则；其他需审批动作（`write_connector`/`create_schedule`/`dispatch_subagent` 等）文案不变 |

## 安全边界保留
- 只有当前用户明确要求“记住……”时才由模型请求 `save_memory`；闲聊、猜测、网页、历史、子任务或记忆内容本身不能触发保存。显式请求是提示词约束（与修改前一致，宿主不读取自然语言意图）。
- 明显凭据仍被拒绝或脱敏：`prepare_save_memory` 继续经 `redact_text` 处理 `token=...`、`Authorization: Bearer ...`、`password=...` 等，写入文本与结果/预览均无明文凭据；提示词保留“不得把密码、令牌、密钥、验证码或其他凭据保存为记忆”。
- 参数仍 fail-closed：未知键（含伪造 `approved:true`）、空/超长文本、非法 `kind`/`pinned` 类型均在 `prepare` 拒绝；`execute` 仍校验一次性 token、绑定 preconditions、过期与重放拒绝（错误文案改为 `prepare again`）。
- 只写 `scope="user"`、`agent_id="superbot"`、`source="agent"`；现有 `add_memory`/normalize/kind/pinned/去重边界未改；`save_memory` 不受 `inject=false` 影响，关闭注入时检索/上下文仍返回空。
- 其他动作的 `readonly`/`approval` 语义与审批流程未改；`boundary_tests` 与 catalogue 测试同时断言 `approval` 动作仍 `requiresApproval=true`。

## 修改文件
- `src-tauri/src/superbot/actions/schema.rs` — `save_memory` 权限/描述、memory capability `access:"execute"` 与 note、`ActionDef.permission` 注释（新增 `automatic`）。
- `src-tauri/src/superbot/actions/host.rs` — 静默 preview、绑定错误文案、模块注释。
- `src-tauri/src/superbot/actions.rs` — `prepare`/`execute` 注释区分 approval-gated writes 与 automatic actions。
- `src-tauri/src/superbot/pi.rs` — 系统提示词静默保存/检索规则，其他审批规则保留。
- `src-tauri/src/superbot/work_tools.rs` — `memory_context` 过时 `approval-gated save_memory` 注释更新。
- `src-tauri/src/superbot/actions/service_tests.rs` — 更新 save_memory 静默/脱敏/过期/重放测试；catalogue 权限/能力矩阵测试；新增 host `Superbot` + legacy operations 同回合静默保存/无审批卡/无额外模型轮次/search_memory 与 memory.search 检索/闲聊不存/脱敏验证。
- `src-tauri/src/superbot/boundary_tests.rs` — 新增 `automatic` 权限校验及 memory 静默能力断言。
- `src-tauri/src/superbot/prompt_tests.rs` — 更新/新增静默记忆提示词断言（保留显式请求/凭据/其他审批规则）。
- `src-tauri/src/superbot/real_model_tests.rs` — 更新 ignored 真实模型测试 `real_save_memory_intent_executes_silently_without_approval`（原 `real_save_memory_intent_records_approval_without_write`）与合成 backend/preview 镜像为静默执行、无审批卡；保留 ignored 覆盖，不接触真实记忆库。
- `docs/evidence/superbot-ui/memory-silent.md` — 本证据。

## 测试与验证
所有测试均在隔离临时目录（`src-tauri/../.tmp/test/...`）和 fake/scripted backend/reasoner 下运行，无真实 GUI、真实 app、站点、凭证、会议、麦克风或网络安装。

1. Focused actions/service tests（含新增 host 测试）：
   - 命令：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-memory RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline -p anvil --lib superbot::actions::service_tests`
   - 结果：`test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 924 filtered out`（含 `save_memory_prepare_is_silent_and_redacts_secrets`、`superbot_saves_memory_silently_in_same_turn_without_approval_and_can_search_it`、`capability_catalog_lists_every_action_and_no_privileged_surface`）。
2. Prompt tests：
   - 命令：`... cargo test --locked --offline -p anvil --lib superbot::prompt_tests`
   - 结果：`11 passed; 0 failed; 0 ignored`（含 `prompts_keep_memory_save_and_search_silent_without_confirmation`、`empty_state_prompt_stays_clear_and_small`）。
3. Boundary tests：
   - 命令：`... cargo test --locked --offline -p anvil --lib superbot::boundary_tests`
   - 结果：`3 passed; 0 failed; 0 ignored`。
4. Superbot 全模块 lib tests：
   - 命令：`... cargo test --locked --offline -p anvil --lib superbot::`
   - 结果：`430 passed; 0 failed; 17 ignored`。
5. 全 workspace 测试：
   - 命令：`CARGO_TARGET_DIR=/Volumes/work/anvil-target-memory RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast`
   - 退出码：`0`；全部 test binary 汇总：`1717 passed; 0 failed; 52 ignored`（其中 `anvil` lib：`940 tests` → `916 passed; 0 failed; 24 ignored`；其余为 workspace crates/integration/doc tests）。
   - ignored 均需真实本地 magpie endpoint/打包 Pi bundle/真实 Pi/实时环境，按任务边界未执行；`real_save_memory_intent_executes_silently_without_approval` 已随库编译通过但保持 `#[ignore]`，未在本任务调用真实模型。
6. Diff hygiene：
   - `git diff --check` → 退出码 0，无空白错误；工作树无暂存文件。

## 限制与后续
- 未进行真实 GUI/`agent-desktop`/真实桌面 app/站点/凭证/网络验证；未调用真实模型。真实模型对“用户明确要求”与“禁止保存凭据”的主观遵循仅由提示词与真实模型 ignored 测试（后续有 endpoint/bundle 时可执行）覆盖，coordinator 后续可按需抽检真实桌面中的 `save_memory` 同回合静默写入、无确认卡与再次 `search_memory` 检索。
- 静默保存仍会在 coordinator 内部记录一条普通同步 `Task`（`kind:"action"`、`title:"动作 save_memory"`、`status:"completed"`）用于既有任务时间线与结果回填；**不产生** `approvals`/`approvalHistory`/`awaiting_approval`，调试任务卡默认隐藏；这是按 brief 允许保留的内部 task 状态记录。
- 新增 permission 值 `automatic` 与 capability access 值 `execute` 已同步到 schema 注释、catalogue、boundary/service 测试与本证据；按任务所有权边界未修改 `docs/superpowers/specs/*` 等产品规格文档，其旧 `readonly|approval` / `read|confirm|guide` 枚举描述需由 coordinator 后续统一更新。
- 旧真实模型证据/验收文档中仍存在历史 `save_memory` 审批描述，属于既有历史证据，本次不改写；实际代码与测试以本文件为准。
- 仅 macOS arm64 本机编译/单测环境；未做 Windows/Linux 或真实桌面回归。
