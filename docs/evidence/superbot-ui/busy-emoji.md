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
