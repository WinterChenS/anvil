# ANVI-ARCH-06 — Trusted Anvi UI (collaboration timeline / workspace / plan / audit)

- Date: 2026-12-28
- Task: ANVI-ARCH-06 (brief `.tmp/anvi-trusted-ui-brief.md`; plan
  `docs/superpowers/plans/2026-12-28-anvi-collaborative-agent-plan.md` ARCH-06)
- Spec: `docs/superpowers/specs/2026-12-28-anvi-collaborative-agent-architecture.md` (§3.7, §4, §5, §6)
- Worktree: `/Volumes/work/anvil-wt/anvi-trusted-ui`, branch `feature/anvi-trusted-ui`, base `2baedec`
  (integration HEAD after ANVI-INT-01).
- Scope: trusted Anvi UI bridge (two read-mostly Tauri commands) + frontend collaboration timeline cards,
  workspace/plan/skills/browser-session panel and collaboration/audit panel + tests + this evidence.
  No GUI, `agent-desktop`, real app bundle, real site/account/credential, meeting or microphone was used;
  no real model was needed. Ordinary agent UI/routes, legacy Super Bot commands and the three
  `superbot_*` ACL entries were not changed; product name stays **Anvi**.

## 1. Deliverables / file map

| File | Purpose |
|---|---|
| `src-tauri/src/anvi/ui.rs` (new) | Trusted UI bridge: `anvi_ui_snapshot` (bounded value-free workspace snapshot + read-only browser session state) and `anvi_ui_command` (`workspace.list`, `workspace.read`, `workspace.write`, `plan.get`), pure helpers (`parse_snapshot_request`, `build_ui_snapshot`, `browser_ui_state`, `apply_ui_command`) and 8 focused unit tests. |
| `src-tauri/src/anvi/mod.rs` | Only `pub mod ui;` added; existing runtime/behavior untouched. |
| `src-tauri/src/desktop.rs` | `generate_handler!` registers `crate::anvi::ui::anvi_ui_snapshot` / `anvi_ui_command` (three `superbot_*` entries unchanged). |
| `src-tauri/src/lib.rs` | `APP_COMMANDS` appends `anvi_ui_snapshot` / `anvi_ui_command`; the `superbot_*` entries are unchanged. |
| `src-tauri/permissions/anvil.toml` | Adds `allow-anvi-ui-snapshot` and `allow-anvi-ui-command` (exact `commands.allow` entries). |
| `src-tauri/capabilities/main.json` | Grants those two permissions to the `main` webview only (still webview-scoped, never the browser pane). |
| `src-tauri/tests/host_contract.rs` | Existing exact permission-list assertion updated with the two new `allow-anvi-ui-*` entries (no other assertion weakened). |
| `frontend/src/pages/superbot/anviClient.ts` (new) | Strict parser/validator for `anvi_ui_snapshot` (safe empty defaults for older hosts), `loadAnviUiSnapshot`, validated `sendAnviUiCommand`, `subscribeAnviChanged` (`anvil://anvi-changed`), bounded `anviUiError`. |
| `frontend/src/pages/superbot/useAnviUi.ts` (new) | Hook: initial read, refresh on demand and on `anvil://anvi-changed`, stale-answer guard, keep last good snapshot on error, unsubscribe on unmount. |
| `frontend/src/pages/superbot/CollabEventCard.tsx` (new) | Avatar-free generic collaboration card for the chat timeline + plain-text detail rows; kind/reason label maps. |
| `frontend/src/pages/superbot/AnviPanels.tsx` (new) | `Workspace` panel (workspace head, plan + progress, files read/edit/save, skills, read-only browser session + "open browser") and `Audit` panel (collaboration events, supervisor actions, audit records, refresh, continue/stop, open-approvals). |
| `frontend/src/pages/superbot/timeline.ts` | Adds optional 4th `collabEvents` argument + `collab` `TimelineEntry` kind (stage 6) + `selectTimelineCollabKinds` filter; existing calls/order unchanged when no events. |
| `frontend/src/pages/superbot/SuperbotPage.tsx` | Wires the hook, passes collab events into the timeline, renders `CollabEventCard` in `li.sb-message-collab`, feeds the sidebar with the Anvi state and the existing browser-pane opener. |
| `frontend/src/pages/superbot/SuperbotSidebar.tsx` | Two new pill tabs (`workspace`, `audit`) after the existing five; renders `AnviWorkspacePanel` / `AnviAuditPanel`; tab order/keyboard covers all seven. |
| `frontend/src/i18n/catalogue.ts` | 121 new `superbot.*` keys in both `zh` and `en` (identical key sets, no stage codes, no Chinese in `en`). |
| `frontend/src/pages/superbot/superbot.css` | `sb-collab-*`, `sb-anvi-*`, `sb-message-collab` styles; sidebar tab strip scrolls horizontally instead of overflowing with seven pills. |
| `frontend/src/pages/superbot/__tests__/anviClient.test.ts` (new) | 14 unit tests: parser strictness/defaults/bounds, command argument validation, result parsing, subscribe/unsubscribe, error clipping. |
| `frontend/src/pages/superbot/__tests__/anviTrustedUi.test.tsx` (new) | 17 integration tests: timeline cards/order/limit/unknown kinds, workspace loading/empty/error/retry/edit/save/truncated/browser-open, audit list/empty/bounds/refresh/actions/approvals, tab a11y/keyboard, refresh + stale guard + cleanup, sentinel privacy/XSS. |
| `frontend/src/pages/superbot/__tests__/sidebar.test.tsx` | Existing tab-list and keyboard assertions updated for seven tabs (labels `工作区`/`协作记录` added). |
| `docs/evidence/anvi-architecture/06-trusted-ui.md` | This evidence file. |

