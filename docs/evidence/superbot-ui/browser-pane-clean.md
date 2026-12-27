# SUPERBOT-BROWSER-PANEL — remove browser pane title and running hint chrome

- Date: 2026-12-27
- Base commit: `fa19ea0` (`[SUPERBOT-JSON-RETRY] Retry once when the model violates the coordinator JSON envelope`)
- Task ID: `SUPERBOT-BROWSER-PANEL`
- Worktree: `/Volumes/work/anvil-wt/pi-superbot-integration`

## What changed

- `frontend/src/pages/superbot/SuperbotPage.tsx`: the browser pane aside
  (`data-testid="superbot-browser-pane"`) no longer renders the visible
  `浏览器面板` `<h2>` title or the `superbot-browser-hint` paragraph. While a
  browser task is queued/running the pane renders no header/toolbar row at all;
  when idle or handed off it renders only a compact right-aligned toolbar
  (`sb-browser-toolbar`) with the existing `superbot-browser-close` button
  (`收起面板` / Hide pane). The aside keeps the non-visible
  `aria-label={t('superbot.browser.title')}`; `LiveBrowser`, tabs, address bar
  and browser wiring are untouched.
- `frontend/src/pages/superbot/superbot.css`: replaced `.sb-panel-head`,
  `.sb-panel-head h2` and `.sb-browser-panel > .sb-hint` with a minimal
  `.sb-browser-toolbar` (flex-end, 4px/12px padding, no border) so the browser
  body fills the pane.
- `frontend/src/i18n/catalogue.ts` + `CATALOGUE.md`: removed the unused
  `superbot.browser.activeHint` key from zh/en and the catalogue doc. Kept
  `superbot.browser.title` (aria-label only, no visible text) and
  `superbot.browser.close`.

## Tests updated

- `frontend/src/pages/superbot/__tests__/superbot.test.tsx`:
  - idle `browser-show` pane no longer contains `浏览器面板` or a hint, shows
    the `收起面板` close button, and close still hides the pane and clears
    browser bounds;
  - running browser task renders the pane with no title text, no hint and no
    close button; after handoff the close button appears, the pane still has
    no title/hint, and closing it works.
- `frontend/src/pages/superbot/__tests__/sidebar.test.tsx`:
  - idle browser pane replacing the sidebar has no `浏览器面板` text and keeps
    the close button;
  - running browser task pane has no title text, hint or close button.

## Validation

Logs in `.tmp/browser-pane-frontend-test.log` and
`.tmp/browser-pane-frontend-build.log` (git-ignored).

| Command | Exit | Result |
|---|---|---|
| `npm --prefix frontend test -- src/pages/superbot/__tests__/superbot.test.tsx src/pages/superbot/__tests__/sidebar.test.tsx src/i18n --run` | 0 | 4 files / 91 tests passed |
| `npm --prefix frontend test -- --run` | 0 | 145 files / 1378 tests passed |
| `npm --prefix frontend run build` | 0 | `tsc -b && vite build` succeeded; `SuperbotPage-*.{js,css}` emitted |
| `git diff --check` | 0 | clean |

## Limitations

- Frontend-only verification via Vitest DOM assertions and the production
  build; no real desktop GUI / Windows 10 22H2 real-machine visual check was
  run in this pass.
- No backend edits, new dependencies or external services.
