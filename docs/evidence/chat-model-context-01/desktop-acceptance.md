# CHAT-MODEL-CONTEXT-01 real macOS desktop acceptance (isolated)

Date: 2026-12-26 (UTC+8) · Worktree: `/Volumes/work/anvil-wt/chat-stability-20261225` · Branch: `fix/chat-stability-20261225` · HEAD under test: `2f0a153` (`[CHAT-MODEL-CONTEXT-01] Refresh context when an existing conversation's model changes`) · Baseline: `1995baf` · Evidence commit tag: `[CHAT-MODEL-CONTEXT-01] Record real desktop model-switch acceptance`.

Scope: real desktop UI verification of the model-switch context refresh fix in the legacy `/chat` page on an unlocked macOS GUI session using `agent-desktop`, a real local model endpoint (`http://127.0.0.1:3425/v1`), and the branch's bundled Pi 1.8.0 / Node 24.16.0 runtime staged from read-only artifacts. All app data, Pi agent dir, webview data, temp HOME/TMPDIR and workspace lived under git-ignored `.tmp/chat-desktop/`. `/Applications/Anvil.app`, real `~/.anvil`, `~/.pi`, PATH Pi/nvm/global npm, real accounts/credentials/bridge/connectors, and unrelated windows/processes were not touched. No merge, push, tag, or install.

## 0 · Result summary

| Flow | Result | Evidence |
|---|---|---|
| Isolated launch with staged schema-1 bundled Pi 1.8.0 (Node 24.16.0) | **PASS** | `app.log` (`pi: bundled 1.8.0 (node 24.16.0)`; 0 unavailable/error lines), `bundle-manifest.json` |
| Isolated catalog discovery of two real endpoint models with different windows | **PASS** | `model-metadata.json` (`desktop_catalog_rows`: 1,000,000 / 384,000 and 922,000 / 128,000), `ax-01-blank-model-menu.json`, `01-blank-modelA.png` |
| Real turn under model A (`auto/deepseek-v4.1-flash`) via bundled Pi | **PASS** | `ax-02-before-switch-modelA.json`, `04-before-switch-modelA.png`, `model-metadata.json` |
| Switch A→B on existing conversation **without leaving page or sending**; gauge window/denominator refreshes immediately; draft/transcript/session preserved | **PASS** | `ax-03-after-switch-modelB.json`, `05-after-switch-modelB.png`, `03-model-picker-before.png`, `06-model-picker-B-selected.png` |
| Switch back B→A and A→B again; success toast; gauge follows each binding | **PASS** | `ax-04-switch-back-modelA-toast.json`, `ax-05-switch-to-B-again-toast.json`, `07-switch-back-modelA-toast.png` |
| Next real request after switch actually runs the displayed model B (`auto/gpt-6.1-sol`), same Pi session, no rebuild | **PASS** | `ax-06-after-next-request-modelB.json`, `08-after-next-request-modelB.png`, `model-metadata.json` |
| No extra Pi probes on typing/refresh/stream ticks; switch only triggers one bounded stats re-read | **PASS** (see §4 polling limitation) | spawn monitor summary in `model-metadata.json` |
| Windows 10 22H2 / Linux / macOS x64 / real user data/accounts | **NOT_RUN** (out of scope/forbidden) | — |

No product/UI defect was found in the tested desktop flow; no fix commit was required beyond `2f0a153`. Honest limitations are listed in §6.

## 1 · Environment, build and isolation

- Host: macOS 15.4.1 (24E263) arm64, 1920x1080 display. `agent-desktop status`: `version 1.0.2` (tool 2.5), accessibility `granted`, screen_recording `granted`, automation `unknown`. Exactly one app instance was used; it was stopped and verified gone before writing evidence.
- Frontend dist built from the worktree at `2f0a153`:
  ```text
  cd frontend && ./node_modules/.bin/tsc -b && ./node_modules/.bin/vite build
  ```
  `tsc -b` clean; Vite built 436 modules into `frontend/dist` (`assets/main-MGGc8B1Z.js`, `client-otEikGsb.js`, `main-5ruXhjXU.css`, etc.; `index.html` sha256 `d1c2d210faeae95d136cf1116ad8df671ba4b4b5d0dd7f4344092f59e0ab0978`). This dist includes the `2f0a153` fix (`ChatPage.tsx` / `useChatSession.ts` context refresh on model switch).
