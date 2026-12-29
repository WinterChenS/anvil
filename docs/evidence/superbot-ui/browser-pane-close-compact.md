# UI-BROWSER-CLOSE-01 — compact overlay close button for Anvi browser pane

- Date: 2026-12-29
- Base commit: `fefa349` (`[ANVI-ARCH] Record real desktop E2E acceptance and rebuilt DMG evidence`)
- Branch: `feature/browser-pane-close`
- Worktree: `/Volumes/work/anvil-wt/browser-pane-close`

## Why

The Anvi browser pane still rendered a dedicated `.sb-browser-toolbar` row
(~36–40px tall) whose only content was the text button `收起面板` / `Hide pane`.
That row consumed a full band of vertical space above the embedded
`LiveBrowser` page, most noticeably in the narrow `<=900px` bottom sheet.

## What changed

Frontend-only, scoped to the Anvi `superbot` page; no new dependencies, no
Rust/backend edits, no changes to the ordinary Agent browser component
(`ChatRail.tsx`) or its global `.chat-browser*` rules.

- `frontend/src/pages/superbot/SuperbotPage.tsx`:
  - Removed the `.sb-browser-toolbar` wrapper from the
    `data-testid="superbot-browser-pane"` aside.
  - The `data-testid="superbot-browser-close"` control is now an icon-only
    button (`type="button"`, class `sb-browser-close`) using the existing
    `Icon` component (`panel`, 14px). It has no visible text and exposes the
    existing i18n key `superbot.browser.close` through both `aria-label` and
    `title` (`收起面板` / `Hide pane`).
  - Clicking it still calls `setBrowserPaneOpen(false)`; while a browser task
    is `queued`/`running` (`browserTaskRunning`) the button is still hidden
    (`null`) and the pane stays pinned open. i18n key/copy were reused
    unchanged, so both zh/en catalogues stay valid.
  - The aside keeps `aria-label={t('superbot.browser.title')}` with no visible
    title text.

- `frontend/src/pages/superbot/superbot.css`:
  - Deleted the `.sb-browser-toolbar` rule (no more in-flow toolbar row).
    `.sb-browser-body` / `.sb-browser-body .chat-browser` already use
    `flex: 1; height: 100%; min-height: 0`, so `LiveBrowser`'s tab strip,
    address bar and `.chat-browser-view` now start at the top of the pane and
    gain the full former toolbar height. Native `browser_bounds` measurement in
    `LiveBrowser` is untouched.
  - Added `.sb-browser-close`: `position: absolute` (out of document flow),
    `z-index: 4`, `top: 1px`, `right: var(--space-4)` (8px), `26px × 26px`
    circle (`--r-full`), `border: 1px solid var(--border)`, `background:
    var(--surface)`, `color: var(--muted)`, `box-shadow: var(--shadow-sm)`,
    default `opacity: 0.86`. Hover/focus-visible/active states use existing
    semantic tokens only (`--border-strong`, `--surface-2`, `--surface-3`,
    `--fg`, `--shadow-md`, `--accent` outline); `:focus-visible` shows a 2px
    accent outline and full opacity.
  - Scoped tab-strip reservation, prefixed under `.sb-browser-body` so only this
    Anvi pane is affected and specificity beats the global `.chat-browser*`
    rules regardless of CSS load order:
    - `.sb-browser-body .chat-browser-tabs { padding-right: 38px; }`
    - `.sb-browser-body .chat-browser-tab-new { right: 38px; }`
    This leaves a 4px gap between the overlay button (occupies the rightmost
    8–34px) and the sticky `+` new-tab control (right edge at 38px), both at
    rest and while the tab strip scrolls horizontally.

## Geometry / layering check

- `LiveBrowser` renders `.chat-browser-tabs` (27px tall: 2px top/bottom padding
  + 22px controls + 1px bottom border) above `.chat-browser-bar` and
  `.chat-browser-view`. The 26px overlay button at `top: 1px` sits entirely in
  the tab-strip band (`1–27px`), above `.chat-browser-view`.
