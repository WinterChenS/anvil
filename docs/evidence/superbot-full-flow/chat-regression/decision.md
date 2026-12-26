# CHAT-MODEL-CONTEXT-01 regression + compaction + ordinary Agent browser rail (real macOS desktop, real models)

Date: 2026-12-26 (UTC+8) · Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` (branch `integration/pi-superbot-candidate`)
Integration base HEAD at test start: `ae94263` (`[CHAT-MODEL-CONTEXT-01] Merge context refresh fix into integration candidate`)
Fix commit found in this run: `67cf70d` (`[CHAT-MODEL-CONTEXT-01] Show an opened conversation's bound model in the picker`)
Evidence dir: `docs/evidence/superbot-full-flow/chat-regression/` · Raw ignored local logs/raw AX: `.tmp/chat-regression/`

Scope: real desktop UI regression of the model-switch context refresh fix on legacy `/chat`, with a real local magpie endpoint (`http://127.0.0.1:3425/v1`) and the bundled Pi runtime (`bundle-final`: Pi 1.11.0, Node 24.16.0). Model A is `auto/deepseek-v4.1-flash` (catalog 1,000,000 window); model B is `auto/gpt-6.1-sol`, requested from the real endpoint with a **test-only isolated small window override** (5,000 tokens / maxTokens 1,000) plus **test-only isolated compaction threshold override** (`reserveTokens: 1000`, `keepRecentTokens: 1000`) to make real Pi auto-compaction deterministic and fast. No fixture/mock provider, no model/env substitution, no product config change. All app data, Pi agent dir, WebView data, HOME/TMPDIR and workspace were isolated under `.tmp/chat-regression/run1/`; `/Applications/Anvil.app`, real `~/.anvil`, `~/.pi`, PATH Pi/nvm/global npm, real accounts/credentials, notification center and unrelated windows were not touched. One GUI instance at a time. No merge, push, tag or install.

## 0 · Result summary

| Scenario | Result | Observed evidence |
|---|---|---|
| 1. Baseline real A turn on blank `/chat`; picker shows A; gauge 1M; real Pi child uses A; transcript/usage/draft | **PASS** | `ax-01-blank.json`, `ax-02-baseline-A-turn.json`, `metadata.json` (`pi_children` pid 37824, JSONL assistant A) |
| 2. Switch A→B on existing conversation **without leave/send**; gauge window/denominator becomes B (5K) with same used tokens; draft+transcript preserved; DB model B; toast; switch back B→A and A→B again | **PASS** | `ax-03-after-switch-A-to-B.json`, `ax-04-after-switch-back-A.json`, `ax-05-switch-A-to-B-again.json`; gauge table §2; `screenshots/01,02` |
| 3. Next real request under B uses real model B, same native session, no rebuild; reply/gauge/usage updated | **PASS** | `ax-06-next-request-B.json`, `screenshots/03`, monitor child pid 38830 `--model auto/gpt-6.1-sol --session-id anvil-1798300282963`, JSONL assistant B |
| 4. Compaction governed by the switched model window: under A no compaction at 22,729 tokens (> B window/threshold); after switch A→B gauge 5K · 100%; next real prompt under B triggers real Pi auto-compaction using B window; used drops 22,729→14,899; next B turn still B; manual `/compact` observed skipped `too_small` | **PASS** | `ax-07`..`ax-12`, `screenshots/04`..`09`; compaction events §3; `metadata.json` `compaction_observations` |
| 5. Draft/transcript reload/restart restore; bound-model window; compaction rows; no duplicate session/messages; picker shows bound model | **PASS after fix** (real bug found pre-fix) | Bug pre-fix picker showed A while DB/gauge bound B (`ax-13`); fixed in `67cf70d` + new test; post-fix restart re-verified picker B selected, gauge 5K 14,917, rows restored (`ax-14`, `ax-15`, `screenshots/11,12`) |
| 6. Ordinary Agent `/chat` right-rail browser/tabs regression (loopback synthetic pages, no persistent pointer overlay) | **PASS** | `ax-16`..`ax-20`, `screenshots/13`..`17`, fixture metadata log `/start` + `/second`, app `browser: page` log; no `#__anvil_action` in AX/screenshots |
| 7. Full regression after merge + fix | **PASS** | frontend tsc/vite exit 0; vitest **141 files / 1315 tests passed** (was 1314 + 1 new test); Rust workspace **1293 passed / 0 failed / 47 ignored**; browser runtime check exit 0 (§5) |
| Optional `/superbot` entry quick check | **NOT_RUN** | optional per brief; frontend-only fix does not touch Superbot source and full frontend tests include Superbot suites |
| Windows 10 22H2 / macOS x64 / Linux / real user accounts/credentials | **NOT_RUN** | out of scope / forbidden on this host |