- Isolated debug host binary:
  ```text
  CARGO_TARGET_DIR=/Volumes/work/anvil-target-chat-desktop cargo build --locked --offline -p anvil
  ```
  finished `dev profile [unoptimized + debuginfo] target(s) in 2m 13s`; binary `/Volumes/work/anvil-target-chat-desktop/debug/anvil`, sha256 `5afc161b95788de6eb8e3230391e521865ea1b9720460e542fdb310526c51663`.
- **Temp `.app` wrapper (toolchain fact, not a product bug):** directly running the debug binary makes Tauri `resource_dir()` fail, which blocks `ANVIL_BUNDLED_PI_DIR` handling because `src-tauri/src/bundled.rs::load` resolves `resource_dir()` first. The same binary was therefore copied to `.tmp/chat-desktop/AnvilDeskChat.app/Contents/MacOS/anvil` with a minimal `Contents/Info.plist` (`CFBundleIdentifier app.anvil.chatdesk`, `CFBundleName AnvilDeskChat`, `CFBundleExecutable anvil`, version 0.1.53, min macOS 10.15) and `Contents/Resources/libonnxruntime.dylib` copied from `vendor/onnxruntime/lib/`. `/Applications/Anvil.app` was never touched (`stat` mtime remained 2026-12-25 16:33; no real Anvil process).
- **Bundled Pi schema-1 bundle staged from read-only artifacts** (no network, no PATH Pi, no `~/.pi`):
  - Sources: `/Volumes/work/anvil-wt/artifacts/pi-subagent-01/runtime/node` (Node 24.16.0, `node/bin/node` Mach-O arm64), `/Volumes/work/anvil-wt/artifacts/pi-subagent-01/supply/pi-1.8.0/node_modules` (Pi 1.8.0 npm closure, 121 packages), `package.json`, `package-lock.json`. The branch pins `@earendil-works/pi-coding-agent 1.8.0` in `src-tauri/runtime-pi/package.json`; artifact `package.json` matches.
  - Staged under `.tmp/chat-desktop/bundle/` with APFS clones (`cp -Rc`): `node/` (from runtime/node) and `pi/{package.json,package-lock.json,node_modules/}` (from supply/pi-1.8.0). Exact layout required by `crates/anvil-catalog/src/runtime/bundled.rs` and `tools/devtools/src/bundle_pi.rs` (`node/bin/node`, `pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js`, `pi-ai/dist/providers/all.js`, `examples/extensions/subagent/{index.ts,agents.ts,agents/prompts}`).
  - `bundle/manifest.json` was written with host-expected schema 1 fields (camelCase): `schema=1, target=mac-arm64, platform=macos, arch=arm64, nodeVersion=24.16.0, node=node/bin/node, piPackage=@earendil-works/pi-coding-agent, piVersion=1.8.0, cli=pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js, piAi=pi/node_modules/@earendil-works/pi-ai/dist/providers/all.js, subagentSource=pi/node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent, packageDir=pi/node_modules/@earendil-works/pi-coding-agent, licenses=["node/LICENSE"], sha256={node: 1ee75375e33b94fc34b3b19aede049e11dae90efb63b374dc96d6bdace70c4b8, cli: e79626f2dd6f94aa45d30f3fa63cd84319a6eefcd150b353cfaf274366926774}` (copy committed as `bundle-manifest.json`).
  - Smoke test inside the staged bundle: `./node/bin/node pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js --version` → `1.8.0`. App startup log confirmed `pi: bundled 1.8.0 (node 24.16.0) at <staged-bundle>`; 0 bundled-unavailable lines.
