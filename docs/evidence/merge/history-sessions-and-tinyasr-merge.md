# PR #1 TinyASR 合并 + 历史会话查询优化 + `search_sessions` 空 query 修复

日期：2026-12-29
分支：`integration/pi-superbot-candidate`
相关提交：`a1a3f20`（PR #1 merge）、`60a007a`（HISTORY-SESSIONS-01）、`3da5459`（TINYASR-FIX-01）

## 1. 合并 PR #1（会议转写 TinyASR）

- 来源：`https://github.com/WinterChenS/anvil/pull/1`，分支 `feature/tinyasr-meetings`（提交 `7685615`、`f0cb4e1`、`927d9cb`、`7f96c5a`、`52c8988`），base `main`。
- 合并到集成候选生成合并提交 `a1a3f20`（`--no-ff`），未合并/推送到 `main`。
- 合并内容：TinyASR 默认会议转写/实时预览引擎、38 语言包按系统 locale 推荐、按需下载+SHA-256+运行时 manifest 校验、TinyASR `Session` 实时 partial/commit/replace、分块 `Transcription` 取消/进度、`third_party/tinyasr` 固定上游源码 + GPL-3.0-or-later/LICENSE EXCEPTION/第三方声明、前端设置/录制/悬浮窗改动与测试、PR 自带证据文档。
- 合并冲突仅 1 个文件：`frontend/src/i18n/CATALOGUE.md`。冲突原因：PR 基于旧 main 写入旧 Super Bot 文案（默认关闭/超级 Bot），集成分支已有 Anvi 重命名与默认启用文案；解决：保留集成分支的 4 条 Anvi 文案，同时加入 PR 新增的 8 条会议/TinyASR 文案。`catalogue.ts` 自动合并无冲突。
- 保留集成分支原有会议修复/功能（VAD/录音/通知等）与 PR 改动自动合并。

验证：
- 合并后 `cargo test --locked --offline -p anvil --lib meetings::` → 173 passed / 0 failed / 8 ignored。
- 全 workspace 测试在修复下列 TinyASR debug 下溢后通过（见 §3）。
- 前端在合并后全量测试 + build 通过（见 §4）。

## 2. `superbot: 动作 search_sessions 准备失败：query must not be empty`

根因：
- `search_sessions` 是旧 operations 动作。`actions/schema.rs` 要求 `query` 必填，`actions/host.rs::prepare_search_sessions`/`execute_search_sessions` 用 `required_text` 校验；模型在“列出最近历史会话”场景省略或传空 `query` 时在 prepare 阶段失败并写入系统错误。

修复（`60a007a`）：
- schema：`search_sessions` 的 `query` 改为可选（保留 `maxLength: 200`），描述明确“省略/为空时列出最近会话”；action 描述同步。
- prepare/execute：`query` 缺失/null/空白均合法，走 `SessionQuery { search: None, limit }` 列出最近非归档会话（保持原有排序/limit 1..20/截断语义），summary 为“最近会话：共 N 条”；非空 query 保持标题/摘要/消息全文搜索。
- 旧测试“空 query 必须报错”已移除并替换为：缺失/空/空白/null 均列出最近会话、limit=2 时 `truncated:true`、total 正确；超长/非法 limit/未知参数仍拒绝；目录 schema 断言同步。
- 自动化：`superbot::actions::service_tests` 16 passed；不再产生 `query must not be empty`。
- 桌面限制：尝试用真实 magpie 模型在隔离 Anvi 桌面触发时，模型未选择旧 operations 路径（改走了不存在的 `search_sessions` 工具名/普通回复），因此未取得“模型主动以空 query 调用该旧 action”的真实桌面截图；prepare/execute 行为由 Rust 动作测试覆盖。正常工具目录未新增同名工具，避免与旧 operations 混淆。

## 3. 历史会话列表/搜索速度优化（`60a007a`）

根因：
- `SESSION_SELECT` 每行执行相关子查询 `(SELECT COUNT(*) FROM messages WHERE session_id=s.id)`，历史列表每条都扫描该会话消息。
- 关键词搜索对每个候选会话执行 `EXISTS (... m.text LIKE ?)` 扫描全部消息，`count_sessions` 再完整扫描一次。
- `archived=0` 过滤与排序未用覆盖 archived 的复合索引。