## 1 · Environment, build and isolation

- Host: macOS 15.4.1 arm64, unlocked GUI session, `agent-desktop` 1.0.2 (tool 2.5). Exactly one app instance per run; stopped and verified gone before evidence.
- Real endpoint precheck: `GET http://127.0.0.1:3425/v1/models` → HTTP 200. A: `auto/deepseek-v4.1-flash` context_window 1,000,000, max_output_tokens 384,000, reasoning true. B: `auto/gpt-6.1-sol` real endpoint context_window 922,000, max_output_tokens 128,000, reasoning true (recorded in `endpoint-models.json`).
- Frontend built from integration HEAD (`ae94263`) before fix: `./node_modules/.bin/tsc -b` exit 0, `./node_modules/.bin/vite build` exit 0 (`dist/index.html` sha256 `39a36238…99d8`); rebuilt after fix `67cf70d`: tsc exit 0, vite exit 0 (`dist/index.html` sha256 `299d3752…6961`). Temp copy under `.tmp/chat-regression/dist`.
- Rust host built from integration HEAD into isolated temp target copy:
  `CARGO_TARGET_DIR=<worktree>/.tmp/chat-regression/target RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` → exit 0 (`Finished dev profile in 19.49s`); binary sha256 `8f858a9a…3073`. No Rust source change was needed in this run.
- Temp `.app` wrapper `.tmp/chat-regression/AnvilChatReg.app` (`Contents/MacOS/anvil` copied debug binary + minimal `Info.plist` `CFBundleName AnvilChatReg`, `CFBundleIdentifier local.anvil.chatregression.pi-superbot`). `/Applications/Anvil.app` untouched. No runtime-mode file → legacy default `/chat`; no gate patch.
- Bundled Pi (read-only): `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final` schema 2, Pi 1.11.0, Node 24.16.0 (`bundle-manifest.json`). App log: `pi: bundled 1.11.0 (node 24.16.0)`; no bundled-unavailable error.
- Isolated config `run1/data/models.json`: provider `magpie`, baseUrl `http://127.0.0.1:3425/v1`, api `openai-completions`, literal local dummy key (not recorded), models:
  - A `auto/deepseek-v4.1-flash`: contextWindow 1,000,000, maxTokens 384,000, reasoning true, input `["text"]`.
  - B `auto/gpt-6.1-sol`: **isolated test-only** contextWindow 5,000, maxTokens 1,000, reasoning true, input `["text"]`. Real endpoint requests still use the real `auto/gpt-6.1-sol` model; only the declared catalog window is reduced. The real endpoint's B window is 922,000.