- **Isolated config** under `.tmp/chat-desktop/run/{home,tmp,data,webview,workspace}`:
  - `data/models.json`: provider `magpie`, `baseUrl http://127.0.0.1:3425/v1`, `api openai-completions`, `apiKey` literal local dummy key (value not recorded), two models: `auto/deepseek-v4.1-flash` (`contextWindow 1000000`, `maxTokens 384000`, `reasoning true`) and `auto/gpt-6.1-sol` (`contextWindow 922000`, `maxTokens 128000`, `reasoning true`), `input ["text"]`, zero costs. Both IDs/windows match the live endpoint `/v1/models` response (HTTP 200) recorded in `endpoint-models.json`.
  - `data/settings.json`: `defaultProvider:"magpie"`, `defaultModel:"auto/deepseek-v4.1-flash"`, `defaultThinkingLevel:"medium"`. No `runtime-mode.json` (legacy default). No fixture/mock provider or env override.
- **Launch command**:
  ```text
  env -i HOME=<worktree>/.tmp/chat-desktop/run/home \
    TMPDIR=<worktree>/.tmp/chat-desktop/run/tmp \
    PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    ANVIL_DATA_DIR=<worktree>/.tmp/chat-desktop/run/data \
    ANVIL_WEBVIEW_DATA_DIR=<worktree>/.tmp/chat-desktop/run/webview \
    ANVIL_FRONTEND_DIST=<worktree>/frontend/dist \
    ANVIL_BUNDLED_PI_DIR=<worktree>/.tmp/chat-desktop/bundle \
    ANVIL_INITIAL_URL=/chat \
    <worktree>/.tmp/chat-desktop/AnvilDeskChat.app/Contents/MacOS/anvil
  ```
  App PID `38299`, window `w-49614` (title `Anvil`, webarea `对话 · Anvil`, `1180x820` after `focus-window`). Startup log in `app.log`; `i18n language=zh-CN`, `overflow=false`.
- Catalog discovery populated `catalog.sqlite` from the isolated config with no manual SQLite seed (`desktop_catalog_rows` in `model-metadata.json`):
  - `pi | auto/deepseek-v4.1-flash | DeepSeek V4.1 Flash | discovered | enabled=1 | is_default=1 | openai-completions | context 1000000 | maxTokens 384000`
  - `pi | auto/gpt-6.1-sol | GPT-6.1 Sol | discovered | enabled=1 | is_default=0 | openai-completions | context 922000 | maxTokens 128000`

## 2 · Real desktop flow and observations

References below are `agent-desktop` refs; all clicks were headless semantic clicks and typing used `agent-desktop --headed type` / `--headed clear` because headless type does not commit to React-controlled textareas on macOS. Screenshots were captured with `agent-desktop screenshot --window-id w-49614 <path>` only (window-only, never full-screen). AX snapshots were captured with `agent-desktop snapshot --app AnvilDeskChat --window-id w-49614 > <file>`; committed copies redact synthetic prompt/draft/completion text to `<redacted N chars>` placeholders and record `redacted_nodes` (no content text committed).

### a. Blank page and real turn under model A

- Blank `/chat` before any session: model picker showed model A (`pi · auto/deepseek-v4...` truncated label, `DeepSeek V4.1 Flash`) selected (menu options: `默认 Bot pi · auto/deepseek-v4.1-flash`, `pi · auto/deepseek-v4.1-flash DeepSeek V4.1 Flash`, `pi · auto/gpt-6.1-sol GPT-6.1 Sol`), gauge aria-label `上下文 1M · 0% · 按 1M 模型窗口估算` (`ax-01-blank-model-menu.json`, `01-blank-modelA.png`).
- Selected model A explicitly from the picker, typed a synthetic quote-free 19-character prompt requesting a 2-character acknowledgement (`--headed type`, `delivery=delivered_verified`, textfield value committed), and clicked `发送`.
- App log: `session: pi-1798252379706-0 turn completed in 4618 ms (3 events)`. Monitor observed child PID `42104` (10 samples at 0.4 s interval, `~4 s` lifetime) — the bundled Pi RPC turn child.
- UI/AX after reply (`ax-02-before-switch-modelA.json`, `04-before-switch-modelA.png`): transcript shows user message + assistant reply, usage line `用量：输入 7k · 输出 3 tokens`, gauge aria-label **`上下文 1M · 1% · 已用 7,015 / 1M tokens`** (window `1M`, used `7,015`, displayed percent `1%`). Sidebar listed one session with 2 messages.
- Isolated Pi session JSONL (`<tmp-run>/data/workspace/anvil-1798252379707/2026-12-26T02-32-59-941Z_anvil-1798252379707.jsonl`, metadata only):
  - `model_change`: `provider=magpie`, `modelId=auto/deepseek-v4.1-flash`
  - `thinking_level_change`: `thinkingLevel=medium`
  - assistant message: `provider=magpie`, `model=auto/deepseek-v4.1-flash`, `thinkingLevel=medium`, `api=openai-completions`, `stopReason=stop`, usage `input=7012, output=3, totalTokens=7015`; content parts: 1 text (2 chars); user content part 1 text (19 chars). No content text recorded in evidence.

