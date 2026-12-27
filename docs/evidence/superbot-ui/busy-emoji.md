# Super Bot busy placeholder: operation emoji + dot cycle (U1)

Branch `feature/superbot-busy-emoji`, base `20e2ad3`. Implementation commit:
`2ee3d5c` (`[SUPERBOT-UI] Switch busy emoji by operation and cycle dots without bounce`);
this evidence document is committed separately. Scope is only the Super Bot busy
placeholder UI/CSS/tests/i18n evidence: no Rust, browser, notifications, Chat page or
GUI/real-model changes.

## Behavior

While `snapshot.enabled && snapshot.busy` after the latest user message and before any
assistant reply after it (and no read error), the existing assistant bubble title stays
separate and the placeholder renders exactly one emoji node plus one dots node, both
`aria-hidden="true"`. The only visible text is the emoji followed by the dots; the
existing `sb-sr-only` label `正在处理…` (`superbot.thinking` / `Working…`) is unchanged for
screen readers. No tool/action/search/thinking process text is visible. The placeholder
still disappears on the next assistant reply, settle (`busy:false`), disabled state or
snapshot read failure.

### Operation → emoji mapping (`frontend/src/pages/superbot/busyOperation.ts`)

| Operation | Emoji | Host-derived selection |
|---|---|---|
| thinking (no live task) | `🤔` | No live task (`completed`/`failed`/`stopped` tasks ignored) |
| browser | `🌐` | `kind === 'browser'` (kind wins over detail text) |
| subagent | `🤖` | `kind === 'subagent'` |
| approval | `⏳` | `status === 'awaiting_approval'`, or `approve`/`approval`/`审批`/`确认` keyword |
| meeting | `🎙️` | `meeting`/`record`/`audio`/`会议`/`录音` |
| schedule | `⏰` | `schedule`/`cron`/`calendar`/`预定`/`定时`/`提醒`/`日程` |
| memory | `🧠` | `memory`/`remember`/`persona`/`记忆`/`人设` |
| channel | `✉️` | `send`/`message`/`channel`/`mail`/`发送`/`渠道`/`邮件` |
| search | `🔍` | `search`/`query`/`find`/`grep`/`lookup`/`搜索`/`查找`/`查询`/`检索` |
| write | `✍️` | `create`/`edit`/`write`/`update`/`save`/`新建`/`编辑`/`保存`/`写入` |
| read/list | `📖` | `read`/`list`/`get`/`show`/`open`/`查看`/`读取`/`列出` |
| tool/action fallback | `🛠️` | Any other live action (e.g. `动作 delegate_to_bot`) |

Deterministic rules, all tested:

- Live tasks use the host's existing live statuses: browser `queued`/`running`; action
  and subagent `queued`/`running`/`awaiting_approval`.
- Selection tier across simultaneous live tasks: running browser > queued browser >
  running action > queued action > running subagent > queued subagent >
  `awaiting_approval`. Within a tier the newest host task wins: `createdAt` when both
  tasks carry a positive timestamp, otherwise the later host snapshot entry (the host
  appends new tasks).
- For the chosen task: `awaiting_approval` status selects `approval`; browser/subagent
  kinds own their emoji before any keyword; for action titles/details, keyword
  precedence is meeting > schedule > memory > channel > approval > search > write >
  read, then generic tool. ASCII keywords match on token boundaries (allowing plural
  `s`) so `动作 search_sessions` → `🔍`, `动作 create_bot` → `✍️`, `动作 list_models` →
  `📖`, `动作 create_schedule` → `⏰`, `动作 search_memory` → `🧠`, `动作 list_channels`
  → `✉️`, and a browser task with detail `browser-operator 第 3 步：snapshot 成功 · 读取页面`
  stays `🌐` instead of `📖`.
- Snapshot invalidation (`anvil://superbot-changed`) re-renders the placeholder and
  switches the emoji live (e.g. `🤔` → `🔍` → `🌐`).

### Dots cycle and reduced motion

- Four-frame ping-pong `busyDotsFrame(index)`: `.` → `..` → `...` → `..` → `.` → …
  (`BUSY_DOTS_FRAMES = ['.', '..', '...', '..']`), React interval every 400 ms
  (`BUSY_DOTS_INTERVAL_MS`). The interval starts only while the placeholder is shown,
  resets to `.` on show, and is cleared on reply/settle/failure/unmount.
- `prefers-reduced-motion: reduce` renders static `...` (`BUSY_DOTS_REDUCED`) and starts
  no dot interval. When `window.matchMedia` is absent, motion is treated as not reduced
  (dots cycle normally).
- CSS: the old thinking bounce keyframe and `will-change` are gone; `.sb-thinking-emoji`
  and `.sb-thinking-dots` have no animation, transform, translate, scale or rotate.
  `.sb-thinking-bubble` is inline-flex with a `0.15em` gap; `.sb-thinking-dots` has
  `min-width: 1.6em`, left alignment and `white-space: nowrap` to avoid width jitter.
  Existing user/assistant entrance and check-pop animations stay transform/opacity-only.
  The reduced-motion block sets `animation: none` for both thinking nodes, keeps choice
  `transition: none` and stream `scroll-behavior: auto`; only semantic color tokens are
  used.

## Automated verification

All commands were run in `frontend/` with exit codes and logs under ignored `.tmp/busy-emoji/`.
This worktree had no `frontend/node_modules`; the ignored local install was clone-copied
from an adjacent worktree with the identical base commit and identical
`frontend/package-lock.json` (sha1 `334081312b06f35972b9023f29a0bfdf24b49086`), with no
network installs and no tracked dependency changes.

