# SUPERBOT-GATE real macOS desktop acceptance (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-isolated` (branch `feature/superbot-isolated`, HEAD `a02069a`)
Binary: `/Volumes/work/anvil-target-superbot/debug/anvil` (debug build of 2026-12-26, sources unchanged since build)
Frontend: `frontend/dist` (built 2026-12-26, separate lazy chunk `assets/SuperbotPage-D1_iCw4x.js` + CSS)
Tool: `agent-desktop` 1.0.2 (macOS), `status` permissions accessibility=`granted`, screen_recording=`granted`, automation=`unknown`; `list-displays` returned one 1920x1080 display (`id 2`, scale 1.0). The user unlocked the GUI session and authorized real desktop testing; all actions below ran in this unlocked session.

Isolation rules used for every run (GATE pattern):
```text
env -i HOME=<base>/home TMPDIR=<base>/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin \
  ANVIL_DATA_DIR=<base>/data ANVIL_WEBVIEW_DATA_DIR=<base>/webview \
  ANVIL_FRONTEND_DIST=<worktree>/frontend/dist \
  ANVIL_BUNDLED_PI_DIR=<base>/bundled-pi  (kept empty; no Pi bundle/schema2) \
  ANVIL_INITIAL_URL=/superbot <debug/anvil>
```
`<base>` is the git-ignored working directory `/Volumes/work/anvil-wt/superbot-isolated/.tmp/superbot-gate/desktop-main` (launch script `launch.sh`, PID file `pid`, command log `cmds.log`, app log `data/logs/anvil.log`). No `~/.anvil`, `~/.pi`, `/Applications/Anvil.app`, PATH pi/nvm/global npm, real DB, connectors, channels, recipients or credentials were read or touched. Only the PID written to `pid` (command line verified to be the debug binary) was terminated. `.qa/` was untouched. No merge/push/tag/install.

App runs in this record:
| Run | PID | Window id | Window title / webarea document title | Notes |
|---|---|---|---|---|
| Launch 1 | 54289 | `w-49449` | `Anvil` / `超级 Bot · Anvil` | First instance; 会议 click hung the main thread (see Findings); terminated own PID. |
| Launch 2 | 56495 | `w-49460` | `Anvil` / `超级 Bot · Anvil` (then other routes) | Main interaction instance (navigation, zh/en, enable/disable, restart source); terminated own PID. |
| Launch 3 (restart, same data dir) | 64349 | `w-49477` | `Anvil` / `超级 Bot · Anvil` | Persistence-after-restart check; terminated own PID. |

`agent-desktop list-windows --app anvil` always showed one app window with `accessible: true`, bounds `1180x820` at `(370,84)` (except during resize). Native window title stays `Anvil`; the document title is exposed on the webarea (`超级 Bot · Anvil`, `对话 · Anvil`, `Bot · Anvil`, etc.).

## 1. Launch, AX snapshot, screenshot, layout and title

