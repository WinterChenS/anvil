# Super Bot persistent browser pointer overlay evidence (2026-12-26)

Worktree: `/Volumes/work/anvil-wt/superbot-browser-pointer`, branch
`feature/superbot-browser-pointer`, base `20e2ad3` (`[SUPERBOT-CREDENTIAL] Block
saved login reuse on sensitive pages`).

Code commit (no merge/push/tag):

| Commit | Subject | Scope |
|---|---|---|
| `d4fe877` | `[SUPERBOT-UI] Keep Superbot browser pointer visible during native browser tasks` | `browser_runtime.js` (`pointerMode`), `superbot/browser/host.rs` (`Host::set_persistent_pointer` + `AppHost`), `superbot/browser/operator.rs` (enable after observations/reads, disable before cleanup), Rust/Node tests |

No frontend, `bridge.rs`, `BOUND_METHODS`, `anvil-browser` CLI, tab strip,
`active_tab`, `browser::run_legacy`, dependency, ACL or host command changes.
`src-tauri/src/browser.rs` only gains one runtime source test at line ~7822;
production browser code is byte-identical to the base.

## Behavior

- `browser_runtime.js` adds the host-only runtime command `pointerMode`
  (`{enabled: bool}`). `applyPointerMode(true)` ensures the existing
  `#__anvil_action` overlay, keeps the arrow visible at the last action point
  or the viewport center (empty hidden bubble until an action), and returns
  `{enabled:true, persistent:true, visible:true, x, y}`. While persistent,
  `showAction` still moves the arrow/ripple/theme and shows the normal action
  label bubble, but its hold timer hides only `#__anvil_bubble`; the arrow/root
  never auto-hides. `applyPointerMode(false)` (also used for missing/invalid
  `enabled`) clears the timer, hides the root, clears the label and resets
  `lastPointer`; later ordinary actions use the original auto-hide timer
  unchanged. The overlay stays `pointer-events:none`, z-index unchanged and
  already excluded from page text/snapshot via `__anvil_action`/`data-anvil-ui`.
- `Host` gains `set_persistent_pointer(&mut self, _enabled: bool) {}` default
  no-op. `AppHost` implements it as a best-effort, host-only
  `call_on_target_with_timeout(&target, "pointerMode", {enabled}, 900ms)`:
  pinned to the owned target, never active_tab, never through
  `bridge::dispatch_for_target`/`BOUND_METHODS`, errors discarded and retried
  on the next observation; the reply is never logged, emitted or placed in
  progress/events.
- `OperatorCore` wraps every host observation (`observe_with_pointer`) and
  re-asserts the pointer after a successful read; this enables it on the first
  snapshot/action and after every pre/post-act or saved-login observation, so
  it survives same-document actions and re-enables after navigation/reload.
  `close_owned` calls `set_persistent_pointer(false)` before
  `host.cleanup(tab_id, keep_open)` on every terminal path (handoff keep-open,
  normal close, forced handoff and `OperatorSession::drop` fallback), exactly
  once (first cleanup wins). The B2 protocol/extension allowlist is untouched:
  `pointerMode` is rejected as `method_not_allowed` and never appears in the
  generated extension or agent markdown; the model cannot control the pointer.

## Verification

All commands used `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration`
and `RUSTUP_AUTO_INSTALL=0`; logs are under `.tmp/browser-pointer/` (ignored).

| Check | Result |
|---|---|
| Baseline focused (before edits): `cargo test --locked --offline -p anvil --lib superbot::browser` | exit 0; 139 passed, 0 failed, 503 filtered |
| `node --check src-tauri/src/browser_runtime.js && node --check scripts/browser-runtime-check.mjs` | exit 0 |
| `node scripts/browser-runtime-check.mjs` | exit 0; existing fill/storage/dialog/redaction assertions plus new persistent/default pointer assertions (center placement, arrow movement, hold hides bubble only, re-enable at last point, invalid `enabled` disables, ordinary action auto-hides again) |
| Focused `cargo test --locked --offline -p anvil --lib superbot::browser` | exit 0; 144 passed, 0 failed, 0 ignored, 504 filtered (5 new tests in this filter) |
| Focused `cargo test --locked --offline -p anvil --lib browser_runtime_` | exit 0; 4 passed, 0 failed, 644 filtered |
| Full `cargo test --locked --offline --workspace` | exit 101; `anvil` lib 628 passed, 1 failed, 19 ignored — pre-existing path-dependent failure below |
| `cargo test --locked --offline --workspace -- --skip superbot::actions::dispatch_tests::dispatch_policy_source_stays_narrow_and_native_state_keeps_extension_controls` | exit 0; 28 targets, 1282 passed, 0 failed, 47 ignored, 1 filtered |

The full-workspace failure is
`superbot::actions::dispatch_tests::dispatch_policy_source_stays_narrow_and_native_state_keeps_extension_controls`
at `src-tauri/src/superbot/actions/dispatch_tests.rs:548`
(`assert!(!config_text.contains("browser"))`). The generated `config.json` only
contains `browser` inside absolute paths for this worktree
(`/Volumes/work/anvil-wt/superbot-browser-pointer/...`); neither that test nor
`crates/anvil-session` is changed by `d4fe877`. It is a worktree-name artifact,
not a regression from this change.

New Rust tests: `persistent_pointer_tracks_task_steps_and_is_disabled_before_cleanup`,
`persistent_pointer_stays_until_forced_handoff_cleanup_disables_it`,
`protocol_never_exposes_pointer_mode_and_extension_source_is_unchanged`,
`dropping_an_unclean_session_without_handoff_closes_and_hides_pointer`,
`pointer_mode_sync_is_bounded_below_the_ordinary_command_timeout`,
`browser_runtime_pointer_mode_keeps_arrow_and_restores_default_hide`; existing
saved-login success/failure/hidden-lost and handed-off drop tests now also
assert pointer-on through the flow and pointer-off before cleanup.

## Limitations

- No GUI/real model/real Pi/real desktop was launched (per task scope). Visual
  confirmation of the persistent arrow and of a handed-back tab returning to
  normal auto-hide is deferred to the final real desktop E2E run.
- `AppHost::set_persistent_pointer` compiles and uses the bound target runtime
  call with a 900 ms bound, but its live WebView behavior is covered only by the
  runtime fake-DOM test and the fake-Host operator tests here.
- Local test build needed the ignored `frontend/dist` and
  `vendor/onnxruntime/lib/libonnxruntime.dylib` resources copied from existing
  local artifacts so `tauri-build` could run; both paths are gitignored and not
  committed.
