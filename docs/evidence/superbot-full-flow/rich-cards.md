# Super Bot structured pending choices + rich attachment cards (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`,
base `75a694f` (`[SUPERBOT-UI] Record sidebar, persisted approval and motion evidence`).

Code commits (no merge/push/tag):

| Commit | Subject | Scope |
|---|---|---|
| `1850a58` | `[SUPERBOT-CORE] Expose structured pending choices and atomic choose_pending` | `store.rs` pending anchor/history, coordinator snapshot + `choose_pending`, IPC contract, `pending_choice_tests.rs` |
| `745c075` | `[SUPERBOT-UI] Render clickable pending choice cards with optimistic selection and restored history` | client types/parser, `SuperbotPage` pending cards + optimistic state, CSS, i18n, `pending.test.tsx` |
| `6da932a` | `[SUPERBOT-CORE] Derive task attachment cards from real schedule and session artifact results` | task `attachments`, `read_session` real artifact extraction, coordinator extraction/sanitization/persistence, tests, IPC contract |
| `fde9b62` | `[SUPERBOT-UI] Render rich task attachment cards with real open, preview and schedule navigation` | task attachment cards (schedule/HTML/image gallery/file), `?schedule=` deep link in `SchedulesPage`, calendar icon, CSS, i18n, `rich-cards.test.tsx` |
| `0eadbec` | `[SUPERBOT-CORE] Stabilize full-queue pending choice test` | deterministic full-queue pending test (no product change) |

No new dependencies, `Cargo.lock`, permissions, capabilities or ACL entries were added. The UI only
uses already-allowed main-window commands (`superbot_snapshot`, `superbot_command`,
`browser_open_path`, `read_image_preview`, `path_open`, `path_reveal`, plus the existing schedule
sidebar commands). `tests/host_contract.rs` was not changed and passes.

## A. Structured pending decision choices

- `store::Pending` gains `anchorMessageId` (`#[serde(default)]`, old `state.json` stays readable);
  the coordinator captures the last assistant reply id when `pending` is created/refreshed. The
  snapshot now exposes `pending: [{id,title,background,options,next,at,anchorMessageId}]` (bounded,
  redacted, internal content key omitted) and `pendingHistory` (newest first, bounded 100, persisted).
- New trusted-main-window command `choose_pending { id, optionIndex }`. `optionIndex` must be a
  0-based JSON integer in range. Disabled, full queue, missing/already-chosen id, invalid index or
  replay all return `Err` with **no** side effects (no pending removal, history, message, queue
  entry, persistence or event). On success it atomically: removes the pending item → records one
  bounded, host-redacted `pendingHistory` row (`id/title/background/options/next/selectedIndex/
  selectedText/anchorMessageId/at`) → appends a real `role:'user'` message with the selected option
  text → queues one real user turn through the same `queue_user` path as `send` → persists and
  returns the latest snapshot. Choosing also marks the pending's redacted content key followed so
  the same item can never trigger a proactive reminder later. No model path can call it.
- UI renders stacked Muse-like pill buttons (`sb-pending-choice is-primary`, accent blue) inside the
  anchored assistant bubble, or a synthetic assistant bubble when `anchorMessageId` is null. While
  the command is in flight the chosen option is optimistically selected with a check, the others are
  dimmed/disabled, and a temporary optimistic user echo is shown; once the host snapshot lands, the
  echo is the real appended user message (no second invented echo). After remount/restart the
  selected dark-outline + ✓ card and real echo are rebuilt from `pendingHistory` + messages. Errors
  surface through the action alert; a missing/already-handled host answer renders an expired card
  with disabled options. i18n zh/en included.
- `docs/superpowers/specs/2026-12-25-superbot-ipc.md` documents the new snapshot fields, command,
  bounds, TTL/trusted-UI-only rule (there is no pending TTL; expiry is "missing/already handled"),
  redaction and restart semantics.

## B. Rich attachment cards from real host data

