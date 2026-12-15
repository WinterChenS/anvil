# 侧栏品牌块移除、Pi 内置 MCP / Subagent：改动与验收

日期 2026-12-15 · 分支 `feat/meetings` · 起点 `ffcbfdb` · 提交 `4b47c90`（UI-BRAND-01）、`8f9ca2a`（MCP-PATH-01）

## 1　结论

| 项 | 结果 |
|---|---|
| 左侧 logo + 名称整块去掉 | **PASS**（Windows 深色/窄窗、Linux 浅色实机） |
| Subagent 是否内置 | **内置**：Pi 运行时包内 `examples/extensions/subagent`，安装包随 `bundle-pi` 带入，首次启动复制进代理目录 |
| Linux 为什么提示「未安装 / This pi package does not ship the subagent example」 | 上一轮 Box 上的客户端是 `git clone` + `cargo build`，**没有做 `bundle-pi --target=linux-x64` 暂存**，`/usr/lib/Anvil/runtime/pi` 不存在，应用手里没有 Pi 运行时可用；暂存后提示消失、启动日志写出 `installed the bundled subagent extension (4 agent(s), 3 prompt(s))` |
| MCP 是否用 Pi 的 MCP | **是 Pi 运行时自带的 MCP**（包内 `@earendil-works/pi-mcp`，随 Pi 一起打包，不是需要另装的插件），读 `<agent dir>/mcp.json` |
| MCP 页的增删是否真的落到 Pi 读的文件 | 修前 **否**，修后 **是**（见 §3） |
| 前端全量测试 | **PASS**　94 文件 / 835 用例（主 Agent 亲跑） |
| `cargo test -p anvil-catalog` | **PASS**　103 + 1 + 42 + 1 + 3，全 0 失败 |
| `cargo test -p anvil-devtools --lib bundle_pi` | **PASS**　10 用例（含新增 `a_missing_pi_mcp_is_rejected`） |
| `npm run build` / `tsc -b` | **PASS**　退出码 0 |

## 2　侧栏品牌块（UI-BRAND-01，`4b47c90`）

- `frontend/src/shell/Sidebar.tsx`：删除 `<Link className="brand">`（logo + mark 两个 `<img>` 与链接），侧栏第一个元素是「搜索」。
- `frontend/src/shell/shell.css`：删除 `.brand` / `.brand:hover` / `.brand-logo` / `.brand-mark-img`、暗色主题的滤镜覆盖、窄断点的两条品牌规则，并把 `.brand-logo` 从共享 `display:none` 列表拿掉；顶部内边距改为 `max(var(--space-5), var(--window-top-inset,0px))`，窄断点同理保留窗口 chrome 的 inset（macOS / Linux 的红绿灯区域）。
- `public/brand-logo.png`、`brand-mark.png` 保留：Bot 头像仍用 mark，侧栏不再引用。
- 测试：`shell.test.tsx` 两处 `getByRole('link', {name:'Anvil'})` 改为断言其不存在，并新增「侧栏首元素是搜索按钮、无 `.brand`」；`keyboard.test.tsx` 首 tab 停止位从品牌链接改为「搜索」。旧实现回退跑该两文件：4 failed / 13 passed（已记入子 Agent 报告）。

实机：

| 文件（`D:/anvil-temp/chatact/`） | 字节 | sha256 |
|---|---|---|
| `90-sidebar-no-brand.png`（Windows 工作台·深色） | 108,888 | `9b7bceb1a938da80423d9be038f5631109219947f8a590b6fd0dd9ca1108427e` |
| `98-sidebar-narrow.png`（Windows 880×600 图标栏） | 21,881 | `6c51e1351ba2268f4f17a5b0bad7d5d5f8778dff6e32398a2ebef103b9a9a99f` |
| `100-linux-no-brand.webp`（Box Linux 浅色） | 102,024 | `1f26b0feb56f5e37ea78439e23a6895d17fcc7e10eefb68a88b84fdf03395497` |

## 3　MCP 路径与内置校验（MCP-PATH-01，`8f9ca2a`）

