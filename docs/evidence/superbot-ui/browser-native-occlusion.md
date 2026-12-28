# BROWSER-NATIVE-OCCLUSION — park the native browser view under DOM modals and floating surfaces

- Date: 2026-12-28
- Base commit: `d798e66` (`[SUPERBOT-INLINE-CRED] Use securely stored inline login credentials and auto-continue after credential card`)
- Task ID: `BROWSER-NATIVE-OCCLUSION`
- Worktree: `/Volumes/work/anvil-wt/browser-native-occlusion` (branch `fix/browser-native-surface-occlusion`)

## Symptom

User screenshot of Super Bot's right-side browser pane (native child webview)
covering the right half of the Super Bot credential modal: the dialog backdrop
and dialog card stopped where the native page began. The user asked why the
browser picture "floats" so that popups get covered.

## Root cause

On macOS/Windows the browser pane is a real child webview (`browser_bounds`
places it over `chat-browser-view`), not DOM. The OS composites it above the
app's own page, so no DOM `z-index` and no backdrop can cover it. Any modal
(image preview, chat history drawer, global search, schedule/meeting dialog,
context menu) that opens while the rail or Super Bot pane holds a page was
drawn underneath the page. The pane only parked the view (zero bounds) when its own box collapsed;
it had no notion of DOM UI that needs to sit above it.

## Fix

Frontend only; no backend, host command or browser-debug API changes. Zero
bounds is the existing park mechanism — the host moves the webview off-screen
without touching the page, so URL, tabs and page state survive.

- `frontend/src/chat/nativeSurface.ts` (new): `nativeSurfaceOccluded(pane,
  root = document)` answers whether the native view must be parked.
  - Modal surfaces force occlusion regardless of geometry (a modal backdrop
    owns the whole window): `[role="dialog"][aria-modal="true"]`,
    `[role="alertdialog"][aria-modal="true"]`, `dialog[open]`.
  - Floating surfaces park the view only where they overlap the pane rect
    (strict area intersection; touching edges or a zero-area box cover
    nothing): `[role="menu"]`, `[role="listbox"]`,
    `[data-native-surface-occluder]`. All existing portal menus already carry
    `role="menu"` (`MessageMenu`, `PathActionMenu`, `TextContextMenu`,
    `SelectionMenu`, `ChatHistoryPanel`, Super Bot attachment drawer, composer
    menus), so no markup was added to them.
  - A missing or zero-area pane rect means no native view is on screen: only a
    modal still reports occlusion; floating surfaces do not.
  - `NATIVE_SURFACE_ATTRIBUTES = ['role', 'aria-modal', 'open',
    'data-native-surface-occluder']` is the attribute filter the observer uses.
