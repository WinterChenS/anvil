# SUPERBOT-GATE launch and desktop probe (2026-12-26)

Worktree: /Volumes/work/anvil-wt/superbot-isolated (branch feature/superbot-isolated)
Binary: /Volumes/work/anvil-target-superbot/debug/anvil (debug build of 2026-12-26)

## Isolated launch environment
```text
env -i HOME=<tmp>/home TMPDIR=<tmp>/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin \
  ANVIL_DATA_DIR=<tmp>/data ANVIL_WEBVIEW_DATA_DIR=<tmp>/webview \
  ANVIL_FRONTEND_DIST=/Volumes/work/anvil-wt/superbot-isolated/frontend/dist \
  ANVIL_BUNDLED_PI_DIR=<tmp>/bundled-pi (empty: no real Pi resolved) \
  ANVIL_INITIAL_URL=/superbot|/chat|/agents <debug/anvil>
```

Each launch used a fresh temp HOME/TMPDIR/data/webview/empty bundled-pi dir. The only process
killed was the PID stored in that launch directory (command line verified to be the debug binary).
No ~/.anvil, ~/.pi, PATH pi/nvm, /Applications/Anvil.app or user bridge/connector/channel/recipient was used.

## /superbot isolated launch
```text
2026/12/25 20:18:33 starting: dist=<worktree>/frontend/dist data=<worktree>/.tmp/superbot-gate/qa-final-superbot/data webview=<worktree>/.tmp/superbot-gate/qa-final-superbot/webview
2026/12/25 20:18:33 window-options: initialURL=/superbot
2026/12/25 20:18:33 window created; running
2026/12/25 20:18:33 pi: bundled runtime unavailable at <worktree>/.tmp/superbot-gate/qa-final-superbot/bundled-pi (from ANVIL_BUNDLED_PI_DIR): cannot locate Anvil's install resources: unknown path
2026/12/25 20:18:33 shell: installed the runtime shell extension (2 file(s) in <worktree>/.tmp/superbot-gate/qa-final-superbot/home/.pi/agent/extensions/anvil-shell)
2026/12/25 20:18:33 browser bridge listening on 127.0.0.1:63467
2026/12/25 20:18:34 layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false
2026/12/25 20:18:34 i18n-title: title=超级 Bot · Anvil
children(node/pi)=0; superbot storage files=0
```

## /chat isolated launch
```text
2026/12/25 20:18:37 starting: dist=<worktree>/frontend/dist data=<worktree>/.tmp/superbot-gate/qa-final-chat/data webview=<worktree>/.tmp/superbot-gate/qa-final-chat/webview
2026/12/25 20:18:37 window-options: initialURL=/chat
2026/12/25 20:18:38 window created; running
2026/12/25 20:18:38 pi: bundled runtime unavailable at <worktree>/.tmp/superbot-gate/qa-final-chat/bundled-pi (from ANVIL_BUNDLED_PI_DIR): cannot locate Anvil's install resources: unknown path
2026/12/25 20:18:38 shell: installed the runtime shell extension (2 file(s) in <worktree>/.tmp/superbot-gate/qa-final-chat/home/.pi/agent/extensions/anvil-shell)
2026/12/25 20:18:38 browser bridge listening on 127.0.0.1:63469
2026/12/25 20:18:38 layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false
2026/12/25 20:18:38 i18n-title: title=对话 · Anvil
children(node/pi)=0; superbot storage files=0
```

## /agents isolated launch
```text
2026/12/25 20:18:43 starting: dist=<worktree>/frontend/dist data=<worktree>/.tmp/superbot-gate/qa-final-agents/data webview=<worktree>/.tmp/superbot-gate/qa-final-agents/webview
2026/12/25 20:18:43 window-options: initialURL=/agents
2026/12/25 20:18:43 window created; running
2026/12/25 20:18:43 pi: bundled runtime unavailable at <worktree>/.tmp/superbot-gate/qa-final-agents/bundled-pi (from ANVIL_BUNDLED_PI_DIR): cannot locate Anvil's install resources: unknown path
2026/12/25 20:18:43 shell: installed the runtime shell extension (2 file(s) in <worktree>/.tmp/superbot-gate/qa-final-agents/home/.pi/agent/extensions/anvil-shell)
2026/12/25 20:18:43 browser bridge listening on 127.0.0.1:63472
2026/12/25 20:18:43 layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false
2026/12/25 20:18:43 i18n-title: title=Bot · Anvil
children(node/pi)=0; superbot storage files=0
```

## agent-desktop / desktop probe
```text
$ agent-desktop status
{"permissions":{"accessibility":{"state":"granted"},"automation":{"state":"unknown"},"screen_recording":{"state":"granted"}},"platform":"macos","state_root":"<user>/.agent-desktop","version":"1.0.2"}

Before waking the display: `agent-desktop list-displays` -> [] (Display Asleep: Yes in system_profiler);
`list-windows --app anvil` -> only one accessible:false small window (title "Anvil", 123x148). Main window was not
enumerated/exposed while the screen was locked.
`agent-desktop snapshot --app anvil -i --compact` -> ACTION_NOT_SUPPORTED window_without_accessibility_element.
`agent-desktop list-windows` (global) / `focus-window` -> TIMEOUT global_window_inventory_unstable.

After `caffeinate -u -t 2` temporarily woke the display: `list-displays` -> one 1920x1080 display;
`screenshot --screen 0` succeeded but the captured screen is the macOS locked login window (avatar + password field),
not an Anvil window; that image is kept only under the git-ignored `.tmp/` and is NOT committed or used as app evidence.
`screenshot --window-id w-48874` still failed with global_window_inventory_unstable; no AX tree for the app was available.
The locked screen cannot be unlocked without the user password; no attempt was made.

Outcome: isolated process launch / route shell render / no-Pi / no-storage / loopback ephemeral port checks passed;
visual desktop interaction, app screenshots, nav clicks and real-WebView checks are BLOCKED by the locked GUI session.
```