## 2. Backend command contract (`src-tauri/src/anvi/ui.rs`)

### 2.1 `anvi_ui_snapshot(request?: Value) -> Result<Value, String>`

- Request: optional object with only `afterEventSeq` / `afterAuditSeq` (non-negative integers); unknown
  fields/types are rejected with static errors. No request → newest bounded window.
- Data source: `HostState.config.data_dir` → `<dataDir>/anvi/workspaces/workspace-default`
  (`WorkspaceStore::open` only when the real directory and `workspace.json` already exist; otherwise
  `initialized:false` and **nothing is created**).
- Reads: `workspace.json` snapshot (`id`, `title`, `status`, `memoryFile`, `updatedAt`),
  `plan.json` + `Plan::progress()`, `tasks.json`, `events.jsonl` page, `audit.jsonl` tail,
  `files/` listing (relative path + bytes + mtime only), `skills/**/SKILL.md` safe summaries
  (frontmatter `name`/`description` or first heading/line; scripts and raw body never returned).
- Browser: read-only `browser_ui_state` over the managed `AnviRuntimeHandle` using only
  `runtime.default_session()`, `runtime.session_record()` and `runtime.activation_status()`; `null` when
  runtime/session absent. It never calls `open/observe/act/inject/close`, never creates a session, never
  reads/writes the browser `active_tab`, and never drives the browser pane.
- Event mapping: `seq`, `kind` (snake_case `EventKind` label), `agent`, `at`, optional `taskId`/`sessionId`,
  `summary` derived from the payload body (known display keys only), `payload` re-redacted and bounded,
  `untrusted`, `redacted:true`.
- Audit mapping: parsed from the bounded tail of `audit.jsonl` (`AuditEntry`), corrupt lines skipped and
  counted (`auditSkipped`), only display-safe fields (`id`, `at`, `agent`, `taskId`, `tool`, `risk`,
  `decision`, `grantId`, `argsSummary`, `resultSummary`, `untrustedContext`), summaries clipped.
- Supervisor actions: events whose payload `source == "supervisor_action"` → `{seq, kind, summary}`.
- Response shape (camelCase): `generatedAt`, `initialized`, `workspaceError`, `latestEventSeq`,
  `latestAuditSeq`, `workspace { id, title, status, memoryFile, updatedAt, plan, planProgress, skills }`,
  `events`, `audit`, `auditSkipped`, `browser`, `tasks`, `files`, `supervisorActions`, `truncated`, `hasMore`.
- Bounds: `ANVI_UI_MAX_EVENTS=100`, `ANVI_UI_MAX_AUDIT=100`, `ANVI_UI_MAX_FILES=200`,
  `ANVI_UI_MAX_SKILLS=50`, `ANVI_UI_MAX_TASKS=100`, `ANVI_UI_MAX_SUPERVISOR_ACTIONS=50`,
  summary `512 B`, payload string `512 B`, payload `2048 B`, response `64 KiB` (a fit loop drops oldest
  events, then audit, actions, tasks, files, plan steps and marks `truncated`/`hasMore`),
  audit tail `1 MiB`, audit scan `500` parsed entries, skill file head `8 KiB`, skill depth `3`.
- Cursors: `afterEventSeq` returns events with `seq > cursor` oldest-first; `afterAuditSeq` indexes the
  parsed entry order (`seq` is 1-based within the bounded tail; `latestAuditSeq` is the parsed total).
  No cursor returns the newest window. `hasMore` is true when a page overflowed or the size fit dropped
  content.