Commands (exact outcomes):
```text
$ agent-desktop list-displays
{"ok":true,"command":"list-displays","data":[{"bounds":{"height":1080.0,"width":1920.0,"x":0.0,"y":0.0},"id":"2","is_primary":true,"scale":1.0}]}

$ agent-desktop list-windows --app anvil
{"ok":true,"data":[{"accessible":true,"app_name":"anvil","bounds":{"height":820.0,"width":1180.0,"x":370.0,"y":84.0},
  "id":"w-49449","is_focused":true,"minimized":false,"pid":54289,"title":"Anvil","visible":true}]}

$ agent-desktop snapshot --app anvil --window-id w-49449 -i --compact
{"ok":true,"data":{"complete":true,"ref_count":20,"snapshot_id":"sekgvr26vhar4", ...,
  "window":{"id":"w-49449","title":"Anvil"}}}
# webarea node: {"name":"超级 Bot · Anvil","role":"webarea","states":["focused"]}
# sidebar refs: 搜索(sidebar-search), 工作台(nav-workbench), 对话(nav-chat), 会议(nav-meetings),
#   超级 Bot(nav-superbot), 工具与自动化(nav-tools-trigger combobox), #tools-menu role=menu,
#   新会话, 搜索会话或项目…(chat-history-search), 显示已归档 switch
# /superbot disabled refs: 启用超级 Bot button, 主动跟进 switch(sb-proactive-switch,value=0,disabled),
#   空闲分钟数（1–1440） textfield(sb-idle-input,value=60,disabled), 保存 disabled,
#   给超级 Bot 的消息 textfield(sb-composer), 发送 disabled
$ agent-desktop screenshot --window-id w-49449 docs/evidence/superbot-gate/desktop/01-superbot-disabled-zh.png
{"ok":true,"data":{"format":"png","height":932,"path":"...01-superbot-disabled-zh.png","scale_factor":1.0,"width":1292}}
```
App log (`data/logs/anvil.log`) at startup:
```text
window-options: requested=1180x820 min=360x560
window-options: initialURL=/superbot
pi: bundled runtime unavailable at <base>/bundled-pi (from ANVIL_BUNDLED_PI_DIR): cannot locate Anvil's install resources: unknown path
shell: installed the runtime shell extension (2 file(s) in <base>/home/.pi/agent/extensions/anvil-shell)
browser bridge listening on 127.0.0.1:59958
layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false
i18n-title: title=超级 Bot · Anvil
i18n: language=zh-CN htmlLang=zh-CN
```
Screenshot `01-superbot-disabled-zh.png` (window-id only, 1292x932 incl. shadow) shows sidebar/nav/timeline fully rendered, `超级 Bot` heading, disabled banner (`超级 Bot 未启用`), settings (proactive off, idle 60), empty timeline/tasks, no overflow/blank. No `node`/Pi child process and no `<data>/superbot` directory existed (`ls .../data/superbot` -> No such file or directory; `pgrep -P <pid>` -> none).

## 2. Navigation, tools menu, fallback, language switch

All ref-based clicks below are headless semantic actions unless noted.

| Check | Command / outcome |
|---|---|
| Sidebar 对话 | `click @sekgvr26vhar4:e3` -> `delivered_unverified` (AXPress), new snapshot webarea `对话 · Anvil`. `/chat` renders the no-model empty state (`尚未启用模型`, `打开设置 → 模型`) with disabled composer (`暂时无法发送消息`); screenshot `02-chat-noruntime.png`. |
| Sidebar 工作台 | `click @sekgvr26vhar4:e2` -> `delivered_verified`, webarea `工作台 · Anvil`, page shows greeting/dashboard and no history. |
| Sidebar 超级 Bot | `find --name "超级 Bot" --role link` -> `@s3rw0s3lzjphzm:e5`, click -> `delivered_verified`, webarea `超级 Bot · Anvil`. |
| Tools menu open | `click` on combobox `nav-tools-trigger` -> `surfaces:[{"title":"工具与自动化","type":"context_menu","item_count":10}]`; `find --role menuitem` returned 8 entries: `资源库, Skill, MCP, 连接器, 定时任务, 渠道, Bot 设置, 设置`; screenshot `03-tools-menu-open-zh.png`. |
| Bot settings via Tools menu | `click @s15dl4ln4uwwuq:e7` (`Bot 设置`) -> webarea `Bot · Anvil`; page shows `新建 Bot`, `Default Agent`, `导入`(disabled), `添加子 Bot`, `发起对话`, tabs `基础配置 / 指令与工具 / 子 Bot 0 / 权限边界 / 运行记录`; screenshot `04-agents-via-tools-menu-zh.png`. Original `/agents` management page remains reachable. |
| Fallback nav -> legacy | Open Tools menu, `find --name "恢复原导航"` -> `@s1ipe6mqsd0f3r:e1`, click -> sidebar links become `nav-workbench 工作台, nav-chat 对话, nav-meetings 会议, nav-agents Bot, nav-tools-trigger 工具与自动化` (Super Bot entry removed from sidebar, `/agents` back in primary nav). |
| Restore Super Bot nav | Open Tools menu, `find --name "恢复超级 Bot 导航"` -> click -> sidebar links become `nav-workbench 工作台, nav-chat 对话, nav-meetings 会议, nav-superbot 超级 Bot, nav-tools-trigger 工具与自动化`. |
| Language zh -> en | Settings page (`设置 · Anvil`) combobox `界面语言` value `简体中文`. `agent-desktop select` returned `ACTION_FAILED` `"Select refused to reuse a menu that was already open"` because the hidden in-DOM `#tools-menu` role=menu is exposed as a menu surface. Worked around with keyboard: `focus <combobox>` (`AXFocused` delivered_verified) + `press space`, `press down`, `press return` (`CGEventPostToPid`, delivered_unverified) -> log `i18n: language=en-US htmlLang=en-US`, webarea `Settings · Anvil`, sidebar `Dashboard / Chats / Meetings / Super Bot / Tools & Automation`, labels `Interface language = English`. Screenshot `05-settings-language-en.png`. |
| English /superbot + tools | Click `Super Bot` -> webarea `Super Bot · Anvil`; compact snapshot labels all English (`Enable Super Bot`, `Proactive follow-ups` value 0 disabled, `Idle minutes (1–1440)` 60 disabled, `Save`, `Message to Super Bot`, `Send` disabled); screenshot `06-superbot-disabled-en.png` shows no zh remnant. Tools menu English items: `Library, Skills, MCP, Connectors, Schedules, Channels, Bot settings, Settings`; fallback button `Restore original navigation`. |
| Language en -> zh | Settings -> focus `Interface language` + `press space`, `press up`, `press return` -> log `i18n: language=zh-CN htmlLang=zh-CN`, sidebar/title back to Chinese. |

