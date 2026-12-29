# ANVI-PROMPT-01 + UI-BROWSER-CLOSE-01 — real desktop spot check (2026-12-29)

- App: isolated `.tmp/anvi-arch-e2e/AnvilAnviArchE2E.app` rebuilt after integrating prompt + compact-close changes (code HEAD `7104239`).
- Model: real local magpie `auto/deepseek-v4.1-flash` (`http://127.0.0.1:3425/v1`); synthetic temp data/HOME; screen unlocked; no real `/Applications/Anvil.app` or user data touched.

## Prompt spot check (real model)

User asked for comfort/relaxation advice without tools. Actual assistant reply:

> 累了就先别为难自己，脑子乱往往是它提醒你该停下来歇一歇了。今晚不用安排太多，挑一两件轻松的事就好：先去洗个热水澡或泡个脚，让身体先松下来；然后吃点温热顺口的东西，别太油腻；再把手机放远一点，听几首熟得不能再熟的歌，或者随便翻本看过很多遍的书。如果脑子里事情还在转，就拿张纸把它们写下来，写完告诉自己“明天再管”，脑子会踏实一点。早点躺下，不用逼自己马上睡着，闭眼休息也算在恢复。今晚就好好照顾自己，别的明天再说。

Observation: warm, caring, natural human-assistant tone; no AI self-reference, no baseline boilerplate (“作为AI/根据您的要求/任务已完成”等), no tool names/internal IDs/technical errors, no bullet spam or emoji/exclamation overload; truthful and appropriately concise/warm. (Subjective single-sample spot check; unit prompt tests cover required/forbidden prompt rules across system/task/proactive prompts.)

## Compact browser-pane close button (real desktop)

- Opened Anvi workspace panel → “打开浏览器” opened the browser pane.
- Verified the old full-width text toolbar row is gone; LiveBrowser tab strip/address bar starts at the top of the pane and gains the full height.
- Verified the only close control is an icon-only 26×26 circular button top-right (`aria-label`/`title` = 收起面板, AX role button name 收起面板), visually sits in the tab strip to the right of the `+` new-tab control without overlap; no text toolbar row present.
- Clicked the button via `agent-desktop`; browser pane/toggle control closed and the workspace sidebar returned.
- Screenshot: `docs/evidence/superbot-ui/visual-browser-close-spotcheck.png` (window-only synthetic UI, no credentials).

## Validation & DMG

- Integration tests: Rust workspace **1715 passed / 0 failed / 52 ignored**; frontend **149 files / 1431 tests passed**; `npm --prefix frontend run build` exit 0; `git diff --check` clean.
- DMG rebuilt at code HEAD `7104239`:
  - path `/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg` (96.73 MiB)
  - SHA-256 `a7fac5f7242e47d5bd4716a24995e73b54f71549301f47e7e11f93ca7f9a4cf9`
  - `hdiutil verify` VALID; `codesign --verify --deep --strict` passed (ad-hoc, not notarized); bundle id `app.anvil.desktop`; packaged frontend assets `SuperbotPage-BaRLuD8o.js` / `SuperbotPage-D01ywZNe.css` match the new build; bundled Pi 1.11.0/node 24.16.0 present.

## Limitations

- Prompt naturalness is a subjective single real-model sample; prompt rules cannot guarantee style for every future output, and safety/truthfulness constraints remain authoritative.
- Desktop spot check covered the empty browser pane layout; a populated native tab was verified previously and the button sits in the HTML tab strip above `.chat-browser-view` (not over the native webview); narrow <=900px bottom sheet was checked via CSS/tests, not real-device screenshot.
- Windows/Linux/macOS x64 not tested; DMG ad-hoc signed/not notarized.