### 2.2 `anvi_ui_command(request: Value) -> Result<Value, String>`

- Whitelist only: `workspace.list`, `workspace.read { path }`, `workspace.write { path, content }`,
  `plan.get`. Unknown actions/fields/shapes are rejected with static errors (`anvi ui command: ...`);
  no path, file content or secret is echoed back in an error.
- Requires an initialized workspace (directory + `workspace.json` exist); otherwise
  `anvi ui command: workspace is not initialized` and nothing is created.
- `workspace.read`: `WorkspaceStore::read_file` (path confinement/symlink checks), clipped to
  `ANVI_UI_MAX_READ_BYTES = 32 KiB` (`truncated:true` when clipped), returns
  `{ok, action, path, content, bytes, truncated, limit}`.
- `workspace.write`: validated `{path, content}` (content ≤ `ANVI_UI_MAX_WRITE_BYTES = 32 KiB`,
  UTF-8), `WorkspaceStore::write_file` (path confinement rejects traversal/absolute/control/Windows
  reserved/symlink/ambiguous paths and bounds the list), then appends one bounded `workspace_change`
  event (`agent:user`, payload `{path, bytes, source:"trusted_ui"}`, never the content) and one
  `AuditEntry` (`agent:user`, `tool:"workspace.write"`, `risk:"write"`, `decision:"allow"`,
  args `path=… bytes=… source=trusted_ui`, no fake grant id) through `WorkspaceAuditLog`.
  Returns `{ok, action, path, bytes, eventSeq, auditId}`.
- Deliberately **no** approval decision, credential submission, shell, browser or model action: approvals
  stay on `superbot_command` (`{type:'decide'}`) and credential entry stays on
  `superbot_submit_credential`. No model/browser/process is started.
- Tauri commands are async wrappers that only look up `HostState` + `AnviRuntimeHandle` and call the pure
  helpers; tests exercise the helpers over real temp workspace stores.

### 2.3 ACL / registration

- `permissions/anvil.toml`: `allow-anvi-ui-snapshot`, `allow-anvi-ui-command` with exact
  `commands.allow = ["anvi_ui_snapshot"]` / `["anvi_ui_command"]`.
- `capabilities/main.json`: both granted only to the `main` webview (still webview-scoped, not window-scoped;
  the browser pane webview gets no new permission).
- `lib.rs` `APP_COMMANDS` + `desktop.rs` registrations + `host_contract.rs` exact list kept in sync;
  `src-tauri/src/superbot/boundary_tests.rs` (`contains("superbot")` exact list) still passes unchanged.

## 3. Frontend behavior

- **Client/parse (`anviClient.ts`)**: `parseAnviUiSnapshot(null|undefined)` → safe empty defaults (older
  hosts / test hosts); missing fields default while present fields are validated strictly (types, safety of
  file paths, length limits: ≤500 events, ≤500 audit, ≤500 files, ≤100 skills, ≤200 tasks, ≤100 actions,
  ≤50 plan steps, payload JSON ≤16 KB/depth ≤6, strings bounded). Malformed present data throws
  `anvi ui snapshot: ...`. Commands are validated locally before `invokeHost` and results are checked
  (`ok:true`, matching `action`, bounded fields). Non-Tauri calls reject with a displayable error instead
  of crashing.
- **Hook (`useAnviUi.ts`)**: initial read; refresh from the page's existing `superbot-changed` refresh and
  from its own `anvil://anvi-changed` subscription; monotonic token guard so a late older answer never
  overwrites a newer one; failures keep the last good snapshot and expose `{kind:'host'|'error'}` for
  retry; unmount stops both timers/subscriptions.
- **Timeline**: `events` are filtered to collaboration kinds (chat/unknown kinds ignored) and bounded to
  the newest 50, then placed chronologically in the existing `buildSuperbotTimeline` at their real `at`
  with a new `collab` stage after messages/tasks/echoes; existing timeline ordering for messages, tasks,
  approvals, pending, compaction and echoes is unchanged when there are no events. Cards are avatar-free,
  sender-less, show kind label, time, untrusted badge (for page text), host summary (auth cards compose
  site + reason label + message), a plain-text subline and an expandable `<details>` of bounded payload
  rows rendered as React text (never `dangerouslySetInnerHTML`).
- **Workspace panel**: workspace head (title/id/status), plan goal/status/progressbar/steps (empty state
  when no plan), files list with count + read preview in a textarea (editable, 32 KB cap, unsaved draft
  kept on failure; truncated previews are read-only with explanation so the rest of a file is never
  overwritten), save through `workspace.write` then refresh, skills read-only, read-only browser session
  facts (session/tab/page/state/activation/auth) and "open browser" that only opens the existing browser
  pane (no `active_tab`/webview API).
