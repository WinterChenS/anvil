# Cross-branch full verification decision record

Date: 2026-12-26 (UTC ~02:27–02:41 / UTC+8 ~10:27–10:41) · Branch: `integration/pi-superbot-candidate` · Base HEAD before this docs commit: `a1d0dc0` · Commit tag: `[PI-SUBAGENT-09]`

Task: user request "能验证的都先验证了" — run every deterministic local check across the four isolated worktrees, sequentially, without touching product code, GUI/`agent-desktop`, user environment/credentials, or external Pi, and without merge/push/tag.

## 0 · Conclusion

- **PASS (macOS arm64 automated suites)** for all four branches at their recorded HEADs: frontend `tsc -b`, `vitest`, `vite build` and (where Rust changed) `cargo test --locked --offline --workspace` all exit 0, with **one transient frontend test failure** on the integration branch's full parallel run that passed on the focused rerun (recorded honestly in §4).
- **No test regressions vs `1995baf` baseline**: every branch's frontend file/test counts and Rust pass counts are at or above baseline; no test file or test case was deleted; removed declaration lines are renames or same-file block moves, all retained at HEAD.
- **No product code changes** in this task. Only this docs record and its log hash manifest are committed.
- **Not claimed**: Windows 10 22H2 / Linux real machines, desktop GUI acceptance (`agent-desktop`), and reruns of the already-recorded real-model suites (recorded separately in §5, logs copied for convenience).

## 1 · Environment and isolation

| Fact | Value |
|---|---|
| Host | macOS arm64 (`Darwin`), local machine only |
| Toolchain | Rust 1.95.0 (`rust-toolchain.toml`), Node v22.19.0 (nvm) with each worktree's local `frontend/node_modules/.bin` |
| Execution mode | Branches run **sequentially**, one at a time; no GUI/`agent-desktop`; shared default targets and `/Volumes/work/anvil-target-chat-desktop` untouched |
| Cargo flags | `--locked --offline --workspace`; dedicated target dirs: `/Volumes/work/anvil-target-superbot`, `/Volumes/work/anvil-target-pi`, `/Volumes/work/anvil-target-integration` |
| Frontend commands (from `<worktree>/frontend`) | `./node_modules/.bin/tsc -b`; `./node_modules/.bin/vitest run --maxWorkers=4`; `./node_modules/.bin/vite build` |
| Logs (git-ignored, not committed) | `/Volumes/work/anvil-wt/pi-superbot-integration/.tmp/full-verification/<branch>/`; hashes in `log-manifest.sha256` |
| Hygiene | No merge/push/tag; no user `~/.pi`, `~/.anvil`, PATH Pi, `/Applications/Anvil.app`, real credentials or external network touched; never touched another agent's running build |

Pre/post `git status --short` per branch:

| Branch | Worktree | HEAD | Pre-run status | Post-run status |
|---|---|---|---|---|
| `feature/superbot-isolated` | `/Volumes/work/anvil-wt/superbot-isolated` | `ad7a5da7c7ec7eee9b7aec8746445c4502e76a13` | `?? .qa/` (pre-existing untracked local data) | `?? .qa/` (unchanged) |
| `feature/pi-subagents` | `/Volumes/work/anvil-wt/pi-subagents-20261225` | `4929e8b02f79e705ce197776329a2a6f032dff89` | clean | clean |
| `integration/pi-superbot-candidate` | `/Volumes/work/anvil-wt/pi-superbot-integration` | `a1d0dc0cde66984aac17c9b28a7536e03abf531f` | clean | clean (before this docs commit) |
| `fix/chat-stability-20261225` | `/Volumes/work/anvil-wt/chat-stability-20261225` | `2f0a153aecb5e6f7a62270a30b03d5284f7f4e00` | clean | clean |

`frontend/dist` and `.tmp/` are git-ignored (`git check-ignore -v` confirms `.gitignore:11` and `.gitignore:45`), so builds left no tracked modifications. Post-run process scan found no leftover `cargo`/`rustc`/`vitest`/`vite` processes from these verification runs on the three dedicated targets or the four worktrees (only unrelated processes owned by other agents remained).