### b. Draft preservation and model switch A→B on the existing conversation (no leave, no send)

- Typed a synthetic 28-character draft into the composer (`--headed type`, verified textfield value committed). Pre-switch snapshot `ax-02-before-switch-modelA.json` / `04-before-switch-modelA.png`: gauge `上下文 1M · 1% · 已用 7,015 / 1M tokens`, draft present, transcript intact.
- Opened the model picker (`03-model-picker-before.png`) and selected `pi · auto/gpt-6.1-sol GPT-6.1 Sol`. **No message was sent and the page was not left.**
- Post-switch snapshot `ax-03-after-switch-modelB.json` / `05-after-switch-modelB.png`:
  - gauge aria-label **`上下文 922K · 1% · 已用 7,015 / 922K tokens`** — window and denominator for model B (`922K`) replaced model A's `1M` immediately; the previous model-A reading is not divided by the new window while the refresh is in flight.
  - synthetic 28-character draft is still in the composer textfield (value present); transcript messages and usage line unchanged; picker now selected B (confirmed by reopening the menu: `06-model-picker-B-selected.png`, option B has AX states `['focused','selected']`).
  - `sessions.sqlite` row for `pi-1798252379706-0` updated `model=auto/gpt-6.1-sol`; same session id and same `native_id=anvil-1798252379707`; runs table still has only the one completed run from the model-A turn (no new run, no new session, no re-attach of the transcript).
- Success toast copy observed on switches: `已切换模型：这条会话的下一条消息会使用新模型。` (no failure toast; no error lines in `app.log`).

### c. Switching back and forth (B→A, A→B) and toast capture

- Reopened picker (A selected option had states unselected; B was selected) and selected A: snapshot `ax-04-switch-back-modelA-toast.json` / `07-switch-back-modelA-toast.png` captured toast `已切换模型：这条会话的下一条消息会使用新模型。`, gauge back to **`上下文 1M · 1% · 已用 7,015 / 1M tokens`**, draft still present, transcript intact, DB `model=auto/deepseek-v4.1-flash`.
- Selected B again: snapshot `ax-05-switch-to-B-again-toast.json` captured the toast again and gauge **`上下文 922K · 1% · 已用 7,015 / 922K tokens`**, draft preserved, DB `model=auto/gpt-6.1-sol`.
- After every switch the app log stayed free of error/fail/warn/unavailable/panic lines; the session ledger and native session id never changed.

### d. Next real request after the switch matches the displayed model and window (supplementary check from plan §1)

- With model B bound/displayed, cleared the draft (`--headed clear`, verified empty) and typed the same style of synthetic 19-character prompt, then clicked `发送`.
- Monitor captured the bundled Pi child PID `47290` with full args on first sample:
  `.../bundle/node/bin/node .../bundle/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js --mode rpc --session-id anvil-1798252379707 --session-dir <tmp-run>/data/workspace/anvil-1798252379707 --model auto/gpt-6.1-sol ...`
  (bundled Node + bundled Pi 1.8.0 CLI, same native PI session, **`--model auto/gpt-6.1-sol`**). At completion one more short-lived child PID `47546` was sampled once — the existing post-turn `refreshContext` → `get_session_stats` stats child (same call site as baseline).