- `Task` gains `attachments: Vec<Value>` (`#[serde(default, skip_serializing_if = "Vec::is_empty")]`,
  bounded to 8 on load/save). Coordinator `finish_action_task` (used by both synchronous read-only
  actions and the approved executor) extracts host-derived attachments:
  - `create_schedule` real result → `{kind:'schedule', scheduleId, name, cron, nextRunAt, detail
    (timeZone), recurrence?}`; no prompt/secret is copied.
  - any action result `attachments[]` (currently `read_session`) → only known kinds `html`/`image`/
    `file`/`schedule`, absolute paths without `..` and bounded metadata; unknown kinds, relative
    paths and failed actions produce no attachments.
- `execute_read_session` now computes real artifacts with `anvil_session::rail::artifact_files`
  (the right rail's existing write-tool recognition, canonicalization, project confinement and
  scratch exclusion), with a canonicalized project root, skips detached sessions with no project
  path, re-checks each canonical path stays inside the project and still exists as a file, takes the
  newest 8, and returns bounded `{kind,name,path,relative,ext,typeLabel,bytes}` cards mapped to
  `html` (`.html/.htm`), `image` (png/jpg/jpeg/gif/webp/bmp/avif/svg) or other `file`.
- UI renders cards inside the inline task bubble (shared attachment slot concept remains extensible;
  unknown future snapshot kinds are ignored forward-compatibly):
  - **Schedule card**: calendar icon with clock badge, uppercase-style "定时任务" label, bold name,
    cron/next-run/timezone description and full-width rounded primary pill "查看预定任务"; clicking
    navigates to `/schedules?schedule=<id>`. `SchedulesPage` now reads that deterministic query once
    the live list loads and selects/highlights the real schedule row (a later manual click is not
    overridden).
  - **HTML card**: soft gradient cover with HTML badge + document icon, title, relative subtitle,
    HTML tag/size/“在右侧面板打开”; clicking calls `browserOpenFile(path)` (`browser_open_path`),
    opens the right-side browser pane (sidebar auto-hides) with the real file.
  - **Image gallery**: horizontal rounded thumbnails row; thumbnails load through the existing safe
    `read_image_preview` host command (cached per path). Clicking any thumbnail opens a real preview
    modal with the full image, name/type/size/relative metadata, close button and Escape; load
    failures show a visible error state, not a fake image.
  - **File card**: file icon, filename, type label (ZIP/PDF/…), human-readable size and relative path;
    real "打开" (`path_open`) and "在文件夹中显示" (`path_reveal`) buttons and a disabled missing-path
    state. Command failures surface in the existing action alert.
- `docs/superpowers/specs/2026-12-25-superbot-ipc.md` documents `tasks[].attachments`, extraction
  rules, bounds and confinement.

## Automated verification (final)

Frontend run in `frontend/`; logs under ignored `.tmp/superbot-rich-cards/`.