**会议 route observation (isolated launch):** clicking sidebar `会议` (`@sekgvr26vhar4:e4`) returned `delivered_verified` but the DOM stayed on Workbench with the link focused; the app then stopped answering AX (`list-windows` flipped `accessible:false`, snapshot returned `APP_UNRESPONSIVE` `AXWindows -25204`/`TIMEOUT` for >5 minutes; CPU ~1.7%). `sample 54289` shows the main thread blocked in:
`WebPageProxy::startURLSchemeTask -> tauri::webview::on_message -> anvil::meetings::commands::meeting_devices -> anvil::meetings::devices::list_devices -> cpal::HostTrait::input_devices -> coreaudio ... AudioUnitSetProperty -> mach_msg`.
Stack excerpt kept at `.tmp/superbot-gate/desktop-main/meetings-hang-sample.txt`. This is pre-existing Meetings device enumeration blocking the app main thread in this isolated launch (no Super Bot code involved); the own PID 54289 was verified and terminated, then Launch 2 was started for the remaining checks. 会议 page load could not be completed; not fixed in this gate (out of Super Bot scope). See Findings.

## 3. Default-disabled isolation, enable/disable, settings validation, approvals

**Before enabling (real desktop):**
- `/superbot` shows `超级 Bot 未启用` banner; compact snapshot states: `主动跟进` switch value `0` `disabled`, `空闲分钟数（1–1440）` value `60` `disabled`, `保存` `disabled`, `发送` `disabled`; `agent-desktop is --property enabled` returned `result:false` for send and proactive switch.
- Composer is editable but inert while disabled: `set-value` headless failed (`ACTION_FAILED` post_action_verification; AXValue not committed by React controlled textarea); `agent-desktop --headed type <sb-composer> "停用态草稿-不应发送"` succeeded (`delivered_verified`, post_state value = text) while `发送` stayed `result:false`; `--headed clear` emptied it (`delivered_verified`). No send occurred and `<data>/superbot` was still absent.
- `find --text "待确认操作"` -> 0; exact-name `待确认操作` -> 0; `浏览器面板` -> 0; `当前没有任务。` -> 1; `还没有消息。输入一条消息开始，或等待主动跟进。` -> 1. No approvals/browser pane/tasks while host has none.
- Process children `pgrep -P 56495` -> none; no Pi/node process; `ls data/superbot` -> no such directory.