- App log: `session: pi-1798252379706-0 turn completed in 5610 ms (3 events)`.
- UI/AX after reply (`ax-06-after-next-request-modelB.json`, `08-after-next-request-modelB.png`): transcript now has two user/assistant exchanges (second reply 2 chars), usage `用量：输入 10.7k · 输出 5 tokens`, gauge **`上下文 922K · 1% · 已用 10,728 / 922K tokens`**.
- Same isolated Pi JSONL file (no new session): second assistant message metadata `provider=magpie`, `model=auto/gpt-6.1-sol`, `thinkingLevel=medium`, usage `input=10723, output=5, totalTokens=10728`, content part text 2 chars; second user message text part 19 chars. (`model_change` line remains the initial A at session start; host ledger carries the switch and the next RPC child is launched with `--model auto/gpt-6.1-sol`.)
- Final switch B→A: gauge **`上下文 1M · 1% · 已用 10,728 / 1M tokens`**, DB model A, toast success, `ax-07-after-tight-switch-modelA.json` / `09-final-back-modelA.png`.

### Gauge before/after table (AX aria-label values)

| Stage | Window | Used tokens | Displayed percent | Evidence |
|---|---|---|---|---|
| Blank `/chat` (model A default) | `1M` | — | `0%` | `ax-01-blank-model-menu.json` |
| After real turn A (model A) | `1M` | `7,015` | `1%` | `ax-02-before-switch-modelA.json` |
| After switch A→B, no send | `922K` | `7,015` | `1%` | `ax-03-after-switch-modelB.json` |
| After switch back B→A | `1M` | `7,015` | `1%` | `ax-04-switch-back-modelA-toast.json` |
| After A→B again | `922K` | `7,015` | `1%` | `ax-05-switch-to-B-again-toast.json` |
| After next real request under B | `922K` | `10,728` | `1%` | `ax-06-after-next-request-modelB.json` |
| After final switch back to A | `1M` | `10,728` | `1%` | `ax-07-after-tight-switch-modelA.json` |

Exact AX template (zh-CN): `上下文 {window} · {percent}% · 已用 {used} / {window} tokens`; blank: `上下文 1M · 0% · 按 1M 模型窗口估算`.

## 3 · Real model metadata confirmation (no content recorded)

- Isolated config has exactly one provider (`magpie`) and two models; no fixture/mock provider or env override. Endpoint `GET http://127.0.0.1:3425/v1/models` → HTTP 200; both model IDs/windows confirmed (`endpoint-models.json`).
- Turn A JSONL assistant metadata: `provider=magpie, model=auto/deepseek-v4.1-flash, thinkingLevel=medium, totalTokens=7015`.
- Turn B JSONL assistant metadata + Pi RPC child args: `provider=magpie, model=auto/gpt-6.1-sol, thinkingLevel=medium, totalTokens=10728`; child launched from `<staged-bundle>/node/bin/node` + `<staged-bundle>/.../cli.js` with `--model auto/gpt-6.1-sol`.
- App startup log: `pi: bundled 1.8.0 (node 24.16.0) at <staged-bundle>`, `pi: agent_dir=<tmp-run>/data`; 0 bundled-unavailable errors. No PATH Pi or `~/.pi` was used.
- Session DB: one session row `pi-1798252379706-0` / `native_id=anvil-1798252379707`; two completed runs (one per real send, prompt lengths 19/19, timestamps 02:32:59–02:33:04 and 02:36:22–02:36:28 UTC); messages 19/2/19/2 chars. Four model switches created no additional run/session.

## 4 · Pi process probe observations (no extra probes)

