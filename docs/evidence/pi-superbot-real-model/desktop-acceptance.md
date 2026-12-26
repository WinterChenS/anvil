# PI-SUBAGENT real-model Superbot + legacy /chat desktop acceptance (macOS arm64, isolated)

Date: 2026-12-26 (UTC+8) · Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration` · Branch: `integration/pi-superbot-candidate` · HEAD at test time: `58b6be9` · Commit tag: `[PI-SUBAGENT-REAL-MODEL]`

Scope: real-model **desktop UI** acceptance of `/superbot` and legacy `/chat` on an unlocked macOS GUI session with `agent-desktop`. The model is `deepseek-v4.1-flash` served by the environment-provided local magpie endpoint `http://127.0.0.1:3425/v1` (`magpie/auto/deepseek-v4.1-flash`). All app/Pi files and config live under fresh isolated temp roots; no real user credentials, `~/.anvil`, `~/.pi`, `/Applications/Anvil.app`, PATH Pi/nvm/npm, bridge/connector/channel, or unrelated window/process was used.

## 0 · Result summary

| Flow | Result | Evidence |
|---|---|---|
| `/superbot` disabled by default, enable, no Pi child until send | **PASS** | `superbot-01-disabled.png`, `superbot-02-enabled.png`, `superbot-02-enabled.ax.json`; app log / state |
| `/superbot` real-model turn 1 (`search_sessions` readonly action prepared + executed without approval) | **PASS** | `superbot-05-working.png`, `superbot-07-turn1-reply.png`, `superbot-07-turn1-reply.ax.json`, `model-metadata.json` |
| `/superbot` real-model turn 2 follow-up (multi-turn) | **PASS** | `superbot-11-turn2-reply.png`, `superbot-12-turn2-reply.ax.json`, `model-metadata.json` |
| Legacy `/chat` real-model turn (model discovered from isolated `models.json`/`settings.json`) | **PASS** | `chat-01-model-picker.png`, `chat-05-reply.png`, `chat-05-reply.ax.json`, `model-metadata.json` |
| Native pi-subagents UI real-model desktop flow | NOT_RUN | Separate flow/branch; production native gate stays closed/default legacy |
| Approval-required actions (`dispatch_subagent` etc.) | NOT_RUN | Not part of this readonly flow; native gate closed |
| Windows 10 22H2 / Linux / macOS x64 | NOT_RUN | Host is macOS 15.4.1 arm64 only |
| Real user accounts/credentials/bridge/connectors | NOT_RUN (forbidden) | — |

No UI/product defect was found in the tested flows; no production code, gate, or default was changed.

## 1 · Environment, isolation and launch

- Host: macOS 15.4.1 (24E263) arm64, unlocked session. `agent-desktop status`: accessibility/screen_recording `granted`, `version 1.0.2` (tool 2.5); `list-displays` → 1920x1080 display `id=2`.
- Debug binary: `/Volumes/work/anvil-target-integration/debug/anvil` (SHA-256 `acad9a70ffaad387cbc1198472ed257572d6273e86ecd75eb648887d616253ac`).
- Frontend: `/Volumes/work/anvil-wt/pi-superbot-integration/frontend/dist` (existing build).
- Staged bundled Pi (read-only): `/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final` (Pi 1.11.0, Node 24.16.0).
- Endpoint precheck (read-only): `GET http://127.0.0.1:3425/v1/models` → HTTP 200; entry `auto/deepseek-v4.1-flash` advertises `reasoning: true`, `reasoning_levels: ["none","low","high","max"]`, `tool_call: true`, `context_window: 1000000`, `max_output_tokens: 384000`.
- **Debug-binary resource_dir workaround (toolchain fact, not a product bug):** directly executing the debug binary makes Tauri `resource_dir()` fail (`cannot locate Anvil's install resources: unknown path`), which prevents `ANVIL_BUNDLED_PI_DIR` from being honoured. As recorded in `docs/evidence/pi-subagent-desktop/acceptance.md`, the same binary was copied into a temp wrapper `.tmp/real-model-desktop/AnvilDeskAccept.app` (`Contents/MacOS/anvil` + minimal `Info.plist` + empty `Contents/Resources`). `/Applications/Anvil.app` was not touched.
- Isolated config per run (`<tmp>/data/models.json`):
  - provider `magpie`: `baseUrl http://127.0.0.1:3425/v1`, `api openai-completions`, `apiKey` = literal local dummy key (not recorded here or in logs), model `{id:"auto/deepseek-v4.1-flash", name:"DeepSeek V4.1 Flash", reasoning:true, input:["text"], contextWindow:1048576, maxTokens:384000, cost zeros}`. No fixture/mock provider or env override exists.
  - `<tmp>/data/settings.json`: `defaultProvider:"magpie"`, `defaultModel:"auto/deepseek-v4.1-flash"`, `defaultThinkingLevel:"medium"` (pi settings schema supports it; verified in bundled `settings.schema.json`).
  - No `runtime-mode.json` written → default legacy.
