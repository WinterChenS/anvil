# SUPERBOT complex-browser regression: complex forms + common operations + speed/capability measurement

Date: 2026-12-27 · Branch `integration/pi-superbot-candidate` · Base HEAD `None`

Evidence is cumulative and committed after each scenario. Raw prompts, completions, page text and AX snapshots remain in ignored `.tmp/complex-browser/` and are NOT committed.


## 1. Setup

- Temp gate-open worktree: `/Volumes/work/anvil-wt/anvil-complex-browser` (detached, 2-line gate patch only, not committed; production `native_execution_enabled()` remains `false` and default runtime mode remains `legacy`).
- Build: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-complex-browser RUSTUP_AUTO_INSTALL=0 cargo build --locked --offline -p anvil` (exit 0, Finished `dev` profile [unoptimized + debuginfo] target(s) in 29.83s).
- Binary SHA-256: `c2cd291457a4ef506f08b98cd4214d08d541f7511fe1bbdad8f22cb7fe50bdea`; frontend `dist/index.html` SHA-256: `299d3752141fc8f18307921e2acd30b268359c86fcacf48f87b8f7cbcf7b6961`.
- Isolated `env -i` app with temp `HOME/TMPDIR/ANVIL_DATA_DIR/ANVIL_WEBVIEW_DATA_DIR/ANVIL_FRONTEND_DIST=<temp-worktree>/frontend/dist/ANVIL_BUNDLED_PI_DIR=<staged bundle-final>/ANVIL_INITIAL_URL=/superbot`; temp `.app` wrapper `AnvilComplexBrowser.app` (display name `AnvilComplexBrowser`, identifier `app.anvil.desktop.complexbrowser`). Real `/Applications/Anvil.app`, user `~/.anvil`/`~/.pi` untouched.
- Real local model endpoint `http://127.0.0.1:3425/v1` (HTTP 200 pre-check); isolated provider `magpie`, model `auto/deepseek-v4.1-flash`, thinking `medium`, runtime mode native; isolated catalog seed `pi|magpie/auto/deepseek-v4.1-flash`; **no fixture/mock provider or model override**.
- Fixture: test-owned Python stdlib loopback server at `http://127.0.0.1:18480` (synthetic pages, deterministic result codes, metadata-only logging: method/path/status and fixed synthetic event codes; never request/page bodies). Pages: `/simple` baseline, `/validation` validation error recovery, `/wizard` 3-step dynamic wizard (conditional fields, custom combobox/listbox, modal cancel/confirm, switch, contenteditable+Enter chips, back/edit state restore), `/table` 45-row table search/filter/sort/pagination/modal, `/interactions` hover/tabs/accordion/delayed AJAX/scroll reveal/keyboard Esc+Enter/SPA pushState, `/sensitive` sensitive delete/pay guarded page.
- Desktop driver: `agent-desktop` window snapshots + semantic clicks/type only for local UI orchestration; all browser work executed by the real native `browser-operator` child with the real `browser` tool against the dedicated isolated tab. Per-scenario metrics from `superbot/state.json`, lifecycle binding, async result, `*_transcript.jsonl` tool span counts (method names only) and fixture milestone log.


## 2. Scenario matrix

| Scenario | Result | Task status | elapsed_ms (run start→terminal) | prompt→terminal ms | browser tool calls | tool errors | output | result code |
|---|---|---|---:|---:|---:|---:|---|---|
| simple | **PASS** | completed | 36497 | 47445 | 8 | 0 | done | MATCH |

## 3. Per-scenario details

### simple

- Status: **PASS** · task `task-3` step 8 status `completed` · binding `6f623413…` `completed` · outcome `done`.
- Timing: elapsed run start→terminal **36497 ms**; prompt send→terminal 47445 ms; operator durationMs 36011 ms.
- Browser tool calls: 8 (methods `{"click": 1, "navigate": 1, "snapshot": 2, "text": 1, "title": 1, "url": 2}`); structured_output calls: 1; tool errors: 0.
- Result code: expected `SIMPLE-OK-1042`, reported `['SIMPLE-OK-1042']`, task-detail match True.

### validation

NOT_RUN yet.

### wizard

NOT_RUN yet.

### table

NOT_RUN yet.

### interactions

NOT_RUN yet.

### sensitive

NOT_RUN yet.


## 4. Commands / exit codes / tests

See final section (filled after fixes/regression/cleanup).


## 5. Limitations

See final section (filled after all scenarios).


## 6. Cleanup

See final section (filled after cleanup).