- Backend fact (validated in code): `session_context` → `crates/anvil-session/src/adapters/pi.rs::context_usage` spawns a short-lived Pi RPC child that sends `get_session_stats`; the frontend fix calls it once after an accepted model switch. Existing post-turn `refreshContext` also performs one stats read, as on baseline.
- Desktop monitor observations (raw monitor logs kept under ignored `.tmp/chat-desktop/run/`, summarized in `model-metadata.json`):
  - Turn A: 1 distinct child PID `42104` (10 samples at 0.4 s; ~4 s of a 4.6 s turn), then none.
  - Switch A→B first: 62 samples / 20 s at 0.3 s interval showed 0 child samples (the short-lived ~66 ms stats child falls between samples; see tight monitor below).
  - Switch B→A: 46 samples / ~15 s showed 0 child samples.
  - Switch A→B second: 1 child sample PID `43773` (one 0.3 s tick), remainder none.
  - Final B→A switch with tight 20 ms polling: state changed to one child PID `48102` at epoch 1798252687.915 and back to none by `.981` (~66 ms), then none for the rest of the 3 s window — exactly one short-lived stats child, no repeated/periodic spawns.
  - Turn B: PID `47290` (rpc turn child, 15 samples, full args captured, bundled node+CLI `--model auto/gpt-6.1-sol`), then one sample of PID `47546` at completion (post-turn stats child).
- No Pi spawns were observed during typing/draft edits, while idle between actions, or in repeated refresh ticks. Model switches never re-created the session or spawned a run child.

## 5 · Evidence files

Committed under `docs/evidence/chat-model-context-01/desktop/` (content/synthetic prompt/assistant/draft text redacted in JSON/log; only metadata, status, and lengths):

| File | Content |
|---|---|
| `01-blank-modelA.png` | Blank `/chat`, model A selected, 1M gauge ring |
| `02-modelA-draft.png` | Model A selected with synthetic draft typed before send |
| `03-model-picker-before.png` | Model picker open: default Bot + both catalog models, A selected |
| `04-before-switch-modelA.png` | After turn A: reply, usage line, draft, picker `pi · auto/deepseek-v4...` |
| `05-after-switch-modelB.png` | After A→B switch: picker `pi · auto/gpt-6.1-sol`, draft + transcript preserved, no send |
| `06-model-picker-B-selected.png` | Picker reopened after switch: B has selected state |
| `07-switch-back-modelA-toast.png` | Switch B→A: success toast visible, picker back to `auto/deepseek-v4...`, gauge 1M |
| `08-after-next-request-modelB.png` | After real request under B: second exchange, usage `输入 10.7k · 输出 5 tokens`, gauge 922K |
| `09-final-back-modelA.png` | Final switch back to A after both turns, gauge 1M |
| `ax-01-blank-model-menu.json` | Redacted AX snapshot: blank page + model menu options + `上下文 1M · 0% · 按 1M 模型窗口估算` |
| `ax-02-before-switch-modelA.json` | Redacted AX: turn A reply, draft value present, `上下文 1M · 1% · 已用 7,015 / 1M tokens` |
| `ax-03-after-switch-modelB.json` | Redacted AX: after A→B switch, draft preserved, `上下文 922K · 1% · 已用 7,015 / 922K tokens` |
| `ax-04-switch-back-modelA-toast.json` | Redacted AX: toast + `上下文 1M · 1% · 已用 7,015 / 1M tokens` |
| `ax-05-switch-to-B-again-toast.json` | Redacted AX: toast + `上下文 922K · 1% · 已用 7,015 / 922K tokens` |
| `ax-06-after-next-request-modelB.json` | Redacted AX: second exchange (usage `输入 10.7k · 输出 5 tokens`), `上下文 922K · 1% · 已用 10,728 / 922K tokens` |
| `ax-07-after-tight-switch-modelA.json` | Redacted AX: final switch to A, `上下文 1M · 1% · 已用 10,728 / 1M tokens` |
| `app.log` | Sanitized app log (2 turn completions 4618 ms / 5610 ms; bundled Pi 1.8.0; no errors; no content/keys) |
| `model-metadata.json` | Endpoint check, staged bundle manifest ref, catalog rows, session DB rows/runs/message lengths, Pi JSONL metadata (provider/model/thinking/usage/content lengths), gauge observations, spawn monitor summary |
| `endpoint-models.json` | Live `/v1/models` fields for the two tested model IDs (context_window, max output, reasoning, tool_call) |
| `bundle-manifest.json` | Exact schema-1 manifest used for the staged bundled Pi tree |

