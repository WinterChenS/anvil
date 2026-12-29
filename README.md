# Anvil

**English** · [简体中文](README.zh-CN.md)

[![Build installers](https://github.com/WinterChenS/anvil/actions/workflows/release.yml/badge.svg)](https://github.com/WinterChenS/anvil/actions/workflows/release.yml)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Latest release](https://img.shields.io/github/v/release/WinterChenS/anvil)](https://github.com/WinterChenS/anvil/releases)

Anvil is a desktop host for command-line coding agents. It runs the agents you already use — `pi`, Codex, Claude Code, OpenCode — behind a real window, and keeps the things a terminal cannot give them: a live browser the agent can operate, tool approvals, scheduled runs, and a searchable ledger of every session.

It is not a chat wrapper around an API. The agent keeps its own tools, its own skills, and its own configuration; Anvil supplies the shell around them.

## Screenshots

| Conversation | Dashboard |
| :---: | :---: |
| <img src="docs/screenshots/chat-en.png" width="640" alt="Anvil conversation"> | <img src="docs/screenshots/workbench-en.png" width="640" alt="Anvil dashboard"> |
| <img src="docs/screenshots/connectors-en.png" width="640" alt="Anvil connectors"> | <img src="docs/screenshots/settings-en.png" width="640" alt="Anvil settings"> |

Screenshots use the built-in sample data; the interface is the shipped one.

## Highlights

**Conversation**

- One transcript per session: streamed text, thinking, tool calls, diffs, and token usage, with the whole turn replayable as a timeline.
- **Steering** — send a correction while the agent is still working. The note waits, visibly, and settles once the agent picks it up.
- **Approvals** — a permission plan per agent (read-only, balanced, full control); medium-risk actions ask before they run, and the answer is remembered per session.
- **Agents and subagents** — save a runtime + model + prompt as a named agent, give it an avatar, and let it delegate to subagents.

**Workspace**

- **Native browser pane** — a real WebView2/WebKit child view, not an iframe. The agent can read the page, click, type, scroll, and take a screenshot; you can drag the pane as wide as the screen allows.
- **Library** — every file a turn wrote, plus your uploads, read from disk instead of a stale index.
- **Skills and MCP** — the skills pi can actually load are scanned and listed; MCP servers are declared once and shared across sessions.
- **Connectors** — mail over IMAP/SMTP, Notion, and DingTalk docs, each with a real connection test before it is saved.
- **Schedules** — cron-like tasks that open a real session. The agent can create one from a sentence ("summarise standup every morning at 9"), and every fire links back to its conversation.

**Models**

- Provider accounts with either an API key or the provider's own browser sign-in (Anthropic, OpenAI, Copilot, Kimi, and the rest of pi's catalogue).
- **Sync models** per provider: pi's built-in catalogue for the providers it ships, the endpoint itself for a custom gateway. Pick what the chat picker should offer.
- Enable, verify with a real request, and choose a default — without a verification gate in the way.

**Platform**

- Local-first: sessions, catalog, preferences, and credentials live in `~/.anvil` (SQLite + DPAPI-encrypted secrets). The app ships no analytics.
- Auto-update from GitHub Releases, signed.
- Windows 10/11 is the primary target; macOS (Intel and Apple silicon) and Linux builds are produced by the same pipeline.

## Install

Download the installer for your platform from [Releases](https://github.com/WinterChenS/anvil/releases):

| Platform | File |
| --- | --- |
| Windows x64 | `Anvil_<version>_x64-setup.exe` |
| macOS Apple silicon | `Anvil_<version>_aarch64.dmg` |
| macOS Intel | `Anvil_<version>_x64.dmg` |
| Linux | `Anvil_<version>_amd64.AppImage` / `.deb` / `.rpm` |

The app updates itself from the same release feed. Manual updates are the same installer, run over the old one.

> **Requirements** — Windows 10 22H2+ with WebView2 (preinstalled on Windows 11), macOS 10.15+, or a modern Linux desktop with WebKitGTK 4.1.

On first launch, Anvil asks for a model: either a provider account (API key or browser sign-in) or an endpoint of your own. The built-in `pi` runtime ships inside the installer, so a clean machine needs no Node.js.

## Build from source

**Prerequisites**

- Rust 1.95+ (`rust-toolchain.toml` pins the exact channel)
- Node.js 22+
- Platform toolchain: MSVC build tools on Windows, Xcode Command Line Tools on macOS, and `libwebkit2gtk-4.1-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev` on Linux

**Build**

```bash
# 1. the UI bundle — the host serves it from disk, not from a dev server
cd frontend
npm ci
npm run build
cd ..

# 2. the native host
cargo build --release -p anvil
```

The binary lands in the Cargo target directory (`target/release/anvil` by default, or `CARGO_TARGET_DIR`). Run it after the UI is built; the host refuses to start without `frontend/dist/index.html` and says so.

**Package installers**

```bash
# Windows
npx @tauri-apps/cli@2 build --bundles nsis --config src-tauri/tauri.bundle.conf.json
# macOS
npx @tauri-apps/cli@2 build --bundles dmg --config src-tauri/tauri.bundle.conf.json
# Linux
npx @tauri-apps/cli@2 build --bundles appimage,deb --config src-tauri/tauri.bundle.conf.json
```

`tauri.bundle.conf.json` adds the bundled pi runtime to the resources; without it the installer has a UI and no agent.

**Local UI work**

The frontend can run on its own for layout work: `cd frontend && npm run dev`, then open the sample entries (`/?sample=chat`, `/?sample=agents`, …), which render fixtures instead of calling the host.

## Project layout

```
src-tauri/           Tauri 2 desktop host (Rust): windows, commands, browser pane,
                     sessions, schedules, connectors, providers, updater
crates/
  anvil-catalog/     runtime adapters (pi, codex, claude, opencode), model catalog,
                     provider credentials, skills and MCP inventory
  anvil-session/     session service: run loop, permission plan, event ledger
  anvil-paths/       the path contract shared by host and tools
frontend/            React + TypeScript UI (Vite), one folder per screen
tools/devtools/      verification and gate CLI used by the build scripts
docs/                design notes, ADRs, acceptance gates
```

The Rust side owns the truth: every screen reads a snapshot produced by `anvil-catalog` and `anvil-session`, and the UI never talks to a model directly.

## Data and privacy

Everything Anvil knows lives in `~/.anvil`:

| Path | Contents |
| --- | --- |
| `sessions.sqlite` | conversations, runs, tool events |
| `catalog.sqlite` | runtimes, models, agents |
| `auth.json`, `models.json` | provider credentials and pi's provider config |
| `skill/`, `mcp.json` | the skills and MCP servers the agent sees |
| `workspace/` | per-session project directories |

Credentials are sealed with the OS keystore (DPAPI on Windows) before they are written. Nothing is uploaded: the app has no analytics endpoint, and a model request goes from your machine to the provider you configured.

Set `ANVIL_DATA_DIR` to keep the profile somewhere else.

## Configuration

Model and provider defaults can come from the environment, which is useful for CI or a shared machine. Precedence is **settings → environment → defaults**; see [docs/model-config-env.md](docs/model-config-env.md) for `ANVIL_PROVIDER`, `ANVIL_MODEL`, `ANVIL_BASE_URL`, `ANVIL_MODEL_API_KEY` and the key-reference rules.

## Testing

```bash
cargo test --locked          # host + crates
cd frontend && npm test      # UI (Vitest, jsdom)
```

The Rust suites cover the contracts that keep the UI honest: discovery, model state, session ordering, permission plans, and provider file formats. The UI suites render real components against a mocked host.

## Release

Releases are cut by tag, never by pushing to `main`:

1. Bump `version` in `src-tauri/tauri.conf.json`.
2. Tag it as `anvil-v<version>` and push the tag.
3. `.github/workflows/release.yml` verifies that the tag matches the config, builds Windows/macOS/Linux, and publishes one release with the update manifest.

A draft is never visible to the updater: the manifest is only published after every platform has reported in, so a half-built release cannot be announced.

## Documentation

- [Design decisions (ADRs)](docs/adr/)
- [V1 acceptance gates](docs/acceptance/v1-gates.md)
- [Model configuration](docs/model-config-env.md)
- [Agent working agreement](AGENTS.md) — how changes in this repo are made and evidenced

## Contributing

Issues and pull requests are welcome. A useful change is small, focused, and tested:

- Match the surrounding code: the comment explains *why*, the code shows *what*.
- Add or update a test for behaviour you changed — both suites run in CI.
- Keep user-facing copy in both languages (`frontend/src/i18n/catalogue.ts`).
- For anything larger than a fix, open an issue first so the direction is agreed before the code exists.

## License

Apache License 2.0 — see [LICENSE](LICENSE).

The meetings feature integrates TinyASR (vendored at `third_party/tinyasr/`) and
its language models, which are licensed under GPL-3.0-or-later with an app store
exception. Distributing a build that includes TinyASR or its models carries the
obligations described in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Acknowledgements

- [`@earendil-works/pi-coding-agent`](https://www.npmjs.com/package/@earendil-works/pi-coding-agent) — the bundled runtime, and the provider/auth module the sign-in helper drives.
- Bot avatars from [Bottts](https://bottts.com/) by Pablo Stanley, CC0 1.0.