- `run1/data/settings.json`: `defaultProvider magpie`, `defaultModel auto/deepseek-v4.1-flash`, `defaultThinkingLevel medium`, plus **isolated test-only** `compaction: {enabled:true, reserveTokens:1000, keepRecentTokens:1000}` so B window 5,000 gives threshold 4,000 and keep-recent 1,000 (Pi defaults are reserveTokens 16,384 / keepRecentTokens 20,000). Not product config.
- Catalog discovery populated `catalog.sqlite` from isolated `models.json` without manual seed: `pi | auto/deepseek-v4.1-flash | discovered | enabled=1 | is_default=1 | 1000000/384000`; `pi | auto/gpt-6.1-sol | discovered | enabled=1 | is_default=0 | 5000/1000`.
- Launch env: `env -i HOME=<tmp>/run1/home TMPDIR=<tmp>/run1/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin ANVIL_DATA_DIR=<tmp>/run1/data ANVIL_WEBVIEW_DATA_DIR=<tmp>/run1/webview ANVIL_FRONTEND_DIST=<tmp>/dist ANVIL_BUNDLED_PI_DIR=<bundle-final> ANVIL_INITIAL_URL=/chat <temp app>/Contents/MacOS/anvil`. Window `w-50706` (first run), `w-50723` (pre-fix restart), `w-50737` (post-fix restart), all 1180x820 after `focus-window`.

## 2 · Gauge observations (exact AX aria-label)

| Stage | Window | Used | Displayed % | Evidence |
|---|---|---|---|---|
| Blank `/chat`, model A default | `1M` | — | 0% (`按 1M 模型窗口估算`) | `ax-01` |
| After baseline real turn A | `1M` | 7,063 | 1% | `ax-02` |
| After switch A→B, no send/leave | `5K` | 7,063 | 100% (clamped; ratio 141%) | `ax-03` |
| After switch back B→A | `1M` | 7,063 | 1% | `ax-04` |
| After switch A→B again | `5K` | 7,063 | 100% | `ax-05` |
| After next real request under B | `5K` | 10,781 | 100% | `ax-06` |
| After A long prompt 1 | `1M` | 10,993 | 1% | raw `ax-22` |
| After A long prompt 2 | `1M` | 14,905 | 1% | raw `ax-24` |
| After A long prompt 3 | `1M` | 18,817 | 2% | raw `ax-33` |
| After A long prompt 4 settled (no compaction under A) | `1M` | 22,729 | 2% | `ax-07` |
| Switch A→B (key test, before send) | `5K` | 22,729 | 100% (ratio 455%) | `ax-08` |
| Auto-compaction running card | `5K` | 22,729 | 100% | `ax-09` |
| Auto-compaction done card (before turn end) | `5K` | 22,729 | 100% | `ax-10` |
| After B turn with auto-compaction completed | `5K` | **14,899** | 100% | `ax-11` |
| Switch B→A post-compaction | `1M` | 14,899 | 1% | raw `ax-53` |
| Back to B before manual `/compact` | `5K` | 14,899 | 100% | raw `ax-56` |
| Manual `/compact` under B (skipped `too_small`) | `5K` | 14,899 | 100% | `ax-12` |
| Post-compaction real B turn | `5K` | 14,917 | 100% | raw `ax-63` |
| Before restart with draft typed | `5K` | 14,917 | 100% | raw `ax-65` |
| Restart **before fix** (bug: picker showed A) | `5K` | 14,917 | 100% | `ax-13` |
| Restart **after fix** (picker shows B) | `5K` | 14,917 | 100% | `ax-14`, `ax-15` |

Gauge template (zh-CN): `上下文 {window} · {percent}% · 已用 {used} / {window} tokens`; `ContextRing` clamps the displayed percentage to 100% when used exceeds the test window (`data-percent="100.0"`), while the aria-label still prints exact used/window tokens and ratio in title math. `5K` label comes from `Math.round(5000/1000)`.

## 3 · Scenario observations