**Enable via UI:**
```text
find --name "启用超级 Bot" --role button --exact -> @sycmpjn9dxe19:e1
click ... -> ok:true, delivered_verified
snapshot: 停用超级 Bot button; 主动跟进 enabled value 0; 空闲分钟数 value 60 enabled; 保存 enabled;
          发送 disabled (empty draft); 停止全部任务 disabled
ls data/superbot -> state.json (created only now, 222 bytes)
```
`state.json` immediately after enabling:
```json
{"config":{"enabled":true,"proactive":false,"idleMinutes":60},
 "messages":[],"tasks":[],"pending":[],"followed":[],"lastFollowupDay":null,
 "resolvedApprovals":[],"seq":0}
```

**Proactive toggle:** `get --property value` -> `"0"` (default off). Click -> value `"1"`, `state.json` `"proactive": true`. Click again -> value `"0"`, `state.json` `"proactive": false`.

**idleMinutes validation (1..1440):** typed via `--headed clear` + `--headed type` on `sb-idle-input`, then clicked `保存`:
- value `0` -> exact statictext `空闲分钟数必须是 1 到 1440 的整数。` present (1), `state.json` idleMinutes stays `60`.
- value `1441` -> same error present (1), `state.json` stays `60`.
- value `30` -> error count `0`, `state.json` `"idleMinutes": 30`, input value `"30"`.
All `保存` clicks returned `delivered_verified`.

**Send synthetic message (host failure path, no real Pi/model):**
```text
--headed type sb-composer "合成消息-隔离测试" -> delivered_verified
click 发送 -> delivered_verified
```
`state.json` then contained:
```json
"messages":[
 {"id":"msg-1","role":"user","text":"合成消息-隔离测试","at":1798243712800},
 {"id":"msg-2","role":"system","text":"superbot: 模型推理失败：superbot: bundled Pi is unavailable: cannot locate Anvil's install resources: unknown path","at":1798243712800}]
```
UI `find --name <exact>` matched both statictexts and role labels `你` / `系统`; `pgrep -P <pid>` had no Pi/node child (bundled Pi unavailable, no PATH fallback); screenshot `07-superbot-enabled-message-zh.png` shows the enabled page, timeline messages, empty tasks, idle 30, proactive off, no overflow.

**Approvals / browser pane (host-only):** with enabled state and no model to request an action/browser task, exact-name `待确认操作` -> 0 and `浏览器面板` -> 0; no approval section/pane is rendered. Approvals cannot be injected from the UI/model (existing automated contract tests cover forged/expired/one-time approval; real desktop approval card presentation remains unverified without a model-backed pending action).

**Disable via UI:** `click` `停用超级 Bot` (`@s22mwa32gphwpg:e1`) -> `delivered_verified`; compact snapshot: `启用超级 Bot` button back, `主动跟进` disabled 0, `空闲分钟数` disabled value `30`, `保存`/`发送` disabled; disabled banner present (1); message statictext still present (1); `state.json` `"enabled": false` with both messages intact; `待确认操作` 0, `浏览器面板` 0; screenshot `08-superbot-disabled-records-zh.png`.

**Restart persistence (Launch 3, same data dir):** relaunched `/superbot`; AX snapshot showed disabled state with `启用超级 Bot` button, `主动跟进` value `0` disabled, `空闲分钟数` value `30` disabled, `保存`/`发送` disabled; disabled banner (1), user message (1), system failure message (1) all rendered; `state.json` unchanged (`messages` still 2 entries, no replay). Screenshot `10-superbot-restart-persisted-zh.png`. After clean exit `state.json` sha256 stayed `7faff449e3a70af94558142ed1a784da5a8e76bac1e7965ec2da0fa2dfb9908d` (disabled shutdown did not rewrite state).

## 4. Ordinary chat / legacy pages regression on real desktop

