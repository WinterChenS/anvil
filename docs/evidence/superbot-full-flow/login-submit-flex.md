# Superbot browser saved-login submit flexibility + async SPA post-login wait (LOGIN-SUBMIT-FLEX)

Worktree: `/Volumes/work/anvil-wt/login-submit-flex`, branch `fix/login-submit-flex`,
base `3bc9f30`.
No new dependencies, no `Cargo.lock`/capability/permission change, no frontend change.
No real site, account, credential, GUI session or agent-desktop run was used; all
tests use synthetic refs, synthetic sentinel values and isolated temp catalog DBs.

Commit subject: `[SUPERBOT-BROWSER] Match spaced submit labels and wait for SPA login results`

## A. User-reported real-page observation (from screenshot, no real credentials)

The user's screenshot of the failing login page (synthetic observation below)
showed a Vue SPA hash-route login page (`#/auth/login` after submit routes to
`#/logManagement`) with:

- a login card with two method controls: `账号登录` (active) and
  `钉钉一键登录` (third-party / one-click login);
- inputs labelled `账号 / 手机号` and `登录密码`;
- checkbox `记住账号`, link `忘记密码?`;
- bottom submit button whose DOM/accessible text is **`登 录`** (a space between
  the two characters);
- saved credential was already auto-filled by the host (username + password
  dots visible), but the host did not submit the form, returned handoff + a
  credential card, and the bot asked the user to log in/save again.

The real page was never accessed to reproduce this; the structure is recorded
only as the observation that motivated the two root causes below.

## B. Root-cause hypotheses

1. **Rigid submit-control matcher** (`browser/operator_credentials.rs`):
   `LOGIN_SUBMIT_KEYWORDS` contained `"登录"`, but the submit control's
   accessible label was `登 录`, so it did not match. Method tabs
   (`账号登录` / `钉钉一键登录`) or a missing submit control then left the
   host with no controlled click, falling back to Enter on the password field,
   which does not submit that Vue/React form. Result: fields filled, no submit.
2. **Too-short post-submit observation window** (`browser/operator.rs`):
   after one controlled submit click, `wait_for_navigation_commit("click")`
   only waits for a document navigation (`pagehide`), which an SPA AJAX/login
   API + hash-route transition does not produce. Exactly one post-submit
   observation could still see the old login page while the login request was
   in flight, failing closed/handing off even though login would succeed a few
   hundred milliseconds later.
3. **Handoff wording**: the credential-card handoff text said the page needed
   login credentials and the prompt did not distinguish "host auto-filled but
   login did not complete" from "fields were never filled", encouraging the
   bot to claim auto-fill failed and ask the user to re-enter credentials.

## C. Flexible/ranked login submit detection

`operator_credentials.rs`:

- `normalize_submit_label` lowercases and strips Unicode spaces
  (`char::is_whitespace`, including U+3000) and zero-width/format characters
  (`U+00AD`, `U+200B..U+200F`, `U+202A..U+202E`, `U+2060..U+206F`, `U+FEFF`).
  Both `entry.name` and `entry.text` are normalized and matched separately, so
  `登 录` / `登\u{200b}录` / `登\u{3000}录` / `Sign in` / `Log  in` all compare
  as `登录` / `login`; keywords and disqualifiers are normalized too.
- Non-submit controls are excluded before matching: `<a>`/`<option>`/`<select>`
  tags, `role` in `link|tab|menuitem|menuitemcheckbox|menuitemradio|option|checkbox|radio|switch`,
  and kinds `checkbox|radio|link|hidden`.
- Disqualifiers retain all secondary/destructive flows (register, forgot,
  sign out, reset/cancel/delete, payment/checkout/order/authorize/send) and add
  third-party/method-switch controls (`钉钉`/`dingtalk`, `微信`/`wechat`,
  `支付宝`/`alipay`, `扫码`/`qrcode`/`scan`, `二维码`, `一键`/`one-click`/`quick`,
  `快捷`, `第三方`, `其他方式`, `切换`/`switch`).
