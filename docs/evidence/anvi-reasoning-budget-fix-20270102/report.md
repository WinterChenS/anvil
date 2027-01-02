# Reasoning budget fix — real verification (2027-01-02)

## Root cause
Pi 1.11's `models.json` composer falls back to `maxTokens: 16384` when a custom
model omits the field (`provider-composer.js: modelFromJson`).  For a reasoning
model on a long Max-thinking turn, reasoning consumes the whole 16384-token
output ceiling and the provider returns an empty reply:

`Command Code: an empty reply ... the whole output spent on reasoning (the request's limit was 16384 tokens)`

Anvil previously backfilled only `input` on legacy/manual custom models, never
the output budget, so the silent 16384 fallback reached real requests.

## Fix
- `crates/anvil-catalog/src/providers.rs`: new
  `ensure_custom_models_runtime_limits(home)` backfills a safe `maxTokens`
  (65,536, capped below a known context window with 4,096 headroom) for custom
  models that omit it; explicit declarations and `modelOverrides.maxTokens`
  are untouched; legacy bare-string entries are upgraded to objects.
- Called at desktop startup (`src-tauri/src/desktop.rs`), before every native
  Chat Pi launch (`crates/anvil-session/src/adapters/pi.rs`), and before Anvi
  creates its Pi transport (`src-tauri/src/superbot/mod.rs`).

## Real, pre-fix reproduction
Isolated data dir with `magpie/auto/deepseek-v4.1-flash` lacking `maxTokens`,
real Pi 1.11 RPC against the local magpie gateway through a logging loopback
proxy.  Pre-fix request payload: `max_completion_tokens: 16384`.

## Real desktop verification (after fix)
Debug app built from the working tree, launched with isolated
`ANVIL_DATA_DIR` and the real bundled Pi runtime; only the safe data dir was
used (real `~/.anvil` never modified).  Startup migrated the missing field to
`maxTokens: 65536`.

1. Chat UI, Thinking = Max, real gateway: request payload
   `max_completion_tokens: 65536`, `reasoning_effort: "max"`; UI replied
   `修复验证成功` (screenshot 01, requests.log).
2. Long reasoning prompt at Thinking = Max: completed without auto-retry,
   UI reported `输出 10.7k tokens` (screenshot 02).
3. While the app stayed running, `maxTokens` was removed from the isolated
   `models.json` and another message sent: the launch path re-applied the
   backfill before spawning Pi, the next request still used
   `max_completion_tokens: 65536`, and the UI replied `OK` (screenshot 03).

## Automated tests
- `cargo test --locked -p anvil-catalog --lib providers::tests`: 23 passed.
  New test covers missing field, explicit budget preservation, override
  preservation, context-window cap, bare-string migration and idempotence.
- `cargo test --locked -p anvil-catalog --lib`: 135 passed.
- `cargo test --locked -p anvil-session --lib adapters::pi`: 61 passed.

## Local incremental installer (not committed/pushed)
- `D:\anvil-release\Anvil_0.2.1_x64-setup.exe`
- bytes: 63,104,222
- sha256: d5193f9f876bd3328f7fdc4479f1b4b4a7a86fe3fc8ff46ff4d194e16fa8e430
- Includes both the earlier shell/auto-retry work and this reasoning-budget fix;
  remote `main` / `anvil-v0.2.1` were not updated.