### 3.1 Baseline A turn (scenario 1) — PASS
- Blank `/chat` picker default A (`pi · auto/deepseek-v4.1-flash DeepSeek V4.1 Flash` selected in menu), gauge `上下文 1M · 0% · 按 1M 模型窗口估算`.
- Typed a 10-char quote-free synthetic prompt (typing via `agent-desktop --headed type`; text committed), clicked `发送`; app log `session: pi-1798300282963-0 turn completed in 5698 ms (3 events)`.
- Monitor captured child pid 37824: `--mode rpc --session-id anvil-1798300282963 --session-dir <isolated> --model auto/deepseek-v4.1-flash --exclude-tools ask_question --no-approve` (+ product append-system-prompt; no prompt text in args; prompt travels over stdin).
- Isolated Pi JSONL assistant metadata: `provider=magpie, model=auto/deepseek-v4.1-flash, stopReason=stop, usage input=7060 output=3 cacheRead=0 totalTokens=7063`; 1 text part 2 chars. `sessions.sqlite` 1 session `pi-1798300282963-0` model A, 1 run completed, messages 1 user (10 chars) + 1 assistant (2 chars).
- Usage line: `用量：输入 7.1k · 输出 3 tokens`; gauge `上下文 1M · 1% · 已用 7,063 / 1M tokens`.

### 3.2 Switch A→B without send/leave, and back/forth (scenario 2) — PASS
- Typed synthetic draft (10 chars) into composer; verified committed. Pre-switch gauge `1M · 1% · 已用 7,063 / 1M tokens`.
- Opened model picker (options: default Bot A, `pi · auto/deepseek-v4.1-flash`, `pi · auto/gpt-6.1-sol`), selected `pi · auto/gpt-6.1-sol GPT-6.1 Sol`. No message sent, no page left (`R0-05 chat · /chat` marker still present, same window/session/transcript).
- Within 0.54 s settled gauge became **`上下文 5K · 100% · 已用 7,063 / 5K tokens`**; draft still in composer; transcript/usage line unchanged; toast `已切换模型：这条会话的下一条消息会使用新模型。`; `sessions.sqlite` session model became `auto/gpt-6.1-sol`, `runs` still 1, `native_id` unchanged; monitor captured one bounded stats child pid 38594 with `--model auto/gpt-6.1-sol`, same session id; no Pi turn/send/rebuild (no `turn completed` log, no run).
- Reopened picker and selected A: gauge back to `1M · 1% · 已用 7,063 / 1M tokens`, draft preserved, toast success, DB model A. Selected B again: gauge `5K · 100% · 7,063/5K`, draft preserved, toast again, DB model B. No error/warn/unavailable lines in app log.

### 3.3 Next real request under B (scenario 3) — PASS
- Sent the preserved 10-char synthetic draft under B. Monitor captured child pid 38830: `--mode rpc --session-id anvil-1798300282963 --model auto/gpt-6.1-sol` (bundled Node + Pi 1.11.0 CLI), same native session, no session rebuild; post-turn stats child pid 38872 model B.
- App log `turn completed in 6629 ms (11 events)`; usage line 2: `用量：输入 10.8k · 输出 13 tokens`; gauge `上下文 5K · 100% · 已用 10,781 / 5K tokens`.
- Pi JSONL same file, next assistant metadata `provider=magpie, model=auto/gpt-6.1-sol, stopReason=stop, input=10768 output=13 totalTokens=10781`, 1 text part 11 chars; DB model B, runs 2 completed, messages 2 user + 2 assistant. No compaction entry/card at this point (conversation message content still tiny relative to keep-recent).

### 3.4 Compaction follows switched model window (scenario 4, key) — PASS
- **Accumulation under A (1M window)**: switched B→A (gauge 1M, used 10,781), sent four long synthetic quote-free prompts (each 25,223 chars synthetic repeated neutral line typed in 3 chunks because `agent-desktop type` max is 10,000 chars/call; 3 chunks appended correctly). Button/typing quirk only; no product issue.
  - Turn timings: 6,660 ms / 9,185 ms / 7,027 ms / 3,706 ms; usage lines `输入 11k（缓存 6.9k）`, `14.9k（缓存 10.8k）`, `18.8k（缓存 14.8k）`, `22.7k（缓存 18.7k）`; gauge progressed 10,993 → 14,905 → 18,817 → **22,729 / 1M**.
  - **No automatic compaction under A**: JSONL `compaction` entries = 0; no compaction card in transcript; ledger compacted events = 0; window stayed `1M`. 22,729 tokens is far above B's test window 5,000 / threshold 4,000 (and far below A's threshold 999,000).