- Scoring is deterministic: exact normalized login labels
  (`登录`,`登陆`,`登入`,`立即登录`,`马上登录`,`立即登陆`,`signin`,`login`,`logon`)
  score 100 vs generic contains-login 10; explicit submit inputs/buttons add
  30 (or `kind=submit` adds 10); real button tags/roles add 5. Ties prefer the
  later control (bottom form action beats a header/method control). Generic
  `账号登录`/`密码登录` stays eligible when it is the only login control, but
  never outranks an exact submit.
- If no safe control matches, the previous bounded single Enter press on the
  fresh `password` ref fallback remains; links, tabs and third-party login are
  never clicked.

## D. Bounded async SPA post-login polling

`operator_credentials.rs`:

- New `PostLoginOutcome { Succeeded, Waiting, Failed(String) }` and
  `classify_post_login(observation)`. Explicit failure signals fail fast and
  never wait: captcha, OTP/verification field, invalid credential URL, login
  error text (`登录失败`/`密码错误` etc.), post-login verification and
  sensitive/risk pages. A plain still-login page (`password` field, none of
  the above) is `Waiting`; a clean next page is `Succeeded`.
- `post_login_handoff_reason` maps `Waiting` to the existing
  `页面仍显示密码输入框，登录未确认成功，需要用户接管` reason; all prior handoff
  tests and reasons remain valid.

`operator.rs` + `host.rs`:

- `Host::wait_between_post_login_polls()` is a default no-op for fakes;
  `AppHost` sleeps `POST_LOGIN_POLL_DELAY_MS` (500 ms). The first post-submit
  observation is immediate; a `Waiting` result re-observes up to
  `MAX_POST_LOGIN_POLL_OBSERVATIONS = 12` total observations (~5.5 s worst
  case). Exactly one fill per field and one submit click are ever executed —
  polling never retries fill or submit.
- Stop fast on `Succeeded`, `Failed`, host block (rechecked before/after each
  delay), or an observation error (existing bounded transient retry in
  `observe_with_pointer`, then fail closed). On budget exhaustion it fails once
  with the still-`password` handoff and a fresh unresolved credential request,
  keeping the owned tab open; subsequent calls are refused without new host
  actions or observations.

## E. Handoff truthfulness

- `superbot/mod.rs`: credential-card handoff detail now says
  `自动登录未完成，请在界面填写或更新凭证卡，或由用户接管页面继续操作`
  instead of claiming the page needs login credentials.
- `superbot/pi.rs::SYSTEM_PROMPT` and `superbot/mod.rs::TASK_PROMPT_GUIDANCE`:
  when the host auto-filled a saved credential but login did not complete, the
  bot must say auto-login did not complete and the user can take over the page
  or retry after updating the credential card; it must not claim the page
  fields were not filled and must not ask the user to resend account/password
  in chat. User-facing replies remain model-generated; no reply text is
  hardcoded.
- `prompt_tests.rs` asserts the new prompt phrases.

## F. Automated verification

Commands run in the worktree (macOS host; `CARGO_TARGET_DIR` pointed to an
ignored in-worktree target dir because `.cargo/config.toml` pins a Windows
`D:/anvil-target` path; `--locked --offline`):

| Command | Result |
|---|---|
| `cargo test --locked --offline -p anvil --lib superbot::browser::operator` | 74 passed; 0 failed (includes all `operator_credentials_tests` + `operator_tests`) |
| `cargo test --locked --offline -p anvil --lib superbot::` | 343 passed; 0 failed; 17 ignored |
| `cargo test --locked --offline --workspace` | exit 0; 28 `test result: ok` suites; 1444 passed; 0 failed; 52 ignored |
| `git diff --check` | clean |

New regression tests:

- `operator_credentials_tests.rs`:
  - `choose_login_submit_matches_spaced_or_obfuscated_labels_and_skips_method_tabs_third_party`
    (screenshot-like page: method tabs `账号登录`/`钉钉一键登录`, checkbox, forgot link,
    submit `登 录` → clicks `@7`; generic tab label still loses to exact submit).
  - `choose_login_submit_normalizes_spaces_zero_width_and_english_labels`
    (`登\u{200b}录`, `登\u{3000}录`, `Sign in`, `Log  in`; links/tabs/third-party
    login only → bounded Enter on `password` ref, never a click).
  - `choose_login_submit_prefers_exact_then_generic_and_favors_the_later_tie`.
  - `classify_post_login_waits_only_for_plain_still_login_and_fails_fast_otherwise`.