- `frontend/src/pages/chat/ChatRail.tsx` (`LiveBrowser` measurement effect, shared
  by the chat rail and Super Bot's right pane):
  - `measure()` keeps the existing measured rect (including the 8px rail grip)
    and reports `{x:0,y:0,w:0,h:0}` when `nativeSurfaceOccluded(measured)` is
    true. Existing key dedup means a steady occlusion state costs no repeated
    IPC.
  - A coalesced `MutationObserver` on `document.body` (`childList` + `subtree`,
    attributes filtered to the list above) schedules one `report()` per
    animation frame, so parking/restoring reacts as soon as a dialog or menu
    mounts, unmounts or flips `aria-modal`. The existing 300 ms sampler,
    resize/scroll/pointerup/mouseup listeners and ResizeObserver remain as
    fallback.
  - Cleanup cancels both rAF handles, disconnects both observers, clears the
    interval, removes listeners and sends the zero rect on unmount (unchanged
    behavior).
  - The `iframe` platform path returns before any of this, exactly as before.

## Behavior summary

| DOM state | Pane rect exists | Result |
|---|---|---|
| modal dialog / alertdialog(`aria-modal="true"`) / `dialog[open]` anywhere | yes or no | parked (`0:0:0:0`) |
| menu / listbox / `data-native-surface-occluder` intersecting pane rect | yes | parked until it closes/moves away |
| same surface outside the pane rect (or edge-touching, or zero-sized) | yes | view stays at measured rect |
| any menu / listbox | no | view stays at measured rect |
| no occluding surface | yes | measured rect (unchanged behavior) |
| framed (iframe) platform | any | no bounds call at all |

## Tests

- `frontend/src/chat/__tests__/nativeSurface.test.ts` (new, 11 tests):
  modal dialog forces occlusion regardless of geometry and absence of a pane
  rect; `alertdialog` and `dialog[open]` (closed dialog ignored); non-modal
  `role="dialog"` ignored; scoped `root`; menu overlapping vs outside vs
  edge-touching vs zero-sized; listbox and `data-native-surface-occluder`
  overlap; one overlapping among several surfaces; none when there is no pane
  rect.
- `frontend/src/pages/chat/__tests__/browserNativeOcclusion.test.tsx` (new, 6
  tests): mounting a `[role=dialog][aria-modal=true]` makes
  `browser.bounds` receive `{x:0,y:0,w:0,h:0}` and removing it restores the
  measured `{x:108,y:50,w:392,h:300}`; the pane and its URL stay mounted while
  parked; unrelated DOM churn does not re-send bounds; an overlapping menu
  parks and a non-overlapping menu does not; setting/removing `aria-modal`
  after mount flips parking via the attribute observer; framed pages never
  call bounds; unmount parks the view and stops DOM watching.
- Existing suites covering `LiveBrowser`, the rail, tabs and the Super Bot
  browser pane remain green: `browserPane.test.tsx`, `superbot.test.tsx`,
  `sidebar.test.tsx`, `session.test.tsx`, `subagentNative.test.tsx`,
  `composerGrow.test.tsx` — 6 files / 197 tests.

## Validation

Logs in `.tmp/browser-occlusion-frontend-test.log` and
`.tmp/browser-occlusion-frontend-build.log` (git-ignored).

| Command | Exit | Result |
|---|---|---|
| `npm --prefix frontend test -- --run src/chat/__tests__/nativeSurface.test.ts src/pages/chat/__tests__/browserNativeOcclusion.test.tsx` | 0 | 2 files / 17 tests passed |
| `npm --prefix frontend test -- --run src/pages/chat/__tests__/browserPane.test.tsx src/pages/superbot/__tests__/superbot.test.tsx src/pages/superbot/__tests__/sidebar.test.tsx src/chat/__tests__/session.test.tsx src/pages/chat/__tests__/subagentNative.test.tsx src/pages/chat/__tests__/composerGrow.test.tsx` | 0 | 6 files / 197 tests passed |
| `npm --prefix frontend test -- --run` | 0 | 147 files / 1395 tests passed |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` succeeded |
| `git diff --check` | 0 | clean |

## Limitations

- No real desktop GUI / `agent-desktop` check in this pass by instruction (one
  isolated real-desktop E2E may be active). Coordinator runs the isolated
  real-desktop acceptance after this lands: reap the Super Bot credential
  modal over a kept handoff browser pane and a chat context menu over the rail
  pane.
- jsdom has no layout, so tests stub `getBoundingClientRect` on the pane and
  surface elements; the geometry passed to `browser_bounds` is checked
  unchanged, but actual WKWebView/WebView2 compositing is not exercised here.
- Beyond the brief's `[role="dialog"][aria-modal="true"]` / `dialog[open]`
  selectors, `[role="alertdialog"][aria-modal="true"]` is included because the
  app's confirm dialogs (e.g. workspace unbind over an open chat) are modals
  too and would otherwise still be covered.
- Hover tooltips (`role="tooltip"`) are not treated as occluders; they are
  transient and were out of scope.
- `npm ci` in this worktree ran under the host's Node v22.19.0 (`.nvmrc` asks
  for 24.16.0, not installed on this macOS host) and warned about jsdom 31's
  engine range (`^22.22.2 || ^24.15.0 || >=26`); install, all 1395 tests and the
  production build succeeded.