| Command | Exit | Result | Log |
|---|---|---|---|
| `./node_modules/.bin/tsc -b` | 0 | ok | `tsc.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` | 0 | 6 files, 70 tests passed | `focused-superbot.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **133 files, 1239 tests passed** (baseline 131/1226; +2 files / +13 tests, no deletions/weakening) | `vitest-full.log` |
| `./node_modules/.bin/vite build` | 0 | built; `main-*.js` 1008.86 kB / gzip 258.34 kB (existing chunk-size warning only) | `vite-build.log` |

Rust run with `CARGO_TARGET_DIR=/Volumes/work/anvil-target-superbot` in the worktree root:

| Command | Exit | Result | Log |
|---|---|---|---|
| `cargo test --locked --offline -p anvil --lib superbot` | 0 | **105 passed; 0 failed; 4 ignored** (+4 pending choice, +3 attach cards, +2 action artifacts tests) | `cargo-superbot.log` |
| `cargo test --locked --offline -p anvil --lib` | 0 | **504 passed; 0 failed; 11 ignored** | `cargo-lib.log` |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **32 passed; 0 failed** | `cargo-host-contract.log` |
| `cargo check --locked --offline -p anvil` | 0 | ok (existing warnings only) | `cargo-check.log` |
| `cargo build --locked --offline -p anvil` | 0 | desktop binary built for the isolated app wrapper | `cargo-build-desktop.log` |

New/updated tests:
- `src-tauri/src/superbot/pending_choice_tests.rs` (4 tests): structured snapshot/anchor/redaction,
  atomic valid choice with real user echo + queued real model turn + proactive skip/dedupe, invalid
  id/index/type/disabled/full-queue rejection with no side effects, persisted redacted history +
  restart/replay + bounds/dedupe.
- `src-tauri/src/superbot/attachment_tests.rs` (3 tests): `read_session` attachments sanitized
  (relative/`..`/unknown dropped), bounded to 8, persisted/restored after restart; `create_schedule`
  result becomes a schedule attachment after real approval/executor path; failed actions carry none.
- `src-tauri/src/superbot/actions/attachments_tests.rs` (2 tests): real isolated SQLite ledger +
  synthetic workspace files through `prepare_with`/`execute_with` for `read_session`: confined
  canonical paths, scratch/outside/missing files excluded, html/image/file mapping + type labels +
  real bytes, newest-8 bound, deleted files dropped, detached session / read-tool events yield none.
- `frontend/src/pages/superbot/__tests__/pending.test.tsx` (7 tests): anchored blue pill options and
  real `choose_pending` args, optimistic in-flight selection/echo then single real echo, restored
  card + echo from persisted `pendingHistory` (anchored and synthetic), synthetic anchorless pending,
  expired/rejected error states, strict/legacy snapshot parser, English copy + blue/selected/dimmed
  CSS tokens.
- `frontend/src/pages/superbot/__tests__/rich-cards.test.tsx` (6 tests): schedule card →
  `/schedules?schedule=sc-1` selects the real row; HTML card → `browser_open_path` opens the right
  pane + error path; image gallery real `read_image_preview` thumbnails + modal open/close/Escape +
  per-path cache; file card size/type + real `path_open`/`path_reveal` + errors + missing path;
  forward-compatible/validating parser; English copy + semantic-only CSS.

## Real desktop verification (agent-desktop)

Environment: isolated temp wrapper `.tmp/superbot-rich-cards/AnvilDeskRichCards.app` (bundle id
`app.anvil.superbotrichcards`, freshly built `anvil` binary + copied `libonnxruntime.dylib` from the
prior isolated wrapper), isolated `HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR` under ignored
`.tmp/superbot-rich-cards/run/`, `ANVIL_FRONTEND_DIST` pointing at the freshly built `frontend/dist`,
schema-1 staged bundle `.tmp/superbot-full-flow/bundle` (Pi 1.8.0, node 24.16.0), real isolated
magpie/deepseek config copied from the prior isolated run (`auto/deepseek-v4.1-flash`, synthetic
dummy key, `http://127.0.0.1:3425/v1`), `/superbot` initial URL. No real `~/.anvil`, `~/.pi`,
accounts, bridge, connectors or credentials were touched. Exactly one app instance at a time; closed
with `agent-desktop close-app AnvilDeskRichCards` (`process_instance_exited`, verified) and
`pgrep`/`list-windows` confirmed no own processes or windows remained.

Isolated synthetic seed: `sessions.sqlite` copied/backed-up from the prior isolated synthetic
schedules seed (`sch-sidebar-daily` 每日站会提醒, `sch-sidebar-weekly` 周报汇总, plus disabled
schedule), `catalog.sqlite`/models/settings as prior, synthetic workspace files under ignored
`.tmp/superbot-rich-cards/run/workspace/out/` (`report.html`, `chart-a.svg`, `chart-b.svg`,
`bundle.zip`, `summary.pdf`), and a synthetic `state.json` with one anchored pending decision
(`pending-1`, 是否继续跟进发布检查) plus two completed tasks carrying host-shaped schedule and
session-artifact attachment cards pointing at those real files. All displayed message/pending text
is synthetic; no model prompt, completion, thinking, credentials or real user data is included in
the committed captures.