### 3.1 修掉的缺陷

捆绑运行时（ADR 0009）的 `PI_CODING_AGENT_DIR` 是 Anvil 数据目录（`~/.anvil`），Pi 的 MCP 写法/读取与 OAuth 会话都在那里：

- `crates/anvil-catalog/src/mcp.rs::config_path("pi", home)` 原来固定写 `home/.pi/agent/mcp.json`；
- `oauth_token("pi", …)` 原来固定读 `home/.pi/agent/mcp-auth.json`；
- 而目录扫描走 `PiAdapter::agent_dir`（已正确解析成 bundle.agent_dir = `<data dir>`）。

后果：在 MCP 页添加/删除服务器，写的是 `~/.pi/agent/mcp.json`，捆绑运行时根本不读；下一次重新扫描读 `<data dir>/mcp.json`，刚加的条目还会消失。探测远程服务器时也拿不到 `<data dir>/mcp-auth.json` 里的 OAuth token。

修法：两处都改走 `providers::config_dir(home)`（bundled agent dir → `PI_CODING_AGENT_DIR` → `~/.pi/agent`），与适配器和 providers 用同一条规则；`PiAdapter::read_mcp` 记录里的 `source` 也改成实际解析出的路径，不再固定写 `~/.pi/agent/mcp.json`。新增单测 `pi_mcp_paths_follow_the_agent_directory_overrides` 覆盖 write/remove/oauth_token/header_values（带 env 串行锁与还原）。

### 3.2 实机验证（Windows，真实档案）

1. 打开 工具与自动化 → MCP（页面顶部本来就写着 `配置文件 ~/.anvil/mcp.json`）。
2. 点「+ 添加服务」，填 `uicheck` / `node --version`（`96-mcp-form.png`），点「添加」。
3. 结果（`97-mcp-saved.png`）：列表出现 `uicheck node`，且 **`C:/Users/Administrator/.anvil/mcp.json`** 生成了
   ```json
   { "mcpServers": { "uicheck": { "args": ["--version"], "command": "node" } } }
   ```
   `C:/Users/Administrator/.pi/agent/mcp.json` 保持原样（只有原先那条 `box`），证明写入不再落到错误路径。
4. 点「删除」→「确认删除」：列表条目消失，`.anvil/mcp.json` 变回 `{"mcpServers":{}}`。

| 文件 | 字节 | sha256 |
|---|---|---|
| `96-mcp-form.png` | 121,722 | `57885de00018162ae7617f34389b37593df24fb4bee93b84799b9e892c64b5cf` |
| `97-mcp-saved.png` | 108,125 | `6636ddf9f30e173260a966801a46463e69364fe848136f6b922d621dd358ccce` |

### 3.3 MCP 内置的打包校验

`tools/devtools/src/bundle_pi.rs`：`Layout` / `verify_tree` / `Manifest` 增加 `pi_mcp`（`pi/node_modules/@earendil-works/pi-mcp/dist/index.js`，支持 hoisted 与 nested 两种布局，写法同 `pi_ai`）。暂存树缺 `pi-mcp` 时 `bundle-pi --check-only` 失败。Windows 与 Linux 两边都重新暂存并通过复检：

```
bundle-pi check: ...\src-tauri\bundle-runtime/pi is complete (win-x64, pi 1.8.0)      exit=0
bundle-pi check: /home/user/anvil-src/src-tauri/bundle-runtime/pi is complete (linux-x64, pi 1.8.0)   exit=0
```

`Manifest` 新字段 `pi_mcp` 会让旧 manifest 读不出来（缺字段），因此两边暂存树已重新生成 manifest，`D:/anvil-target-meetings/release/runtime/pi/manifest.json` 也同步为新的；应用侧 `BundledPi` 的 `Manifest` 反序列化忽略未知字段，旧 manifest 仍能启动。

## 4　Linux 上 Subagent 提示的原因与验证