- **Switch same conversation A→B, no send/leave**: gauge immediately `5K · 100% · 已用 22,729 / 5K tokens`; toast success; DB model B; runs still 6; JSONL compaction entries still 0; no compaction card/child; model window denominator is B's catalog 5,000 (not pre-switch 1M). `screenshots/05`.
- **Next real prompt under B triggers real Pi auto-compaction using B's window**:
  - Typed a 10-char synthetic prompt and clicked `发送`. At 0.44 s the transcript showed running status `上下文接近上限，正在自动压缩` (`ax-09`, `screenshots/06`). At 12.68 s it became `上下文已自动压缩` with detail `约 22.7k → 11.2k tokens，这一轮接着继续` (`ax-10`, `screenshots/07`). Turn completed at 16,554 ms (`session: pi-1798300282963-0 turn completed in 16554 ms (5 events)`), no retry/error/unavailable lines.
  - Ledger events (`sessions.sqlite`): `compacted` start `{auto:true,phase:"start",reason:"threshold"}`; `compacted` end `{aborted:false,auto:true,phase:"end",reason:"threshold",tokensAfter:11169,tokensBefore:22729,willRetry:false}`.
  - Pi JSONL: real compaction entry appended before the B assistant reply: `tokensBefore:22729`, `firstKeptEntryId` present, summary length 979 chars (not recorded), usage `input=12189 output=208 cacheRead=4096 totalTokens=16493`; then assistant metadata `provider=magpie, model=auto/gpt-6.1-sol, stopReason=stop, totalTokens=14899` (no thinking text).
  - Gauge after turn: **`上下文 5K · 100% · 已用 14,899 / 5K tokens`** (dropped 22,729 → 14,899; window remained 5K); usage line `用量：输入 14.9k · 输出 5 tokens`; transcript keeps all prior exchanges + compaction card; DB runs 7 completed, 1 session, 1 native id. `ax-11`, `screenshots/08`.
  - Model/window attribution: the compaction was emitted by the Pi child for this B-bound turn (host DB `model=auto/gpt-6.1-sol`; Pi `_checkCompaction` compares the last assistant usage against the *current* model's `contextWindow` 5,000 and the isolated threshold 4,000; compaction entry and the following assistant message in the same Pi JSONL report model B; no compaction occurred under A at the same token count). The exact compaction-turn child args were not captured by the process monitor (monitor sampling stalled in `lsof` mid-run — see limitations); captured children include manual `/compact` child pid 41922 model B and the subsequent real B turn child pid 42439 model B.
- **Optional manual `/compact` under B**: switched back to A then B (gauge 1M 14,899 then 5K 100% 14,899); typed `/compact` and sent. UI showed `无需压缩` + `当前上下文还不到需要压缩的体量，pi 没有改动任何内容。`; ledger appended `{compaction:"skipped",reason:"too_small",kept:14}`; gauge unchanged 14,899 / 5K; Pi JSONL compaction entries stayed 1. Monitor captured compact child pid 41922 `--mode rpc --session-id anvil-1798300282963 --model auto/gpt-6.1-sol` (+ stats child 41929 model B), proving the manual compact path launches Pi with bound model B; Pi declined because after the earlier compaction only the kept turn remains before the kept boundary. Recorded honestly as observed (`ax-12`, `screenshots/09`).
- **Next real request after compaction still uses B**: sent 10-char prompt; monitor child pid 42439 `--model auto/gpt-6.1-sol --session-id anvil-1798300282963`; app log `turn completed in 6075 ms (3 events)`; gauge `5K · 100% · 已用 14,917 / 5K tokens`; usage `用量：输入 14.9k（缓存 14.9k）· 输出 5 tokens`; Pi JSONL assistant model B totalTokens 14,917, compaction entries still 1. `raw ax-63`, `screenshots/03` was the earlier scenario-3 turn; post-compaction screenshot in raw.

### 3.5 Draft/transcript/reload/restart restore (scenario 5) — PASS after real bug fix
- Before restart: typed a synthetic 8-character draft, verified in composer with gauge 5K 14,917 and compaction rows; `screenshots/10`.
- Terminated own app PID 37502, verified `APP_NOT_FOUND`, relaunched same isolated data + same dist:
  - **Bug found (pre-fix)**: the conversation auto-opened with gauge `5K · 100% · 已用 14,917 / 5K tokens`, DB session model `auto/gpt-6.1-sol`, transcript 17 messages / 8 usage lines / compaction rows restored, but the model picker offered **DeepSeek V4.1 Flash (A) as selected** (`ax-13-restart-picker-before-fix.json`). Cause: `useChatSession` initialized `model` to the catalog default and never re-adopted the opened conversation's stored `runtimeId/model`.
  - Fix commit `67cf70d`: added an effect in `frontend/src/chat/useChatSession.ts` that adopts the open session's bound model choice once it exists in the catalog (also when catalog arrives after detail); new regression test in `frontend/src/pages/chat/__tests__/contextSwitch.test.tsx` (`shows the conversation bound model when an existing conversation is opened`). Fail-first: vitest exit 1 (1 failed / 11 passed) before fix; exit 0 (12 passed) after fix. Rebuilt frontend dist (`299d3752…`), copied to temp dist, restarted app (PID 46372, window `w-50737`).
  - **Post-fix re-verification**: conversation restored with model picker **B selected** (`pi · auto/gpt-6.1-sol GPT-6.1 Sol` states `focused,selected`, `ax-14`), gauge `上下文 5K · 100% · 已用 14,917 / 5K tokens` (no 1M denominator), 8 usage lines, compaction rows `上下文已自动压缩 / 约 22.7k → 11.2k tokens，这一轮接着继续` and `无需压缩 / 当前上下文还不到需要压缩的体量，pi 没有改动任何内容。` restored (`ax-15`), `sessions.sqlite` still 1 session id `pi-1798300282963-0` model B native id unchanged, 17 messages, 8 runs, 3 compacted events (2 threshold start/end + 1 skipped) — no duplicate messages or sessions. Observed: WebView form restoration also kept the synthetic draft after restart; reported as observation only, not claimed as a draft-persistence contract.

### 3.6 Ordinary Agent `/chat` browser/rail/tabs non-regression (scenario 6) — PASS
- Fixture: local loopback Python stdlib server `127.0.0.1:18476` (metadata-only log; synthetic pages `/start` with heading + link `进入第二页`, `/second` with heading). No external sites.
- On `/chat` with an existing conversation, opened right rail via `右侧面板`: rail tablist (`浏览器/输出物 0/引用 0/执行`), `新建标签页`, back/forward/reload, address field and empty browser state rendered (`ax-71`, `screenshots/13`).
- Clicked `新建标签页` → new tab `未命名页面` with `about:blank`; focused the address field, cleared `about:blank` (headless `clear` needed a prior `focus`; host input quirk, not a product issue), typed `http://127.0.0.1:18476/start` + Enter → fixture log `GET /start 200`; tab title became `Chat Regression Rail Start`, address bar `http://127.0.0.1:18476/start`, native child WebView loaded heading `右栏浏览器回归起始页` (`ax-79`, `screenshots/14`).
- Clicked in-page link `进入第二页` through accessibility/active-tab path → fixture log `GET /second 200`; tab title `Chat Regression Rail Second`; address bar `http://127.0.0.1:18476/second`; page heading `右栏浏览器回归第二页`; app log `browser: page http://127.0.0.1:18476/second`. (`ax-81`, `screenshots/15`.)
- Tab lifecycle: created second tab, navigated to `/start` (fixture `GET /start 200`); selected first tab → address `/second`; selected second tab → address `/start`; closed second tab via `关闭标签页 Chat Regression Rail Start` → one tab `Chat Regression Rail Second` remains selected, address `/second` (`ax-86`..`ax-88`, `screenshots/16`; app log `browser: page` transitions).
- Switched rail tabs `输出物/引用/执行` and back `浏览器`: empty-state copy rendered for each, browser address retained `/second`. No error lines.
- Pointer overlay check: no `#__anvil_action` / `anvil_action` element in any AX snapshot; ordinary path showed no persistent pointer overlay in window screenshots. Automated `node scripts/browser-runtime-check.mjs` exit 0 covers default pointer auto-hide vs persistent behavior, and Rust browser tests passed in workspace suite. (Native child WebView AX can expose page trees from both open tabs; active tab was proven by address bar, app log, fixture log and screenshots.)
- After fix rebuild, repeated quick smoke on restored app: new tab + `/start` → fixture `GET /start 200`, heading `右栏浏览器回归起始页`, tab strip worked, no `__anvil_action` (`ax-20`, `screenshots/17`).

## 4 · Real model metadata confirmation (no content committed)

- Exactly one provider (`magpie`) with two models; no fixture/mock provider or env override. Endpoint HTTP 200 recorded in `endpoint-models.json`; all model/compaction/summarization calls were real HTTP requests to `127.0.0.1:3425/v1` (Pi JSONL assistant metadata `provider=magpie` for both models; monitor saw bundled Pi CLI RPC children).
- 8 Pi JSONL assistant messages (metadata only): A (7063), B (10781), A (10993), A (14905), A (18817), A (22729), B (14899 after compaction), B (14917). `model_change` entry remains initial A; per-turn model is carried in assistant message metadata and captured `--model` RPC args.
- 1 Pi JSONL compaction entry (`tokensBefore 22729`, summary length 979 chars not recorded, usage totalTokens 16493) inserted between the last A turn and the first B reply after compaction; ledger events start/end `threshold` tokensBefore 22729 tokensAfter 11169.
- Sanitized process monitor children (flags only): baseline A pid 37824; A→B stats pid 38594; next B turn pid 38830 + stats 38872; B→A stats 39032; A long 1/2 pids 39241/39521 + stats 39285/39578; switch-to-A-after-compaction stats 41238; manual compact B pid 41922 + stats 41929; post-compaction B turn pid 42439. All tied to session `anvil-1798300282963`; all model/context/compact children used `--mode rpc`, `--exclude-tools ask_question`, and A or B as expected.
- Committed AX JSON is sanitized: synthetic prompt/draft/assistant text replaced by `<redacted N chars>` placeholders (including full-field placeholders for AX-ellipsized long text); no prompt/completion/thinking/summary/credential text in `metadata.json`, AX, logs or `decision.md`. Screenshots are window-only captures of the isolated app showing synthetic content/metadata only.

## 5 · Commands / exit codes / test counts

| Command | Exit | Result |
|---|---|---|
| `cd frontend && ./node_modules/.bin/tsc -b` (before fix) | 0 | clean |
| `cd frontend && ./node_modules/.bin/vite build` (before fix) | 0 | built; `dist/index.html` `39a36238…99d8` |
| `CARGO_TARGET_DIR=$PWD/.tmp/chat-regression/target RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` | 0 | `Finished dev profile in 19.49s`; binary sha256 `8f858a9a…3073` |
| `cd frontend && ./node_modules/.bin/vitest run src/pages/chat/__tests__/contextSwitch.test.tsx --maxWorkers=4` (fail-first before fix) | 1 | 1 failed / 11 passed (new bound-model picker test fails) |
| `cd frontend && ./node_modules/.bin/vitest run src/pages/chat/__tests__/contextSwitch.test.tsx --maxWorkers=4` (after fix) | 0 | 12 passed / 12 |
| `cd frontend && ./node_modules/.bin/tsc -b` (after fix) | 0 | clean |
| `cd frontend && ./node_modules/.bin/vite build` (after fix) | 0 | built; `dist/index.html` `299d3752…6961` |
| `cd frontend && ./node_modules/.bin/vitest run --maxWorkers=4` | 0 | **141 files passed / 1315 tests passed** (baseline 1314 + 1 new regression test) |
| `node scripts/browser-runtime-check.mjs` | 0 | `{"ok":true,...}` fill/storage/dialog/redaction + default pointer assertions |
| `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace` | 0 | **1293 passed / 0 failed / 47 ignored** across workspace targets (matches merge baseline) |
| Endpoint precheck `GET http://127.0.0.1:3425/v1/models` | HTTP 200 | A 1,000,000/384,000; B 922,000/128,000 real |
| Cleanup checks (kill own PIDs, `list-windows --app AnvilChatReg`, process scan) | 0 | see §7 |

Code commit: `67cf70d [CHAT-MODEL-CONTEXT-01] Show an opened conversation's bound model in the picker` (`useChatSession.ts` + `contextSwitch.test.tsx`, 54 insertions). No production Rust/gate/default/config changes; no test weakening; no fake compaction.

## 6 · Honest limitations

- **Test-only overrides**: B declared window 5,000 tokens (real endpoint 922,000) and compaction `reserveTokens: 1000` / `keepRecentTokens: 1000` live only in the isolated run's `models.json` / `settings.json`. They were required because Pi's default reserve (16,384) exceeds a small 4–6K window and default keep-recent (20,000) exceeds baseline chat tokens; with these overrides real Pi auto-compaction triggered against B's window and real model B handled the request/summarization. Not product config; endpoint/model IDs are the real ones.
- **Percent rounding/clamp**: gauge percent clamps to 100% while used exceeds the test window; exact used/window tokens and `data-percent="100.0"` are shown in AX/metadata; ratios are >100% under the test-only 5K window.
- **Token accounting**: A's local-endpoint usage with prompt cache produced a smaller first long-prompt increment (10,993) then steady +~3,912/turn; B's system/token accounting is ~3.8k higher than A (B: 10,781 baseline vs A 7,063). The gauge always mirrored Pi `get_session_stats`; with four long prompts the auto-compaction drop is clearly visible 22,729 → 14,899.
- **Compaction-turn child args**: process monitor sampling stalled in `lsof` mid-run; exact child args for the compaction turn were not captured. Attribution rests on: DB binding B; Pi JSONL compaction entry and following assistant model B; ledger compacted events emitted by that Pi child; captured manual `compact()` child pid 41922 model B; captured post-compaction real turn pid 42439 model B.
- **Manual `/compact`**: after auto-compaction under B, manual `/compact` was observed skipped `too_small` (Pi found no older context before the kept boundary), so no second compaction occurred; recorded as observed, not a failure.
- **Ordinary browser AX**: native child WebView AX can include page trees from both open tabs; active tab was proven by address bar, app `browser: page` log, fixture log and window screenshots. Absence of `#__anvil_action` was checked via AX/screenshots plus automated pointer tests, not via injecting JS into the page.
- **Restart draft**: the synthetic draft survived restart via WebView form restoration in this isolated run; reported only as observed, not as a product draft-persistence guarantee.
- **Out of scope / NOT_RUN**: optional `/superbot` entry click; Windows 10 / macOS x64 / Linux; real user accounts/credentials/notifications/connectors; native pi-subagents execution UI.

## 7 · Cleanup confirmation

- Own app PIDs stopped with SIGTERM and verified gone (`37502`, `42966`, `46372`; `agent-desktop list-windows --app AnvilChatReg` → `APP_NOT_FOUND`).
- Own fixture server and process monitors stopped; no process with `AnvilChatReg`, `fixture_server.py`, `monitor.py`, `monitor3.py` in command line; no bundled-Pi child remains after last turn.
- Temp build artifacts removed after evidence capture: `.tmp/chat-regression/target` (cloned 21 GB target), `.tmp/chat-regression/AnvilChatReg.app`, `.tmp/chat-regression/dist`; raw ignored logs/AX/screenshots retained under `.tmp/chat-regression/` per brief. No git worktree was created outside the main worktree; `/Volumes/work/anvil-target-integration` was used only for the final workspace test command per brief.