Verified interactions on the running app:

1. **Seeded pending + rich cards**: the window showed the anchored pending card with stacked blue
   pill options inside the assistant bubble, the schedule card (calendar/clock icon, 定时任务,
   每日站会提醒, rule/timezone, full-width 查看预定任务 pill), the HTML card, two real image
   thumbnails (rendered SVG previews via `read_image_preview`), and ZIP/PDF file cards with real
   sizes (`01…`, `ax-01`).
2. **Real HTML open**: clicking the HTML card invoked `browser_open_path`; host log recorded
   `browser: page file:///…/run/workspace/out/report.html`, a native child webview settled at
   828,160 352×660, the right pane opened, the sidebar auto-hid, and the rendered HTML page content
   ("Anvil 项目材料预览", 本周进展/下一步) appeared in its own webview (`02…`, `ax-02`).
3. **Real image preview**: clicking a thumbnail opened the modal with the real SVG image, name,
   `SVG 459 B out/chart-a.svg`; Escape closed it (`04…`, `ax-03`; gallery and file cards visible in
   `03…`).
4. **Real schedule navigation**: clicking 查看预定任务 navigated to the real `/schedules` page; the
   seeded 每日站会提醒 row was selected/highlighted and its detail panel opened, proving the
   `?schedule=` query selected the real schedule in the isolated ledger (`05…`, `ax-04`).
5. **Real choose_pending**: clicking 继续跟进发布检查 sent the real host command; the original card
   stayed in place with the selected option in a dark outline + ✓ and the other option dimmed, a
   real right-aligned user echo bubble ("继续跟进发布检查") appeared, the composer/status showed
   working with the single `✨` placeholder, and the schedule/HTML/gallery cards stayed inline
   (`06…`, `ax-05`). Host state persisted `pending: []`, one `pendingHistory` row and the real user
   message. The live model turn that started from the queued user message was closed while busy;
   its transient reply is intentionally excluded from evidence (no completion text is committed),
   and for the restart capture only that one transient reply was removed from the isolated state
   while the host-written `pendingHistory` and user echo were left untouched.
6. **Restart restoration**: closing and relaunching the same isolated data restored the selected
   dark-outline + ✓ card (other option dimmed/disabled), exactly one real user echo bubble, and the
   schedule/HTML/gallery/file cards with no pending replay (`07…`, `ax-06`).

Committed evidence: `docs/evidence/superbot-full-flow/rich-cards/*.png` (window-only captures) and
`docs/evidence/superbot-full-flow/rich-cards/ax/*.json` (sanitized interactive-only AX snapshots;
static text/text-field values omitted, no prompt/completion/thinking/credentials).

## Limitations and follow-up

- **Credential login card / modal and host encrypted credential storage are NEXT**, not implemented.
  The attachment schema is extensible: the host coordinator only emits known kinds today and the
  frontend parser skips unknown future kinds instead of failing the snapshot.
- Desktop evidence used a deterministic synthetic seed for the pending/card data (backend tests
  exercise the real producers with real SQLite/files; the desktop run exercised real host commands,
  real files, real schedule DB rows, real right-pane HTML webview and persisted restart state).
  A full-flow E2E that drives every producer through the real model remains a follow-up.
- The screenshot with the opened HTML page shows the isolated synthetic `file:///…/.tmp/…` path in
  the pane's address bar; no real user path is present.
- `read_session` attachments are derived only from files written by recognized write tools in the
  session project, newest 8; library imports or non-write-tool files are intentionally excluded.
- Pending choices have no time-based TTL; they expire only when the host no longer holds the item
  (already chosen/cleared). The UI renders that authoritative rejection as an expired card.