- `/chat` (via sidebar `对话`) loads in the real WebView: document title `对话 · Anvil`; page shows `尚未启用模型` + `打开设置 → 模型`; composer textfield (`继续追问，或 @ 引用文件、/ 选择 Skill…`) has AX state `disabled`, `is --property enabled` -> `false`; `--headed type` and headless `set-value` both returned `TIMEOUT` `actionability_timeout` with `enabled` check `fail: live enabled state is false`. Therefore a synthetic draft could not be entered on `/chat` in this isolation (no bundled Pi / no catalog runtime / model). Screenshot `02-chat-noruntime.png`.
- Route round trip `/chat -> /superbot -> /chat`: after returning to `/superbot` the host timeline message (`合成消息-隔离测试`) and disabled banner were still present; returning to `/chat` restored the `/chat` page (webarea `对话 · Anvil`) with no error and no layout overflow. This verifies navigation does not break the ordinary route or the Super Bot host timeline; **chat draft preservation / composer model-thinking menu on `/chat` could not be exercised because the composer is disabled without a runtime.**
- Legacy tools pages loaded one by one from Tools menu (real desktop, isolated data, no account actions): `资源库 · Anvil`, `Skill · Anvil`, `MCP · Anvil`, `连接器 · Anvil`, `定时任务 · Anvil`, `渠道 · Anvil`, `Bot · Anvil` (`/agents`), `设置 · Anvil`. Settings navigation `记忆` opened the memory section (search field `搜索记忆…`, `清空`, memory input with placeholder, `保存`); no memory entries were created or deleted. Empty-state pages showed no errors and no unhandled crash.
- App log across all navigations: every `layout-probe` line reported `overflow=false`; only `i18n-title`/`i18n`/`layout-probe`/`browser: settled no webview` lines were written after startup; grep for `error|fail|warn|console` found no frontend error reports. A browser bridge listener was bound on a loopback ephemeral port (`127.0.0.1:61721` after restart); no child WebView was created without a browser task (`browser: page (no webview)` / `settled no webview`).
- No message was sent on `/chat`; no real model/connector/channel/schedule operation was triggered.

## 5. Resize, keyboard basics, clean shutdown, isolated data audit

- **Resize:** `agent-desktop resize-window --window-id w-49460 --width 900 --height 640` -> `delivered_verified`, window bounds `900x640`, log `layout-probe: viewport=900x640 scrollWidth=900 clientWidth=900 overflow=false`; screenshot `09-superbot-narrow-900x640.png` shows responsive icon-collapsed sidebar and stacked panels without horizontal overflow (content below fold scrolls). Resize back to `1180x820` -> `delivered_verified`, log `layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false`.
- **Keyboard basics:** combobox language change by `focus` + `space/down/return` worked and persisted (`i18n: language=en-US`, then back `zh-CN`). `--headed press cmd+k --app anvil --window-id w-49460` opened the global search dialog: `find --name "搜索页面、Bot、任务…"` matched `dialog:快速跳转` combobox with states `["focused","expanded"]`; headless `press escape` closed it (dialog/combobox gone, page controls back). Tools menu: opening via AXPress listed 8 menuitems; `press down` moved focus from `资源库` to `Skill`; however `press escape` (headless and headed) was implemented by agent-desktop as `AXCancel` (semantic misuse for a WebView DOM handler) and did not close the React menu; clicking a menu item (`设置`) and route change closed it normally.
- **Physical pointer limitation:** `agent-desktop --headed mouse-click --xy ...` at points over the window (outside area and the verified center of the `启用超级 Bot` button) and `--headed click @ref` (CGClick) reported `delivered_unverified`/`succeeded` but produced no state change (menu stayed open, button did not toggle, route did not change). This appears to be an agent-desktop physical-pointer delivery limitation in this session (window `is_focused: true` from `focus-window`; AX/typed keyboard actions work). It is not counted as an app defect; outside-click menu dismissal and physical double-click/hover/drag were not verified.
- **Clean shutdown:** every instance was stopped only by `kill -TERM <pid>` after verifying `ps -p <pid> -o command=` equals `/Volumes/work/anvil-target-superbot/debug/anvil`. After each stop `ps -p` reported gone, `pgrep -P <pid>` reported no children, and a global scan for `anvil-target-superbot/debug/anvil` found none. The app's own window closed with the process; no other app/window was closed or focused.
- **Isolated data dir audit (`<base>/data`, `<base>/home`):** only expected runtime files were written:
  `data/catalog.sqlite(+shm/wal)`, `data/sessions.sqlite(+shm/wal)`, `data/meetings/meetings.sqlite3(+shm/wal)`, `data/logs/anvil.log`, `data/preferences.json` (language preference), and **only after enable** `data/superbot/state.json` (222 bytes, sha256 above). `home/.anvil/bin/anvil-{browser,channel,connector,memory,schedule}.mjs`, `home/.anvil/{bridge.json,browser.json}`, `home/.pi/agent/extensions/anvil-shell/{index.ts,resolver.ts}` were written inside the temp HOME (not the real home). `tmp/` and `webview/` had no files. No superbot storage existed before enable.