- **Audit panel**: collaboration events newest-first (kind, agent, time, untrusted badge, summary, detail
  rows), supervisor/auth action list, audit records newest-first (tool/risk/decision/grant/args/result,
  untrusted marker), empty states, more/skipped/truncated hints, refresh/retry, "查看审批记录" switches to
  the existing approvals tab, and Continue/Stop call the existing `superbot_command`
  (`{type:'send', text: template}` / `{type:'stop'}`) — no fake replies, no fabricated Tauri commands.
- **Sidebar**: tabs `goals, schedules, approvals, persona, memory, workspace, audit`; tablist/tab/tabpanel
  roles, `aria-selected`, `aria-controls`, arrow/Home/End keyboard navigation over all seven; strip scrolls
  horizontally on narrow widths instead of overflowing. All new copy is in `catalogue.ts` zh + en; product
  name stays Anvi; no new dependency (`package.json` unchanged).
- **Privacy**: no credential/OTP input is accepted by the new UI; snapshot data never goes to
  `localStorage`; injected HTML-like payload text renders literally. Credential cards/modals keep their
  existing `CredentialModal`/`superbot_submit_credential` path untouched.

## 4. Tests added / updated

- Rust `anvi::ui::tests` — **8 new tests**:
  1. `missing_workspace_reports_uninitialized_and_creates_nothing` (missing dir or bare dir without
     `workspace.json` → `initialized:false`, no `anvi/` tree created, no `workspace.json`/`files/` written).
  2. `snapshot_reads_persisted_workspace_and_never_leaks_secrets_or_thinking` (plan/files/tasks/events/audit,
     plan progress, `files` relative path/bytes/mtime, supervisor-action extraction, raw persisted event with
     secret-named key + thinking text re-redacted, raw audit unknown field ignored, 2 broken audit lines
     skipped, sentinel absent from the serialized snapshot, bounded response, `browser:null` without runtime).
  3. `workspace_commands_are_confined_bounded_and_audited` (uninitialized rejection without creation; valid
     write → file + `workspace_change` event + audit with no content; read round-trip; missing file static
     error; 32 KiB read truncation; list; `plan.get`; traversal/absolute/reserved/control/backslash path
     rejections with no outside file; oversized content/path; exact bound accepted; Unix symlink read/write
     rejected and not listed).
  4. `commands_reject_unknown_actions_fields_and_shapes_with_static_errors` (arbitrary actions, credential
     submit, extra fields including a secret key, bad shapes, missing path/content; snapshot cursor
     validation).
  5. `event_and_audit_cursors_and_windows_are_bounded` (130 events / 120 audit: newest window + `hasMore`,
     cursor pages oldest-first with no repeats, cursor at head returns empty + `hasMore:false`,
     `latestEventSeq`/`latestAuditSeq`).
  6. `long_payloads_files_skills_and_responses_stay_bounded` (5000-char summary clipped; 100 heavy events
     shrunk to ≤64 KiB with `truncated`/`hasMore`; 205 files → ≤200; 55 skills → ≤50).
  7. `skill_summaries_are_safe_and_bounded` (frontmatter/heading parsing, scripts/symlinks/non-`SKILL.md`
     excluded, sentinel absent).
  8. `browser_state_is_read_only_and_never_calls_the_broker` (broker spy stays at 0 calls; null before
     session exists; persisted session record read; snapshot `browser` null without runtime).
- Frontend: `anviClient.test.ts` (**14**) + `anviTrustedUi.test.tsx` (**17**) = **31 new tests**; existing
  `sidebar.test.tsx` tab assertions updated for seven tabs (2 existing tests adjusted, none removed).
- Existing 147 frontend test files / 1399 tests remain green (now 149 files / 1430 tests).

## 5. Verification (actual commands & results)

Environment: macOS arm64, pinned Rust 1.95.0, offline, `RUSTUP_AUTO_INSTALL=0`,
`CARGO_TARGET_DIR=/Volumes/work/anvil-target-ui` (independent target dir as required by the brief).
Ignored placeholders `frontend/dist/`, `vendor/onnxruntime/lib/`, `src-tauri/bundle-runtime/` were present;
`frontend/dist` was rebuilt locally by `npm run build` (ignored, not committed). A local ignored symlink
`frontend/node_modules` → `pi-superbot-integration/frontend/node_modules` (identical `package.json` +
`package-lock.json`) was used to run Vitest without any network install and removed before commit.