- `operator_tests.rs`:
  - `saved_login_polls_bounded_post_submit_observations_for_async_spa_login`
    (two still-login polls then dashboard → success, 2 fills + 1 click,
    3 post-submit observations, 2 bounded waits).
  - `saved_login_still_login_after_max_polls_hands_off_once_with_fresh_request_no_retry`
    (timeout at 12 post-submit observations/11 waits → one still-login handoff,
    fresh request, no duplicate fill/submit/observe).
  - Existing `saved_login_post_submit_otp_captcha_error_or_still_login_forces_handoff_fresh_request`
    now also asserts 5 observations (fail fast, no poll waits) for all four cases.

## G. Limitations

- Per the task red line, the real site/account/credentials were not accessed and
  no GUI/agent-desktop/manual browser session was launched. Real-site behavior
  is inferred from the user screenshot structure and covered by synthetic unit
  tests; synthetic desktop acceptance for the reported flow follows separately.
- `AppHost::wait_between_post_login_polls` sleeps a real bounded 500 ms only
  when a post-submit page is still a plain login page; fake hosts in tests make
  it an event-only no-op, so the test suite stays fast.

## H. Follow-up addendum (POST-LOGIN-DASHBOARD review fix)

Commit subject: `[SUPERBOT-BROWSER] Do not treat post-login dashboard menus as sensitive login pages`

- Review finding: `classify_post_login` ran `looks_like_sensitive_login_page`
  before checking whether the page still shows a password field, so a
  logged-in SPA dashboard whose sidebar/menus mention `权限管理`/`授权管理`/
  `支付设置`/`订单管理` (e.g. the real `/logManagement` target) was classified
  `Failed("页面出现二次验证或风险确认，需要用户接管")` and triggered handoff after a
  successful login.
- `browser/operator_credentials.rs::classify_post_login`: fail-fast checks are
  unchanged for captcha, verification/OTP field, invalid URL, explicit login
  error text, and explicit post-login verification text
  (`looks_like_post_login_verification`: `二次验证`/`验证码`/...).
  `looks_like_sensitive_login_page` now applies only when the page is still a
  login page (`has_password == true`), where it returns the same failure reason;
  a still-login page without risk words stays `Waiting` and a clean page without
  a password field is `Succeeded`. Pre-submit
  `fill_refs_for_observation` sensitive-login-page rejection is unchanged.
- `browser/operator_credentials_tests.rs`: new
  `classify_post_login_accepts_dashboard_menu_vocabulary_but_rejects_sensitive_still_login`
  covers (a) a clean `/logManagement` dashboard with `权限管理`/`授权管理`/
  `支付设置`/`订单管理` links -> `Succeeded` and no handoff reason; (b) the same
  vocabulary on a still-login page (`OAuth 权限授权`) -> `Failed` risk handoff;
  (c) explicit `请输入验证码` dashboard with no password field -> `Failed`
  verification handoff. Existing post-login classification/handoff tests
  (including `二次验证` risk text without a password field) are unchanged and pass.
- Verification (macOS host, in-worktree ignored `CARGO_TARGET_DIR=.tmp/cargo-target`):
  `TAURI_CONFIG='{"bundle":{"resources":[]}}' cargo test --locked --offline -p anvil --lib superbot::browser::operator`
  -> **75 passed; 0 failed; 0 ignored** (previously 74; +1 new test).
  The `TAURI_CONFIG` override only skips the macOS platform bundle resource
  check for the absent ignored `vendor/onnxruntime/lib/libonnxruntime.dylib`
  during the test build; no product code or config was changed.
  `git diff --check` -> clean.
- No GUI, real site, account or credential was used; synthetic fixtures only.