- Launch env for both runs (fresh `<run>` dirs under ignored `.tmp/real-model-desktop/`):
  ```text
  env -i HOME=<tmp>/home TMPDIR=<tmp>/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin \
    ANVIL_DATA_DIR=<tmp>/data ANVIL_WEBVIEW_DATA_DIR=<tmp>/webview \
    ANVIL_FRONTEND_DIST=/Volumes/work/anvil-wt/pi-superbot-integration/frontend/dist \
    ANVIL_BUNDLED_PI_DIR=/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final \
    ANVIL_INITIAL_URL=/superbot   # or /chat
    .tmp/real-model-desktop/AnvilDeskAccept.app/Contents/MacOS/anvil
  ```
  Both startup logs record `pi: bundled 1.11.0 (node 24.16.0)` and `pi: agent_dir=<tmp>/data`; no `bundled runtime unavailable` line appeared. (`superbot-app.log`, `chat-app.log`.)
  Note: `default_workspace()` intentionally derives from the default data dir (`$HOME/.anvil/workspace`); with isolated temp `HOME`, legacy Pi's workspace was `<tmp>/home/.anvil/workspace` (not user `~/.anvil`). Pi session files landed under `<tmp>/data/workspace/`.

## 2 · `/superbot` real-model flow

- App PID `11241`, window `w-49571` (title Anvil, web area `超级 Bot · Anvil`, 1180x820 after focus).
- **Disabled state**: page showed enabled=false at start; `启用超级 Bot` button; controls disabled; `pgrep -P 11241` = 0 children; no `<data>/superbot` directory existed (`superbot-01-disabled.png`, `superbot-02-enabled.ax.json`). Note: the launched window was first enumerated at 123x127 (inactive/background) until `agent-desktop focus-window --window-id w-49571` returned it to 1180x820; this is an agent-desktop enumeration quirk, not app behavior.
- **Enable**: clicked the enable button with headless `agent-desktop click`; button changed to `停用超级 Bot`, proactive/idle controls enabled, `superbot/state.json` created, still 0 Pi children before send.
- **Turn 1** (synthetic Chinese prompt asking for JSON-only reply with one `action` operation `search_sessions`, args `query=demo`, `limit=5`; no approval-required action):
  - Typing: `agent-desktop --headed type <ref> <prompt>` (headless type does not commit to React textarea on macOS). The first typed attempt had macOS smart-quote substitution replace straight quotes; cleared with headless `clear` and retyped a quote-free instruction (verified composer value contains no smart quotes). This is a host/input quirk, not a product bug.
  - Send: headless click on `发送` (ref from fresh snapshot).
  - UI/snapshot result: timeline shows user message and a real assistant reply; task card `动作 search_sessions` with badges `应用动作` / `已完成` (`superbot-05-working.png`, `superbot-07-turn1-reply.png`, `superbot-07-turn1-reply.ax.json`). `state.json` metadata: `enabled=true`, messages `[('user',125), ('assistant',22)]`, task `('action','动作 search_sessions','completed')`.
  - Host behavior: readonly action prepared/executed without an approval card (as designed; `requiresApproval=false`), no fabricated result. Fresh empty `sessions.sqlite` → `search_sessions` returned an empty result successfully.
- **Turn 2** (follow-up synthetic prompt requesting JSON-only confirmation and empty `operations`): replied with a second short assistant message (`state.json`: messages roles/lengths `user 125 / assistant 22 / user 67 / assistant 10`; task list unchanged); UI screenshot/AX `superbot-11-turn2-reply.png`, `superbot-12-turn2-reply.ax.json`. This proves multi-turn real-model use on the same timeline.
- **Real-model metadata proof (no content recorded)**:
  - `model-metadata.json` `superbot_desktop`: during turn 1 the app child PID `12859` ran the staged bundle CLI (`<bundle>/pi/.../cli.js`) with print/json/no-tool isolation flags (`--mode json -p -na -nc -ne -ns -np --no-themes --no-mcp --no-session --no-tools --system-prompt` all true), cwd = staged bundle root; `lsof` sampled a live TCP socket to `127.0.0.1:3425` in 13/14 samples; duration ~4.3 s. Turn 2 child PID `13365` also held `127.0.0.1:3425` socket in 13/14 samples (~4.2 s).
  - Isolated config has exactly one provider/model (`magpie` / `auto/deepseek-v4.1-flash`), `defaultProvider/defaultModel` point to it, and no fixture/mock provider or override exists. App log confirms bundled Pi 1.11.0/Node 24.16.0 with `agent_dir=<tmp>/data`.
  - No Pi stdout/prompt/completion/thinking text is recorded in evidence; AX JSON content text is replaced by length placeholders. Window screenshots show only the synthetic test UI.