- Box 上上一轮的 `~/anvil-run/anvil` 是直接 `cargo build --release -p anvil` 的产物，没有 `runtime/pi`，日志写着：
  `pi: bundled runtime unavailable at /usr/lib/Anvil/runtime/pi: the bundled Pi runtime is missing (.../manifest.json)`。
  应用没有捆绑 Pi，自然没有 `examples/extensions/subagent` 可复制，界面显示 `chat.subagent.missing / noSource`（"This pi package does not ship the subagent example. Update pi first."）。这句文案让“没有运行时”看起来像“pi 包不完整”，容易误解。
- 本轮在 Box 上构建并暂存了 linux-x64 的运行时：
  ```
  ~/anvil-target/release/anvil-devtools bundle-pi --target=linux-x64   → staged (node 24.16.0, pi 1.8.0)
  sudo cp -r ~/anvil-src/src-tauri/bundle-runtime/pi /usr/lib/Anvil/runtime/pi
  ```
  重启应用后日志：
  ```
  pi: bundled 1.8.0 (node 24.16.0) at /usr/lib/Anvil/runtime/pi
  pi: agent_dir=/home/user/anvil-linux-data skill_root=/home/user/anvil-linux-data/skill
  shell: installed the runtime shell extension (2 file(s) in .../extensions/anvil-shell)
  pi: installed the bundled subagent extension (4 agent(s), 3 prompt(s))
  pi: installed the background worker extension at .../extensions/anvil-background
  ```
  聊天页底部的 subagent 提示条消失（`101-linux-chat-no-notice.webp`），`extensions/subagent/`、`agents/*.md`（含原有用户文件）就位。所以「本来就是内置的」对**安装包**成立；上一轮只是这台 Box 的构建跳过了暂存步骤。

| 文件 | 字节 | sha256 |
|---|---|---|
| `101-linux-chat-no-notice.webp` | 35,380 | `c07fb4b8faf6b32d00254eac32e4c6a2fc110f87a8a465e1034aa2e4bc0d3c97` |

## 5　构建与测试

```
$ npx vitest run            # frontend, HEAD 含 4b47c90
 Test Files  94 passed (94)
      Tests  835 passed (835)
   Duration  308.90s
   log: D:/anvil-temp/chatact/final-vitest-2.log  sha256 1c53b5f5075844015d623004f5690ee797266c673fe7cf9779717d8ab721d668

$ cargo test --locked -p anvil-catalog
   103 passed; 0 failed (lib) · 1 passed (bundled_pi) · 42 passed (catalog_contract)
   1 passed (damaged_pi) · 3 passed (example)

$ cargo test --locked -p anvil-devtools --lib bundle_pi
   10 passed; 0 failed

$ cargo check --locked -p anvil        # 子 Agent：exit 0
$ npm --prefix frontend run build      # exit 0
$ npx tsc -b --pretty false            # exit 0
```

Windows 重新构建：`D:/anvil-target-meetings/release/anvil.exe`，48,974,339 B，sha256 `a6d9ebabafdc9038d3eedceabd6a1ce59924d78f7d2a2563cae9a61745707e97`；`release/frontend/dist` 与新 `frontend/dist` 同步（`main-DS2zkXbk.js`、`main-BWrqqkjf.css`）。

## 6　未做 / 注意

- Box 上没有 Pi 登录态，所以 Linux 上只验到「运行时被识别、subagent 安装、提示消失」；没有在 Linux 上跑真实一轮模型对话或 MCP 探测。
- 数据目录里此前那条需要登录的 `box` MCP（`~/.anvil/mcp.json.disabled`）仍保持禁用：没登录时它会让 Pi 在收尾时触发 `UV_HANDLE_CLOSING` 断言、每轮报「本轮未能完成」。登录（`/mcp`）后再把文件改回 `.anvil/mcp.json` 即可；`~/.pi/agent/mcp.json` 里那条旧的 `box` 是被旧写入路径留下的，捆绑运行时不读它。
- 本轮没改 `~/.pi/agent/mcp.json`（旧路径的遗留文件），也没动用户原来的 `mcp.json.disabled`。
- 侧栏无品牌块后，窗口本身的标题栏/任务栏图标未改；如果需要去掉窗口标题也应另说。