| Command | Exit | Result | Log |
|---|---|---|---|
| `./node_modules/.bin/tsc -b` | 0 | clean | `tsc-2.log` (after test edits; `tsc-1.log` also 0) |
| `./node_modules/.bin/vite build` | 0 | built; only existing chunk-size advisory (main client 1,039.63 kB) | `vite-build-1.log` |
| `./node_modules/.bin/vitest run src/pages/superbot/__tests__ --maxWorkers=2` | 0 | **10 files, 106 tests passed** | `focused-2.log` |
| `./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **140 files, 1303 tests passed** (baseline 140 files / 1297 tests; +6 tests, all in `thinking.test.tsx`) | `full-1.log` |

`thinking.test.tsx` now covers: pure operation mapping/precedence and `busyDotsFrame`
(plus safe missing/reduced `matchMedia`); thinking emoji + exact dot sequence with fake
timers, visible-text/sr-only/no-process-text assertions and separate task card; timer
cleanup on reply and unmount; static `...` with zero dot interval under reduced motion;
live snapshot switching across all 11 operation families plus return to thinking; and
unchanged hide behavior (reply, settle, disabled, already answered, read failure). CSS
assertions require the old thinking bounce keyframe to be absent, no animation or
translate/rotate/scale on thinking emoji/dots, present `.sb-thinking-dots` rules,
truthful reduced-motion block, transform/opacity-only remaining keyframes and no raw
colors.

## Limitations

- No GUI/desktop or real model was launched for this task. Real desktop visual checking
  of emoji glyphs, dot pacing, alignment and reduced-motion appearance is left to the
  final E2E acceptance run.

---

## Follow-up 2026-12-27: reference-style pill with three CSS-animated dots

Status: this follow-up supersedes only the U1 text-dot cycling (`. .. ... .. .`),
`BUSY_DOTS_*` / JS interval behavior and the related reduced-motion JS branch above.
The operation emoji mapping, host-task selection rules and every other U1 acceptance
record above remain unchanged and valid as history.

Reference-driven change requested by user feedback: replace the busy placeholder's
text-dot cycling with a quiet rounded light-gray pill containing the current
operation emoji on the left and three separate dots behind it animated in CSS. The
reference fox is an icon example only; the pill still uses the operation-derived
emoji from `busyOperationEmoji` (`🤔`/`🔍`/`🌐`/`🤖`/`📖`/`✍️`/`⏳` …).

### Behavior after follow-up

- `frontend/src/pages/superbot/busyOperation.ts`: `busyOperation`, `busyOperationEmoji`
  and the emoji map are unchanged. The obsolete text-frame exports
  (`BUSY_DOTS_FRAMES`, `BUSY_DOTS_INTERVAL_MS`, `BUSY_DOTS_REDUCED`, `busyDotsFrame`)
  and the then-unused `prefersReducedMotion` helper were removed; the header comment
  now describes CSS dots.
- `frontend/src/pages/superbot/SuperbotPage.tsx`: removed the dot index state, the
  interval effect and all dot-frame imports. `sb-thinking-dots` now renders exactly
  three `<span className="sb-thinking-dot" aria-hidden="true" />` children next to the
  `.sb-thinking-emoji` node and the unchanged `sb-sr-only` label (`正在处理…` /
  `Working…`). `data-testid="superbot-thinking-placeholder"`, `role="status"`,
  no-process-text behavior and emoji switching stay unchanged. Visible text is the
  emoji only, with no punctuation characters.
- `frontend/src/pages/superbot/superbot.css`: `.sb-thinking-bubble` is styled as a
  quiet pill with the existing `var(--surface-2)` surface background inherited from
  `.sb-bubble-assistant`, `border-radius: var(--r-full)`, centered emoji + dots and
  compact padding; the emoji and bubble do not bounce or float. `.sb-thinking-dots`
  is inline-flex, centered with an even `var(--space-2)` gap. `.sb-thinking-dot` is a
  6px round dot in `var(--muted)` with
  `animation: sb-thinking-dot-pulse 1.2s var(--ease-standard) infinite`; the three
  dots are staggered via `:nth-child(1/2/3)` delays `0s` / `0.15s` / `0.3s`.
  `@keyframes sb-thinking-dot-pulse` changes only `opacity` and `transform`; no
  `will-change`, no raw colors and no layout shift. The
  `@media (prefers-reduced-motion: reduce)` block sets `animation: none` for
  `.sb-thinking-dot`, so all three dots stay visible and static.
- `frontend/src/pages/superbot/__tests__/thinking.test.tsx`: updated to the new
  contract. Tests cover three separate dot spans (aria-hidden, empty text), visible
  emoji-only text with punctuation gone, live emoji switching across all operation
  families, hide on next assistant reply / settle / disabled / already answered /
  snapshot read failure, and CSS assertions for pill styling, staggered infinite
  transform/opacity-only keyframes, reduced-motion `animation: none`, absent
  `will-change` and no raw colors. The old text-cycling and interval-timer tests were
  removed (no JS timer is required now). Existing emoji classification/priority tests
  are unchanged.

### Automated verification (2026-12-27)

| Command | Exit | Result |
|---|---|---|
| `npm --prefix frontend test -- src/pages/superbot/__tests__/thinking.test.tsx` | 0 | 1 file, 7 tests passed (run twice) |
| `npm --prefix frontend test -- src/pages/superbot/__tests__` | 0 | 11 files, 138 tests passed |
| `npm --prefix frontend test` | 0 | 142 files, 1348 tests passed |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` clean; only existing chunk-size advisory (main client 1,042.01 kB) |
| `git diff --check` | 0 | clean |

No new dependencies, no backend changes, no prompt/credentials in this evidence.

### Limitations

- Same as U1: no GUI/desktop or real model was launched for this follow-up. Real
  desktop visual checking of pill radius, emoji/dot alignment, dot pacing and
  reduced-motion appearance is left to the final E2E acceptance run.