## 3 · Legacy `/chat` real-model flow

- App PID `13712`, window `w-49584` (title `对话 · Anvil`, 1180x820 after `focus-window`).
- **Model discovery/selection**: UI catalog discovery populated `catalog.sqlite` from isolated `models.json`/`settings.json`: row `pi | auto/deepseek-v4.1-flash | DeepSeek V4.1 Flash | discovered | openai-completions | http://127.0.0.1:3425/v1 | enabled=1 | is_default=1 | thinking_levels=["off","minimal","low","medium","high"] | context 1048576 | maxTokens 384000`. No manual SQLite seed was needed. Composer picker showed `pi · auto/deepseek-v4...` and thinking `Medium` (`chat-01-model-picker.png`, `chat-02-loaded.ax.json`).
- **Send real turn**: typed a synthetic short-reply-only prompt (`--headed type`) and clicked `发送`. App log: `session: pi-1798248138128-0 turn completed in 4539 ms (3 events)`.
- **UI result**: transcript shows user message, assistant reply (`chat-05-reply.png`, `chat-05-reply.ax.json`), usage line (input 7.1k / output 3 tokens), sidebar history row with 2 messages. `sessions.sqlite`: session `pi-1798248138128-0`, status `idle`, runtime `pi`, model `auto/deepseek-v4.1-flash`; messages: 1 user (19 chars), 1 assistant (2 chars; expected short reply confirmed in-memory only, redacted in evidence).
- **Definitive model metadata**: isolated Pi session JSONL (`<tmp>/data/workspace/...jsonl`, metadata parsed without text) records `model_change provider=magpie, model=auto/deepseek-v4.1-flash`, `thinking_level_change thinkingLevel=medium`, and assistant message metadata `provider=magpie, model=auto/deepseek-v4.1-flash, thinkingLevel=medium` (one text part, 2 chars). Child PID `13990` ran the staged bundle CLI (cwd isolated temp HOME `.anvil/workspace`) and held a `127.0.0.1:3425` socket in 13/14 samples (~4.3 s). All recorded in `model-metadata.json`.

## 4 · Observations / honest limitations

- No UI or product bug was found in the tested real-model `/superbot` or `/chat` flows; no fix was made.
- `agent-desktop` macOS quirks observed (same as prior acceptance): app window initially enumerable as small/inactive until `focus-window`; headless type does not commit to React textarea (`--headed type` required); smart-quote substitution affects straight quotes in synthetic typed text and was avoided by quote-free instruction text.
- Debug binary needs temporary `.app` wrapper for Tauri `resource_dir()`; not a product issue for installed builds.
- Not verified/claimed: native pi-subagents conversation UI with real model (separate flow and still fail-closed by default), approval cards / `dispatch_subagent` from a real model (native gate closed), browser subagent tasks / right-side WebView pane, proactive scheduler, real connectors/channels/schedules/bridge/accounts/credentials, real user data, Windows 10/macOS x64/Linux.
- Local magpie endpoint is environment-provided; tests were read-only HTTP clients and did not start/stop it. No real user credential was used (only literal dummy local key, not recorded).

## 5 · Cleanup confirmation

- Terminated only own verified app PIDs (`11241` superbot, `13712` chat) with `SIGTERM`; verified `ps -p` gone, `pgrep -P <pid>` empty, no window remaining (`list-windows --app Anvil` → `APP_NOT_FOUND`).
- Stopped own metadata monitor PIDs; verified no process remains with `.tmp/real-model-desktop` or `monitor.py` in its command line and no `node` process using the staged bundle.
- No provider service was started by this task; local `127.0.0.1:3425` remains reachable (unowned).
- Temp roots remain under ignored `.tmp/real-model-desktop/` for local inspection (not committed); selected sanitized screenshots, redacted AX JSON, sanitized logs and metadata-only JSON are committed under `docs/evidence/pi-superbot-real-model/desktop/`.
- No merge, push, tag, install, or `/Applications/Anvil.app` change; source code/gate/default unchanged.