## 2 · Results matrix

### 2.1 Frontend

| Branch | `tsc -b` | `vitest run --maxWorkers=4` | `vite build` |
|---|---|---|---|
| `feature/superbot-isolated` (`ad7a5da`) | exit 0, 0 diagnostics, 5s | exit 0, **129 files / 1198 tests passed**, 119.27s | exit 0, built 254ms, 1s wall (existing >500 kB chunk warning) |
| `feature/pi-subagents` (`4929e8b`) | exit 0, 0 diagnostics, 5s | exit 0, **130 files / 1197 tests passed**, 109.56s | exit 0, built 213ms, <1s wall |
| `integration/pi-superbot-candidate` (`a1d0dc0`) | exit 0, 0 diagnostics, 5s | **exit 1**: 131 files passed / 1 failed; **1221 tests passed / 1 failed** (1222 total), 111.04s — see §4 | exit 0, built 204ms, <1s wall |
| `fix/chat-stability-20261225` (`2f0a153`) | exit 0, 0 diagnostics, 6s | exit 0, **128 files / 1180 tests passed**, 110.09s | exit 0, built 200ms, <1s wall |

Focused rerun on integration: `./node_modules/.bin/vitest run --maxWorkers=4 src/pages/schedules/__tests__/schedulesLive.test.tsx` → **exit 0, 1 file / 29 tests passed**, 1.85s (`integration/frontend-vitest-rerun-schedulesLive.log`).

### 2.2 Rust workspace (`cargo test --locked --offline --workspace`)

| Branch | Target dir | Exit | Test-result suites | Passed | Failed | Ignored | Duration | Log |
|---|---|---|---|---|---|---|---|---|
| `feature/superbot-isolated` | `/Volumes/work/anvil-target-superbot` | 0 | 25 | **1055** | 0 | **15** | 23s | `superbot-isolated/cargo-test-workspace.log` |
| `feature/pi-subagents` | `/Volumes/work/anvil-target-pi` | 0 | 28 | **1041** | 0 | **33** | 37s | `pi-subagents/cargo-test-workspace.log` |
| `integration/pi-superbot-candidate` | `/Volumes/work/anvil-target-integration` | 0 | 28 | **1143** | 0 | **43** | 22s | `integration/cargo-test-workspace.log` |
| `fix/chat-stability-20261225` | not run (see note) | — | — | — | — | — | — | — |

All suites in all three runs reported `test result: ok`; doc-test targets had 0 tests.

`fix/chat-stability-20261225` note: `git diff --name-only 1995baf..HEAD -- '*.rs' 'Cargo.toml' 'Cargo.lock' 'crates/' 'src-tauri/'` is **empty** — the branch only changes `frontend/src/chat/useChatSession.ts`, `frontend/src/pages/chat/ChatPage.tsx`, adds `frontend/src/pages/chat/__tests__/contextSwitch.test.tsx` (plus docs). Its Rust workspace content is identical to the `1995baf` baseline (recorded 950 passed / 0 failed / 11 ignored), so Rust was not rerun; no dedicated target dir was assigned for this branch and `/Volumes/work/anvil-target-chat-desktop` was in use by another agent.

Ignored-test composition (all are environment/endpoint-gated, none are skipped-and-passed assertions):

| Branch | Baseline 11 (7 `meetings` + 4 `pi` live) | New ignored | Total |
|---|---|---|---|
| `feature/superbot-isolated` | 11 | +4 `superbot::real_model_tests` (local magpie endpoint + staged bundle) | 15 |
| `feature/pi-subagents` | 11 | +22 `anvil-session` native real-process tests (`ANVIL_NATIVE_BUNDLE_DIR` staged bundle) | 33 |
| `integration/pi-superbot-candidate` | 11 | +22 native real-process + 2 native real-model (`real_model_native_*` + `real_magpie` upgrade) + 3 `dispatch_real_tests::real_model_*` + 5 `dispatch_real_tests::real_*` native fixture | 43 |
| `fix/chat-stability-20261225` | 11 (baseline, not rerun) | 0 | 11 |