| Command | Exit | Result |
|---|---|---|
| `cargo check --locked --offline -p anvil --lib` | 0 | library compiles (only pre-existing warnings in unrelated modules). |
| `cargo test --locked --offline -p anvil --lib anvi::ui::` | 0 | **8 passed, 0 failed**. |
| `cargo test --locked --offline -p anvil --lib anvi::` | 0 | **43 passed, 0 failed** (35 pre-existing + 8 new). |
| `cargo test --locked --offline -p anvil --lib` | 0 | **867 passed, 24 ignored, 0 failed** (run 2). Run 1 had 866 passed / 1 failed: the pre-existing INT-01 test `anvi::runtime_tests::tool_backend_operator_send_maps_auth_decision_and_missing_auth_is_visible` raced (see limitations); repeated standalone: 2 pass / 2 fail; `anvi::` run afterwards 43/0. Not caused by this diff (`runtime_tests.rs` / `tool_backend.rs` untouched). |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **34 passed, 0 failed** (ACL/permission sync + registered-command list). |
| `cargo test --locked --offline -p anvil --lib superbot::boundary_tests` | 0 | **3 passed, 0 failed** (`contains("superbot")` exact list unchanged). |
| `npx tsc -b` (via `./node_modules/.bin/tsc -b`) | 0 | TypeScript build clean. |
| `npm --prefix frontend test -- --run` | 0 | **149 files passed, 1430 tests passed** (was 147 / 1399). New files: 2 files / 31 tests. |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` succeeded (only the pre-existing chunk-size warning). |
| `git diff --check` | 0 | clean. |

Not run (out of scope / no affected code): `cargo test --workspace`, `cargo build` (bin bundle), real
GUI/`agent-desktop` E2E, real local model, `node scripts/browser-runtime-check.mjs` (browser runtime
untouched), Windows/Linux builds.

## 6. Limitations / honest notes

- **No real desktop/GUI/real-model acceptance here.** No `Anvil.app`, `~/.anvil`, `~/.pi`, real site/account,
  meeting or microphone was touched. Cards/panels are verified with Vitest + jsdom and headless Rust unit
  tests only; real desktop screenshots, layout/scroll at real widths, native browser pane coexistence and
  real Pi/model flows belong to the unified ARCH-07 synthetic-site E2E.
- **Platform**: tests ran on macOS arm64 with pinned Rust 1.95.0; Windows 10 22H2 (`win-x64`) and
  Linux were not validated. Windows reserved-name rejection is covered by path validation unit tests.
- **Pre-existing flaky test** (not in this diff): `anvi::runtime_tests::tool_backend_operator_send_maps_auth_decision_and_missing_auth_is_visible`
  races because `operator_wait` returns on the first new event (the fake launcher's `progress`) before
  `auth_required` is applied; `runtime_tests.rs`/`tool_backend.rs` are outside this task's ownership and
  were left untouched. Full `-p anvil --lib` passed on re-run (867/0).
- **Snapshot/audit cursor semantics**: `afterAuditSeq` is a 1-based index within the bounded tail of
  `audit.jsonl` (last 1 MiB, at most 500 parsed entries), not a persisted sequence; log growth/rotation
  shifts indexes. The UI currently loads the newest window (`no cursor`) and replaces it rather than
  merging cursor pages; cursor support exists and is tested in the backend/client for later paging.
- **Workspace UI writes only existing files**: there is no create-file/delete-file action in the whitelist
  (brief's minimal action set); a workspace without files shows an empty list. Writes are capped at 32 KiB
  and reads at 32 KiB (truncated preview disables saving).
- **Skills** are scanned only from `<workspace>/skills/**/SKILL.md` (depth ≤3, first 8 KiB, name +
  one-line description); ARCH-05's skill directory conventions may extend this later; no scripts or raw
  bodies are ever returned.
- **Browser state is read-only**: the panel shows the persisted owned-session facts and opens the existing
  pane; takeover/verification and credential input still happen through the existing browser pane/composer
  (inline credentials) and the existing credential card/modal — this task adds no new credential or
  approval command.
- **Continue/Stop** send the existing `superbot_command` (`send` / `stop`); "Continue" inserts a fixed
  template user message and does not fabricate assistant output. Approval decisions stay on the approval
  cards / approvals tab.
- **One extra test-sync edit outside the listed Rust files**: `src-tauri/tests/host_contract.rs` needed the
  two new `allow-anvi-ui-*` entries added to its exact permission-list assertion (the brief explicitly
  allowed updating related registration/permission contract tests when they assert exact lists).
- No `cargo fmt` pass was run repo-wide (new file `ui.rs` was written already formatted); no merge/push/tag.
