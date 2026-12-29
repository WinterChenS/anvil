# Anvil

[English](README.md) · **简体中文**

[![Build installers](https://github.com/WinterChenS/anvil/actions/workflows/release.yml/badge.svg)](https://github.com/WinterChenS/anvil/actions/workflows/release.yml)
[![License: Apache 2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Latest release](https://img.shields.io/github/v/release/WinterChenS/anvil)](https://github.com/WinterChenS/anvil/releases)

Anvil 是一个给命令行编码 Agent 用的桌面宿主。它把你已经在用的 Agent（`pi`、Codex、Claude Code、OpenCode）放进一个真正的窗口里，并补上终端给不了的能力：Agent 可操作的浏览器、工具审批、定时执行，以及可检索的会话账本。

它不是包在 API 外面的聊天界面：Agent 保留自己的工具、Skill 和配置，Anvil 负责它们之外的那层壳。

## 界面预览

| 对话 | 工作台 |
| :---: | :---: |
| <img src="docs/screenshots/chat-zh.png" width="640" alt="Anvil 对话"> | <img src="docs/screenshots/workbench-zh.png" width="640" alt="Anvil 工作台"> |
| <img src="docs/screenshots/connectors-zh.png" width="640" alt="Anvil 连接器"> | <img src="docs/screenshots/settings-zh.png" width="640" alt="Anvil 设置"> |

截图使用内置样例数据，界面与发布版本一致。

## 主要能力

**对话**

- 一次会话一条完整记录：流式文本、思考过程、工具调用、diff、token 用量，整轮可以按时间线回放。
- **Steering**：Agent 还在干活时插话纠正。这条备注会先显式地排队，等 Agent 接手后再落定。
- **审批**：每个 Agent 一份权限方案（只读 / 平衡 / 完全控制）；中风险操作执行前询问，答案在本次会话内记住。
- **Agent 与子 Agent**：把「运行时 + 模型 + 提示词」存成有名字、有头像的 Agent，并可委派给子 Agent。

**工作区**

- **原生浏览器面板**：真正的 WebView2/WebKit 子视图，不是 iframe。Agent 可以读页面、点击、输入、滚动、截图；面板可以拖到屏幕允许的宽度。
- **资源库**：每一轮真正写出的文件，加上你上传的文件——从磁盘读，不依赖会过期的索引。
- **Skill 与 MCP**：扫描 pi 真正能加载的 Skill 目录；MCP 服务器声明一次，所有会话共享。
- **连接器**：邮箱（IMAP/SMTP）、Notion、钉钉文档，保存前都有真实的连通性测试。
- **定时任务**：类 cron 的任务会开一个真实会话。Agent 也能用一句话创建（「每天 9 点汇总站会纪要」），每次触发都能回溯到它的对话。

**模型**

- 供应商账号支持 API Key，也支持供应商自己的网页登录（Anthropic、OpenAI、Copilot、Kimi 等 pi 内置的全部供应商）。
- **同步模型**：pi 内置的供应商用 pi 的模型清单（离线可得），自定义网关则直接询问它的接口，勾选后进入对话选择器。
- 启用、用真实请求验证、设为默认——验证不再是启用的前置门槛。

**平台**

- 本地优先：会话、目录、偏好、凭据都在 `~/.anvil`（SQLite + DPAPI 加密的密钥）。应用没有任何埋点上报。
- 从 GitHub Releases 自动更新，产物带签名。
- Windows 10/11 是主要目标；macOS（Intel 与 Apple 芯片）和 Linux 由同一条流水线产出。

## 安装

从 [Releases](https://github.com/WinterChenS/anvil/releases) 下载对应平台的安装包：

| 平台 | 文件 |
| --- | --- |
| Windows x64 | `Anvil_<version>_x64-setup.exe` |
| macOS Apple 芯片 | `Anvil_<version>_aarch64.dmg` |
| macOS Intel | `Anvil_<version>_x64.dmg` |
| Linux | `Anvil_<version>_amd64.AppImage` / `.deb` / `.rpm` |

应用会从同一个发布源自动更新；手动更新就是再跑一次安装包，覆盖安装即可。

> **环境要求** —— Windows 10 22H2 及以上并带 WebView2（Windows 11 已内置），macOS 10.15 及以上，或带 WebKitGTK 4.1 的现代 Linux 桌面。

首次启动会让你选模型：配置一个供应商账号（API Key 或网页登录），或填自己的端点。内置的 `pi` 运行时随安装包分发，干净的机器不需要装 Node.js。

## 从源码构建

**前置条件**

- Rust 1.95+（`rust-toolchain.toml` 已锁定具体版本）
- Node.js 22+
- 各平台工具链：Windows 需要 MSVC 构建工具，macOS 需要 Xcode Command Line Tools，Linux 需要 `libwebkit2gtk-4.1-dev`、`libgtk-3-dev`、`libayatana-appindicator3-dev`、`librsvg2-dev`

**构建**

```bash
# 1. 前端产物 —— 宿主从磁盘读它，不依赖 dev server
cd frontend
npm ci
npm run build
cd ..

# 2. 原生宿主
cargo build --release -p anvil
```

二进制在 Cargo 的 target 目录（默认 `target/release/anvil`，可用 `CARGO_TARGET_DIR` 改）。前端构建完再启动；没有 `frontend/dist/index.html` 时宿主会直接拒绝启动并说明原因。

**打包安装程序**

```bash
# Windows
npx @tauri-apps/cli@2 build --bundles nsis --config src-tauri/tauri.bundle.conf.json
# macOS
npx @tauri-apps/cli@2 build --bundles dmg --config src-tauri/tauri.bundle.conf.json
# Linux
npx @tauri-apps/cli@2 build --bundles appimage,deb --config src-tauri/tauri.bundle.conf.json
```

`tauri.bundle.conf.json` 会把内置的 pi 运行时加进 resources；少了它，装出来的应用有界面但没有 Agent。

**只调界面**

前端可以独立跑：`cd frontend && npm run dev`，然后打开样例入口（`/?sample=chat`、`/?sample=agents`……），它们渲染固定样例数据而不是调用宿主。

## 项目结构

```
src-tauri/           Tauri 2 桌面宿主（Rust）：窗口、命令、浏览器面板、
                     会话、定时任务、连接器、供应商、更新器
crates/
  anvil-catalog/     运行时适配（pi、codex、claude、opencode）、模型目录、
                     供应商凭据、Skill 与 MCP 清单
  anvil-session/     会话服务：运行循环、权限方案、事件账本
  anvil-paths/       宿主与工具共享的路径约定
frontend/            React + TypeScript 界面（Vite），一个目录一个页面
tools/devtools/      构建脚本使用的校验与门禁 CLI
docs/                设计文档、ADR、验收门禁
```

真相在 Rust 侧：每个页面读的都是 `anvil-catalog` / `anvil-session` 产出的快照，界面不会直接跟模型通信。

## 数据与隐私

Anvil 知道的一切都在 `~/.anvil`：

| 路径 | 内容 |
| --- | --- |
| `sessions.sqlite` | 会话、运行、工具事件 |
| `catalog.sqlite` | 运行时、模型、Agent |
| `auth.json`、`models.json` | 供应商凭据与 pi 的供应商配置 |
| `skill/`、`mcp.json` | Agent 能看到的 Skill 与 MCP 服务器 |
| `workspace/` | 每个会话的项目目录 |

凭据在落盘前用系统密钥保护（Windows 上是 DPAPI）。没有任何上传：应用没有分析端点，模型请求从你的机器直接发给你配置的供应商。

需要把配置放到别处时，设置 `ANVIL_DATA_DIR`。

## 配置

模型与供应商的默认值可以来自环境变量，适合 CI 或共用机器。优先级是**设置 → 环境变量 → 默认值**；`ANVIL_PROVIDER`、`ANVIL_MODEL`、`ANVIL_BASE_URL`、`ANVIL_MODEL_API_KEY` 的语义与密钥引用规则见 [docs/model-config-env.md](docs/model-config-env.md)。

## 测试

```bash
cargo test --locked          # 宿主与各个 crate
cd frontend && npm test      # 界面（Vitest + jsdom）
```

Rust 侧覆盖的是让界面不敢撒谎的那些契约：发现、模型状态、会话顺序、权限方案、供应商文件格式。界面侧用真实组件对着 mock 宿主渲染。

## 发布

发布只由 tag 触发，推 `main` 不构建：

1. 改 `src-tauri/tauri.conf.json` 里的 `version`。
2. 打 tag：`anvil-v<version>`，推送 tag。
3. `.github/workflows/release.yml` 会先校验 tag 与配置一致，再构建 Windows/macOS/Linux，最后发布一个带更新清单的 release。

草稿对更新器不可见：清单要等所有平台都上报后才发布，所以半成品版本不会被推送出去。

## 文档

- [设计决策（ADR）](docs/adr/)
- [V1 验收门禁](docs/acceptance/v1-gates.md)
- [模型配置](docs/model-config-env.md)
- [现场作业规则](AGENTS.md) —— 这个仓库里改动怎么做、怎么取证

## 参与贡献

欢迎 issue 和 pull request。有价值的改动通常很小、很聚焦，并且带测试：

- 跟随周边的代码风格：注释解释**为什么**，代码表达**做了什么**。
- 改了行为就补测试——两套测试都会在 CI 里跑。
- 用户可见的文案要中英文同步（`frontend/src/i18n/catalogue.ts`）。
- 比一个修复更大的改动，先开 issue 对齐方向，再写代码。

## 许可证

Apache License 2.0 —— 见 [LICENSE](LICENSE)。

会议功能集成了 TinyASR（源码位于 `third_party/tinyasr/`）及其语言模型，均采用
GPL-3.0-or-later（含应用商店例外）。分发包含 TinyASR 或其模型的构建版本需遵守
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) 中的义务。

## 致谢

- [`@earendil-works/pi-coding-agent`](https://www.npmjs.com/package/@earendil-works/pi-coding-agent) —— 内置运行时，以及登录 helper 所驱动的供应商/鉴权模块。
- Bot 头像来自 Pablo Stanley 的 [Bottts](https://bottts.com/)，CC0 1.0。