## 6. Findings and limitations

1. **Meetings route hangs the main thread in isolated launch** (`会议` click at PID 54289 / `w-49449`): stack shows `meeting_devices` -> `cpal` CoreAudio `AudioUnitSetProperty` waiting in `mach_msg` on the main thread, freezing the app (AX `accessible:false`, snapshot `APP_UNRESPONSIVE`, screenshot frozen on Workbench with 会议 focused). Reproduced deterministically in Launch 1 (terminated own PID after >5 min). Not Super Bot code and not fixed (would widen scope); needs a separate investigation/Windows check. `会议` page load is therefore unverified on real desktop in this gate.
2. **`/chat` cannot enter a draft in this isolation** because the composer is disabled when no runtime/model is enabled (`enabled = sample || live !== null`, `liveReady` requires an available runtime + enabled model). Real desktop ordinary-chat draft preservation, queue/steer/stop, streaming and composer menus remain unverified; they need a staged local bundled Pi/model fixture (explicitly out of scope here) or an approved synthetic runtime fixture.
3. **No real Pi/model/side effects**: empty `ANVIL_BUNDLED_PI_DIR`; enabling and sending produced the honest UI/system message `superbot: 模型推理失败：superbot: bundled Pi is unavailable...`, with 0 Pi/node children. Approval cards, browser sub-agent/right-side pane, steering/handoff, capabilities actions and real connector/channel/schedule operations could not be triggered from the UI and remain unverified on desktop. Their automated contract/loop tests stand as previously recorded.
4. **agent-desktop limitations met:** hidden `#tools-menu` role=menu makes `select` refuse (`ACTION_FAILED`, worked around with keyboard focus + keys); headless `type`/`set-value` do not commit to React-controlled textareas (`ACTION_FAILED` post_action_verification, `--headed type` works); `press escape` uses `AXCancel` and does not reach the Tools menu DOM handler (search dialog Escape did close); physical pointer clicks (`CGClick`, `mouse-click --xy`) report success without effect, so outside-click dismissal and physical gestures were not verifiable. These are tooling limitations, **not** app defects and were not "fixed" in code.
5. No Super Bot UI bug was found in the exercised desktop paths; no code fix commit was needed.

## 7. Honest QA mapping (17 cases)

Screenshots under `docs/evidence/superbot-gate/desktop/` were captured with `agent-desktop screenshot --window-id <own-window>` only (never full-screen), showing sanitized synthetic UI of the isolated app.

