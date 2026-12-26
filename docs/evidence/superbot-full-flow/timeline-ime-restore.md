# Super Bot strict chronological timeline, generic non-blocking cards, IME guard and exact restoration (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated`, branch `feature/superbot-isolated`, base `3b26ee7` (secure credential storage committed).

## Commits

| Commit | Scope |
|---|---|
| `f624eef` | `[SUPERBOT-CORE] Add timeline anchors/timestamps and generic free-text pending guidance` — persisted anchor/timestamps for approvals/tasks, generic prompt instruction that free-text answers may resolve pending via `clear_pending` (options are optional shortcuts, no text-matching heuristics), IPC contract update, coordinator tests in `tests.rs` |
| `51b7561` | `[SUPERBOT-UI] Order timeline chronologically with non-blocking generic cards` — new `frontend/src/pages/superbot/timeline.ts` generic timeline ordering, `SuperbotPage` uses it for messages/assistant bubbles/pending+approval cards/tasks+attachments/echoes, no hardcoded card-type logic, tests `timeline.test.tsx` |
| `d1ab7f1` | `[SUPERBOT-UI] Guard IME composition in Superbot composer` — compositionstart/end ref + `isComposing` + `keyCode 229` + submit guard, `ime.test.tsx` |

No new dependencies, no ACL/permission changes, no Rust/API changes outside Superbot state/prompt and frontend Superbot page/modules. `.qa/` untouched.

## Behaviour

- Timeline ordering uses host-supplied timestamps/anchors/order for all items; approvals now carry `anchorMessageId`/`createdAt`, tasks carry `anchorMessageId`/`createdAt` (backward-compatible serde defaults). Unresolved pending/approval cards remain anchored to the assistant reply that created them and do not jump to newer replies; a new user reply always appears after existing cards/tasks. Anchorless old cards fall back deterministically by timestamps/insertion order.
- Confirmation/choice/approval cards are non-blocking: composer stays enabled, users may freely type, ignore, or select later; free text goes through the normal `send` path. The coordinator prompt tells the main Bot that a user's plain-text reply may answer a pending decision and to call `clear_pending` for the real id rather than requiring option clicks; host/prompt logic contains no hardcoded option-text/keyword matching. Side-effect approvals still require trusted-UI `decide`.
- IME: Enter during composition (`compositionstart/end`, `isComposing`, keyCode 229) never sends or clears the draft; normal Enter / Ctrl+Enter after composition sends. `ChatPage` already had its existing guard and was not modified.
- Refresh/re-entry/restart rehydrate from the host snapshot: messages, pending/pendingHistory selected cards + real echoes, approval/approvalHistory selected cards + echoes, tasks/attachments, credential saved state, followups/system records, and sidebar tabs; no duplicate cards or invented echoes. Unfinished pending approvals remain memory-only by existing security design and are not replayed after restart.

## Validation (macOS arm64)

Frontend in `frontend/` (coordinator final rerun; logs under ignored `.tmp/superbot-timeline/coordinator-final/`):

| Command | Exit | Result |
|---|---|---|
| `./node_modules/.bin/tsc -b` | 0 | ok |
| `./node_modules/.bin/vite build` | 0 | ok |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` | 0 | 9 files / 85 tests passed |
| `./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **136 files / 1254 tests passed** (baseline before this slice 134 / 1246; +2 files, +8 tests, no deletions/weakening) |

Rust (recorded by implementation run; logs `.tmp/superbot-timeline/cargo-*.log`):

| Command | Exit | Result |
|---|---|---|
| `cargo test --locked --offline -p anvil --lib superbot` | 0 | **119 passed / 4 ignored** |
| `cargo test --locked --offline -p anvil --lib` | 0 | **518 passed / 11 ignored** |
| `cargo test --locked --offline -p anvil --test host_contract` | 0 | **32 passed** |
| `cargo check --locked --offline -p anvil` / `cargo build --locked --offline -p anvil` | 0 | ok |

New tests cover: chronological interleaving of messages/tasks/cards/echoes; user free-text reply below pending/approval cards; unresolved approval not moving after a later assistant reply; generic pending without hardcoded options/text; free-text pending resolution with `clear_pending`; IME composition Enter/keyCode 229/form-submit guard and normal send; remount/route-reentry/restart restoration without duplicates or loss; attachments/credential saved state restoration.

## Real desktop evidence (agent-desktop, isolated)

Isolated app/data under ignored `.tmp/superbot-timeline/`, schema-1 staged Pi 1.8.0 bundle, local magpie `auto/deepseek-v4.1-flash` config, `/superbot`; no real `~/.anvil`, `~/.pi`, `/Applications/Anvil.app`, accounts, or credentials touched. Own app PIDs closed; process scan clean after run.

Committed window-only screenshots and sanitized AX snapshots under `docs/evidence/superbot-full-flow/timeline-ime-restore/`:

- `01-synthetic-selected-chronology-window.png` + `ax/ax-01-selected-chronology.json`: chronological ordering with selected cards and echoes.
- `02-synthetic-route-reentry-restored-window.png` + `ax/ax-01b-route-reentry.json`: leaving and re-entering `/superbot` restores the same history.
- `03-synthetic-restart-restored-window.png` + `ax/ax-01c-restart-restored.json`: restart restoration.
- `04-synthetic-unresolved-pending-free-reply-window.png` + `ax/ax-02-unresolved-pending-free-reply.json`: free-text reply while pending card exists stays below the card and card stays in place.
- `05-synthetic-attachments-before-window.png` / `06-synthetic-attachments-restart-restored-window.png` + AX: task/attachment cards preserved across restart.
- `ax-real-01..05`: real-model-created cards, free reply, rejected echo, route re-entry, and restart restoration AX snapshots.

Screenshots contain only synthetic isolated UI text; AX JSON is redacted; no prompt/completion/thinking/credentials are committed.

## Limitations / follow-up

- IME guard is verified by focused jsdom tests and deterministic handler tests; a physical macOS/Windows Chinese IME desktop automation run was not available with agent-desktop, so that remains a manual/real-device check.
- Real desktop screenshots are light theme; dark theme uses semantic tokens covered by CSS tests.
- Pending approvals (undecided) are intentionally not persisted across app restart to prevent replay; their task records are marked interrupted and history stays readable. Persisted selected histories and real user messages restore exactly.
- Existing bounded message/task caps (200/100) remain; no paging/archive policy was added in this slice.
- Full browser-native subagent architecture and inline schedule card edit optimization are separate follow-up tasks.