Ignored reproduction residue kept under `.tmp/chat-desktop/run/` (raw AX/screenshots/logs/monitors, app and build pid files); temp `.app` wrapper (93 MB) and staged bundle clones (358 MB apparent, APFS clones) were removed after evidence copy. Dedicated target dir `/Volumes/work/anvil-target-chat-desktop` retained.

## 6 · Honest limitations

- **Displayed percent rounding:** the gauge's visible/AX percent is rounded to whole percent. At 7,015 tokens, `7,015/1,000,000 = 0.70%` (rounds to 1%) and `7,015/922,000 = 0.76%` (also 1%); at 10,728 tokens, 1.07% vs 1.16% (also both 1%). The window/denominator (`1M` vs `922K`), used tokens, and aria-label all updated, and the old reading was cleared during the in-flight refresh, but the rounded percent text alone did not visibly change in this flow. Exact `data-percent` decimals are not exposed through AX; they are covered by automated unit tests (`contextSwitch.test.tsx`). No attempt was made to inflate tokens just to force a different rounded percentage.
- **Polling cannot prove exact spawn count on every switch:** `get_session_stats` child lifetime is ~66 ms; 0.3 s polling missed it on some switches and the 20 ms tight monitor observed exactly one on the final switch. Combined with the code path (`context_usage` spawns one child per call) and automated test asserting one `session_context` call per switch, this is consistent with one bounded re-read and no periodic/extra probes, but the desktop tool alone does not measure a spawn count for every switch.
- Only macOS 15.4.1 arm64 was verified; Windows 10 22H2, Linux, and macOS x64 are NOT_RUN. Real `/Applications/Anvil.app`, real `~/.anvil`/`~/.pi`, real accounts/credentials/bridge/connectors/channels/schedules and other windows were not used or modified. The real local magpie endpoint is environment-provided; tests were read-only HTTP/stream clients and did not start/stop it.
- The debug host binary required the temporary `.app` wrapper for Tauri `resource_dir()`; this is a dev-toolchain fact, not a product defect.
- `agent-desktop` macOS quirks reused from prior acceptance: app window enumerates small until `focus-window`; headless type does not commit to React textarea (`--headed type`/`--headed clear` used); synthetic prompts were quote-free to avoid smart-quote substitution. These are tooling/host facts, not app defects.
- Evidence screenshots are window-only synthetic UI; JSON/logs redact synthetic prompt/draft/completion text to length placeholders. No credentials, real user content, thinking or prompt/completion text was committed.

## 7 · Cleanup confirmation

- Own app PID `38299` (command verified as `<worktree>/.tmp/chat-desktop/AnvilDeskChat.app/Contents/MacOS/anvil`) terminated with `SIGTERM`; `ps -p 38299` gone, `pgrep -P 38299` no children, `agent-desktop list-windows --app AnvilDeskChat` → `APP_NOT_FOUND`, no process matching `anvil-target-chat-desktop` or `chat-desktop` remains.
- No other app, window, or process was closed/focused/quit. `/Applications/Anvil.app` untouched (mtime 2026-12-25 16:33; no real Anvil process). Real `~/.anvil` mtime unchanged (2026-12-25 23:02); isolated run used only temp HOME/data/agent dir (`env -i`, `ANVIL_DATA_DIR`, `PI_CODING_AGENT_DIR=<tmp-run>/data`). Real `~/.pi` timestamps 10:26–10:28 predate this run's 10:31 launch and were not read or written by this app.
- Temp `.app` and staged bundle removed; ignored `.tmp/chat-desktop/` logs kept for local inspection. No merge, push, tag, or install performed. This evidence doc and sanitized files are committed on `fix/chat-stability-20261225` with `[CHAT-MODEL-CONTEXT-01] Record real desktop model-switch acceptance`.