| Case | Status after desktop run | Desktop evidence / exact remaining subclauses |
|---|---|---|
| TC-SB-BASE | PASS (automated; desktop smoke added) | Automated regression unchanged (§4 decision.md). Desktop smoke: tsc/vite dist loads, routes render at 1180x820 and 900x640 with `overflow=false`, no error log lines. Windows/Linux still untested. |
| TC-SB-COLD | **PARTIAL** | Fresh isolated dir launched disabled: no `data/superbot`, no Pi/node children, disabled banner/controls, no auto work; `/chat` route loads. Remaining: seed legacy synthetic virtual-session DB and start with it; send a real ordinary message (composer disabled without runtime); verify notification/schedule stay quiet. |
| TC-SB-CHAT | BLOCKED | `/chat` real desktop load + roundtrip verified; composer disabled with no runtime so streaming/queue/steer/stop/new-session shortcut while Super Bot runs could not be exercised. Needs bundled Pi/model fixture. |
| TC-SB-NAV | **PARTIAL** | Real desktop: zh/en sidebar labels, 工作台/对话/超级 Bot routes, tools menu `Bot 设置` -> original `/agents` page usable, fallback nav toggle both directions, lazy `/superbot` separate chunk, single timeline, no wrong-language copy. Remaining: `/chat` composer disabled without runtime, so ordinary chat draft preservation across Super Bot switching and composer model/thinking menus are unverified; 会议 click hang (Finding 1) prevented checking its route. |
| TC-SB-MEM | BLOCKED | Real desktop settings 记忆 section renders (search/clear/input/save) with isolated DB; no memory read/inject/delete can be exercised without a runtime/model. Remaining: synthetic memory + disabled/deleted/restart injection checks with bundled Pi/model. |
| TC-SB-DELEGATE | BLOCKED | Needs local bundled Pi/model and synthetic session/agent fixtures; no real service calls made. |
| TC-SB-RACE | PASS (automated) | Unchanged; no desktop dependency. |
| TC-SB-WEB | BLOCKED | No model to request a browser task; right-side pane stayed hidden (`浏览器面板` absent) in enabled/disabled desktop states; real WebView/plan/steering not run. |
| TC-SB-TAB | BLOCKED | Needs two-tab real WebView fixture + bundled Pi/model; desktop tab switching/stop/takeover not run. |
| TC-SB-POLICY | PASS (automated) | Unchanged; no external send performed on desktop. |
| TC-SB-IDLE | PASS (automated; desktop settings UI added) | Automated controlled-clock suite unchanged. Desktop verified: proactive default off, independent toggle on/off persisted, idleMinutes 0/1441 rejected with error and state unchanged, 30 saved/persisted; actual scheduled reminder delivery still only automated. |
| TC-SB-FAIL | PASS (automated; desktop Pi-unavailable path added) | Desktop enabled-send with empty bundle showed visible system error, app stayed responsive, disable+restart preserved records without replay, old routes/tools pages loaded after failure, no child process leak; other simulated failure modes remain automated. (Separate pre-existing 会议 hang recorded in Findings, outside super bot.) |
| TC-SB-SPEED | BLOCKED | No real WebView/browser fixture/model; requires ≥5 real runs per mode. |
| TC-SB-TOOLS | **PARTIAL** | Real desktop loaded library/skills/MCP/connectors/schedules/channels/agents/settings + memory section with isolated data, no errors, no accounts touched; 会议 route hung (Finding 1). Remaining: save/cancel and create/run operations on those tool pages with isolated fixtures, real connector/channel/schedule behavior, and 会议 page. |
| TC-SB-COVER | PASS (automated) | Unchanged; desktop capability/approval real-service calls not run. |
| TC-SB-REF | PASS (automated, fake DOM) | Unchanged; not a real WebView acceptance (real desktop ref scenario remains blocked under TAB/COMPAT/WEB). |
| TC-SB-COMPAT | BLOCKED | Real desktop forms with delayed mount, layout shifts, overlays and invalid targets, old CLI replies and risk refusal were not run; needs bundled Pi/model. |

Summary: 7 PASS (6 automated + desktop smoke additions for BASE/IDLE/FAIL), 3 PARTIAL (COLD, NAV, TOOLS), 7 BLOCKED, 0 FAIL. Full acceptance remains **BLOCKED** for real Pi/model turns, browser sub-agent/right-side pane, approvals from model actions, real services/accounts, 会议 desktop route (hang), `/chat` interactive/draft regression without runtime, Windows/Linux, and performance comparison.

## 8. Cleanup confirmation

- Own app processes terminated: PID 54289 (`w-49449`), 56495 (`w-49460`), 64349 (`w-49477`); each verified as the debug binary before SIGTERM. `ps`/`pgrep` confirmed no remaining app or child processes.
- No other process/window/app was launched, modified, or quit; `/Applications/Anvil.app` untouched; real `~/.anvil` / `~/.pi` not used.
- Temp workspace `<worktree>/.tmp/superbot-gate/desktop-main` (git-ignored) retains launch script, PID, `cmds.log`, `data/logs/anvil.log`, `meetings-hang-sample.txt` for inspection; screenshots were copied/committed under `docs/evidence/superbot-gate/desktop/`.
- `.qa/` untouched; no merge/push/tag.