- On macOS/Windows the native child webview is placed by the host over
  `.chat-browser-view` only (`LiveBrowser` reports that element's rect, with
  the 8px rail grip offset), not over the HTML tab strip/address bar. Because
  the button never intrudes into `.chat-browser-view`, it cannot be covered by
  or block clicks on the native webview. On iframe platforms the tab strip is
  likewise above the page frame.
- The button has no `role="menu"`/`role="listbox"`/`data-native-surface-occluder`
  markers, so `nativeSurfaceOccluded` is not triggered and does not park the
  webview when the pane opens; existing modal/menu occlusion behavior is
  unchanged.
- Responsive `<=900px`: `.sb-browser-panel` is a fixed bottom sheet with 12px
  top corner radius and `overflow: hidden`. At `top: 1px` (1px inside the 1px
  border) and `right: 8px`, the 26px button stays inside the rounded corner's
  inner clip radius, and the scoped 38px tab-strip inset still reserves its
  space. No media override is needed; the button stays compact and clickable.
- The desktop left-edge resizer (`z-index: 3`) and the close button
  (`z-index: 4` at the opposite top-right corner) do not intersect.

## Tests updated

- `frontend/src/pages/superbot/__tests__/sidebar.test.tsx`:
  - browser pane replacement test now asserts no `.sb-browser-toolbar` exists,
    the close button has `aria-label="收起面板"`, `title="收起面板"`,
    `type="button"`, class `sb-browser-close`, empty text content (icon-only)
    and an SVG icon, and that clicking still closes the pane, restores the
    sidebar/tab and re-enables the sidebar toggle.
- `frontend/src/pages/superbot/__tests__/superbot.test.tsx`:
  - browser-show test asserts the same compact overlay button and still checks
    `browser_bounds` `{x:108,y:50,w:392,h:300}` while open and `{x:0,y:0,w:0,h:0}`
    on close.
  - running/handoff test still asserts the close button is absent while a
    browser task is running, then appears with the accessible label/title and
    icon-only content after handoff and still closes the pane.
  - CSS layout test asserts `.sb-browser-toolbar` is gone, `.sb-browser-close`
    is `position: absolute` at 26×26 (not an in-flow flex item), the scoped
    tab-strip reservation rules exist, and no unscoped `.chat-browser-*`
    selector was added to `superbot.css`.

## Validation

| Command | Exit | Result |
|---|---|---|
| `npm --prefix frontend test -- --run src/pages/superbot/__tests__/sidebar.test.tsx src/pages/superbot/__tests__/superbot.test.tsx src/pages/superbot/__tests__/rich-cards.test.tsx src/pages/superbot/__tests__/anviTrustedUi.test.tsx` | 0 | 4 files / 94 tests passed |
| `npm --prefix frontend test -- --run` | 0 | 149 files / 1431 tests passed |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` succeeded; `SuperbotPage-BaRLuD8o.js` / `SuperbotPage-D01ywZNe.css` emitted |
| `git diff --check` | 0 | clean |

## Limitations

- Frontend verification only (Vitest/jsdom DOM assertions, CSS static checks and
  production build). No real desktop app, `agent-desktop` or window screenshot
  was run in this pass by instruction; coordinator can visually verify the
  overlay position on real desktop and narrow bottom sheet afterwards.
- jsdom has no layout engine, so exact pixel placement (26px button inside the
  27px tab strip, 38px reservation, narrow-sheet corner clipping) is verified by
  static CSS review and DOM assertions, not rendered screenshots. The native
  child webview compositing itself is not exercised here; `LiveBrowser` bounds
  logic and existing occlusion tests remain green.
- `frontend/node_modules` is the pre-existing untracked symlink to the
  integration worktree; it was not modified or committed.