## 3 · Baseline comparison and test preservation (`1995baf`)

Baseline reference (from prior recorded readings): frontend **127 files / 1169 tests**; Rust workspace **950 passed / 0 failed / 11 ignored**. Baseline was not re-checked-out or re-run here; all four branches share merge-base `1995baf799bcabd7f74b308380e51e511242fead`.

| Branch | Frontend actual | Frontend delta vs baseline | Rust actual | Rust delta vs baseline |
|---|---|---|---|---|
| `feature/superbot-isolated` | 129 files / 1198 tests | +2 files / +29 tests | 1055 passed / 0 failed / 15 ignored | +105 passed, +4 ignored (endpoint-gated new tests) |
| `feature/pi-subagents` | 130 files / 1197 tests | +3 files / +28 tests | 1041 passed / 0 failed / 33 ignored | +91 passed, +22 ignored (bundle-gated new native tests) |
| `integration/pi-superbot-candidate` | 132 files / 1222 tests | +5 files / +53 tests | 1143 passed / 0 failed / 43 ignored | +193 passed, +32 ignored (all gated native/real-model/fixture tests) |
| `fix/chat-stability-20261225` | 128 files / 1180 tests | +1 file / +11 tests | baseline unchanged (0 Rust diff, not rerun) | 0 |

Test preservation checks (all four branches vs `1995baf..HEAD`):

- `git diff --diff-filter=D --name-only 1995baf..HEAD` is **empty** on every branch — no file deleted.
- Frontend removed `it(...)` lines: 2 each on superbot and integration, both **renames with strengthened expectations** in `frontend/src/shell/__tests__/routes.test.ts` and `sidebarPolish.test.tsx` (added `Bot 设置` nav entry and `nav-superbot` slot; `/agents` reachability asserted from tools menu; same two tests still present and passing). pi-subagents and chat-stability remove none.
- Rust removed `#[test]` lines: 8 on pi-subagents and integration in `crates/anvil-session/src/subagents.rs`, all from same-file block relocation; every removed test function (`writes_a_file_pi_would_load`, `rewrites_only_when_the_text_changed`, `never_deletes_a_file_it_did_not_write`, `removal_follows_the_marker_not_the_name`, `an_agent_without_a_description_is_reported_not_written`, `a_model_without_a_provider_is_not_pinned`, `roster_lists_every_agent_and_says_what_to_do_without_one`, `front_matter_without_name_or_description_is_not_an_agent`) is present at HEAD (`subagents.rs:2984–3106`) with new tests added around it.
- Net test counts increased on every branch; no test weakening found.

## 4 · Failure / rerun record (honest)

- **Integration full frontend suite, first run** (`integration/frontend-vitest.log`): exit 1, `132` files tested → `131 passed / 1 failed`; `1222` tests → `1221 passed / 1 failed`.
  - Failing test: `src/pages/schedules/__tests__/schedulesLive.test.tsx > live schedule calendar > keeps the calendar panel with an empty timeline and no tasks` (line 1151): `TestingLibraryElementError: Unable to find an element by: [data-testid="schedule-calendar-timeline-empty"]`. Line 1150 (`schedule-calendar` present) had passed.
  - Focused rerun once (`integration/frontend-vitest-rerun-schedulesLive.log`): exit 0, `1 file / 29 tests passed`, 1.85s.
  - Assessment: timing-sensitive test under parallel load — it awaits `schedule-empty`, then asserts `schedule-calendar` and `schedule-calendar-timeline-empty` synchronously while the calendar timeline can still be in its `loading` state (`RunTimeline.tsx`: `showEmpty = !loading && runs.length === 0`). The identical test passed in the full runs of all three other branches and in the focused rerun. **No code or test change was made** per task constraints; flagged as pre-existing flake risk for a follow-up.
- No other failures, no other retries. All other commands passed on first execution.

## 5 · Real-model suites (previously obtained; recorded separately, not rerun)