实现：
- `sessions` 新增 `message_count` 列，旧库首次打开时 `ALTER TABLE` + 回填；SQLite 触发器在 `messages` INSERT/DELETE/UPDATE(session_id) 时维护计数（覆盖 append、compaction `replace_messages` 删除+重建、fork/direct writes），删除 session 前显式删消息确保触发；`SESSION_SELECT` 直接读 `s.message_count`，对外 wire 字段不变。
- 新增索引 `sessions_archive_order (archived, pinned DESC, updated_at DESC, id DESC)`，默认列表与计数均使用覆盖索引。
- 新增 FTS5 external-content trigram 虚表 `messages_fts(text, content='messages', content_rowid='rowid', tokenize='trigram')`，首次打开旧库时一次性重建；INSERT/DELETE/UPDATE 触发器维护。搜索对 >=3 Unicode 字符的消息文本使用安全双引号短语 `MATCH ?`，按 rowid join 防已删行残留；<3 字符或 FTS 错误回退原 LIKE EXISTS；标题/摘要仍用 LIKE；total/cursor 语义保持。
- 添加可复现 benchmark 例子 `crates/anvil-session/examples/history_bench.rs`（只在 `.tmp` 生成临时库，不碰真实用户数据）。

基准（macOS arm64，release，warm cache，2,000 会话 × 500 消息 = 1,000,000 消息，5 次中位数）：

| 操作 | 优化前 | 优化后 |
|---|---:|---:|
| 默认列表页+total | 0.38 ms | **0.07 ms**（约 5×） |
| 搜索页+total（`unique-needle-42`，命中 10 条） | 236.86 ms | **0.89 ms**（约 270×） |
| 单会话读取 | 0.02 ms | **0.01 ms** |

查询计划：前 `SCAN sessions_order` + correlated subquery + LIKE EXISTS；后 `SEARCH ... USING INDEX sessions_archive_order` + `SCAN messages_fts VIRTUAL TABLE` + 主键 rowid。一次性迁移/回填 1M 消息约 13 秒（首次旧库打开；之后打开不再重建）。
限制：单机生成数据基准，不代表真实用户 DB；Windows/Linux 未测；边际收益来自 bundled SQLite FTS5，未启用 FTS 的构建不支持；追加消息时多维护 FTS/count 写入但未单独测吞吐；>=3 字符消息搜索的 `%`/`_` 在 FTS 短语中为字面量（标题/摘要仍保持 LIKE 通配语义），大小写 Unicode folding 略有差异。

## 4. 合并 PR 后的 TinyASR 测试修复（`3da5459`）

- 全 workspace 测试暴露 PR 自带 `third_party/tinyasr` 的 `kernels::tests::threads_same_bits` 在 aarch64 debug 下 panic：`kernels.rs:1832` `let o0 = (2*p0 - r0)*stride - c0;` 在 column-group 路径 p0/r0=0、c0=jp0*8 时先减 c0 造成 usize 下溢（release 靠 wrap 结果碰巧正确）。PR 作者只跑了 `-p anvil` 测试，未覆盖 tinyasr crate 单测。
- 修复：先算 `o0 = (2*p0-r0)*stride`，循环内用 `at = o0 + j0 - c0` 访问，保持最终地址与 release 语义一致并加 debug 断言；`cargo test -p tinyasr --lib kernels::tests::threads_same_bits` 1 passed。

## 5. 验证结果与最终 DMG

- Rust workspace（含合并 PR + history 优化 + tinyasr 修复）：
  `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast`
  → exit 0；**1861 passed / 0 failed / 56 ignored**（`/tmp/final6-rust.log`）。
- Frontend：`npm --prefix frontend test -- --run` → exit 0；**154 files / 1500 tests passed**（`/tmp/final6-fe.log`）；`npm --prefix frontend run build` exit 0；`node scripts/browser-runtime-check.mjs` exit 0；`git diff --check` clean。
- 最新 DMG：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.26 MiB）
  - SHA-256：`bb120a40a766f805e21981a3b44451b772b74bbfd81df259ee78940008f1fbf5`
  - `hdiutil verify` VALID；`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`，version 0.1.53，CFBundleIconFile `icon.icns`；DMG 内 `icon.icns` == 新 `src-tauri/icons/icon.icns`；打包前端 `main-BJfP-Hl3.js` 含 TinyASR 文案；bundled Pi 1.11.0 / Node v24.16.0。
- 集成代码 HEAD `3da5459`（docs 随后提交）；`main/origin` 仍停在 `bf885e9`，PR #1 未在 GitHub 上合并/推送，等待用户明确授权。
- 清理：已停止本次自建隔离 app/caffeinate 与错误注入服务。

## 6. 限制/未验证

- Windows 10 22H2/Linux 真机仍未验证；macOS arm64 已构建/测试 DMG。
- PR #1 自带真实桌面证据中 agent-desktop 当时受 TCC 限制；本次合并未重新完整执行 TinyASR 真实录音下载流程，只做编译/单测/构建与合并冲突验证。
- 历史搜索性能为生成 DB 基准；未采集真实用户 DB（按隔离规则不读取 `~/.anvil`）。
- Anvi 空 query `search_sessions` 桌面由模型触发路径未命中旧 operations；由 action 单元测试覆盖。