These require the local magpie `deepseek-v4.1-flash` endpoint (`http://127.0.0.1:3425/v1`) and staged Pi bundle (`/Volumes/work/anvil-wt/pi-subagents-20261225/.tmp/pi-subagent-02/bundle-final`). They are `#[ignore]` in the workspace runs above and were already executed and recorded earlier; this task deliberately did not rerun them. Sanitized logs were copied into `.tmp/full-verification/<branch>/real-model-copied/` with `SOURCE.md` noting the source; committed evidence remains the original decision records.

| Branch | Suite (command selector) | Result | Original evidence | Copied log |
|---|---|---|---|---|
| `feature/superbot-isolated` (`ad7a5da`) | `-p anvil --lib superbot::real_model_tests -- --ignored --nocapture --test-threads=1` | **4 passed, 0 failed**, 0 ignored (runs 1–4 all 4 passed, 13.58–15.74s) | `superbot-isolated/docs/evidence/superbot-real-model/decision.md` (commit `ad7a5da`) | `.tmp/full-verification/superbot-isolated/real-model-copied/real-model-{1..4}.log` |
| `integration/pi-superbot-candidate` (`a1d0dc0`) | `-p anvil-session --test native_subagent_lifecycle real_magpie -- --ignored --nocapture --test-threads=1` | **1 passed, 0 failed** (34.66s) | `docs/evidence/pi-superbot-real-model/decision.md` (commit `58b6be9`) | `.tmp/full-verification/integration/real-model-copied/final-native-magpie.log` |
| `integration/pi-superbot-candidate` (`a1d0dc0`) | `-p anvil-session --test native_subagent_lifecycle real_model -- --ignored --nocapture --test-threads=1` | **2 passed, 0 failed** (29.23s) | same | `.tmp/full-verification/integration/real-model-copied/final-native-real-model.log` |
| `integration/pi-superbot-candidate` (`a1d0dc0`) | `-p anvil --lib superbot::actions::dispatch_real_tests::real_model -- --ignored --nocapture --test-threads=1` | **3 passed, 0 failed** (21.85s) | same | `.tmp/full-verification/integration/real-model-copied/final-superbot-real-model.log` |

The same integration record also documents the full bundle-gated binaries passing (`native_subagent_lifecycle --ignored`: 23 passed; `dispatch_real_tests --ignored`: 8 passed) including the 21 existing native fixtures and 5 existing dispatch fixtures.

## 6 · Limitations / not run (not claimed as passed)

- **Windows 10 22H2 and Linux real-machine**: not tested; this record covers macOS arm64 only. CI/devtools gate on Windows remains NOT_RUN here.
- **Desktop GUI acceptance**: not run in this task (another GUI agent was active); `docs/evidence/pi-superbot-real-model/desktop-acceptance.md` and `superbot-gate` records cover separate desktop acceptance, not re-executed here.
- **Real-model / native real-process tests**: excluded from the default workspace runs by `#[ignore]`; verified separately in earlier runs (§5), not rerun here. The 4 superbot real-model tests, 22 pi native real-process tests, and integration's additional 10 real-model/fixture ignored tests remain require-staged-bundle/endpoint gated.
- **Rust on `fix/chat-stability-20261225`**: not rerun; justified by zero Rust/Cargo diff against baseline (only frontend files differ).
- **Flake risk**: `schedulesLive.test.tsx > keeps the calendar panel with an empty timeline and no tasks` failed once under full parallel load and passed on focused rerun; root cause not changed in this task.
- **Tests run with Node v22.19.0 on macOS**, not the Windows Node 24 toolchain baseline; frontend checks here are local macOS evidence only.

## 7 · Log manifest

Key log directory: `/Volumes/work/anvil-wt/pi-superbot-integration/.tmp/full-verification/` (git-ignored). SHA-256 of every log, summary, and copied real-model log is in `docs/evidence/final-verification/log-manifest.sha256`. `summary.txt` per branch records the exit code and wall duration of each command; `pre-state.txt` / `post-state.txt` record the git state before and after.

Per-branch files: `frontend-tsc.log`, `frontend-vitest.log` (plus `frontend-vitest-rerun-schedulesLive.log` on integration), `frontend-vite-build.log`, `cargo-test-workspace.log` (where run), `real-model-copied/` (copied sanitized logs with `SOURCE.md`).
