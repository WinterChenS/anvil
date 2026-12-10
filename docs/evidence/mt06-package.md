# MT-06 · 安装包构建与启动冒烟

日期 2026-12-10 · 分支 `feat/meetings` · 本机构建（Windows 10 22H2 x64，windows-gnu host）

## 结论

| 项 | 结果 |
|---|---|
| NSIS 安装包产出 | **PASS**，`Anvil_0.1.40_x64-setup.exe`，49,725,701 字节 |
| release 二进制启动 | **PASS**，`anvil.exe` 43,535,492 字节，窗口与工作台渲染 |
| 会议页在真实窗口渲染 | **PASS**（见下方快照证据） |
| 更新签名产物 | **NOT_RUN**，无 `TAURI_SIGNING_PRIVATE_KEY`，构建在打包后报错退出；安装包本身可用，但这一版不能作为自动更新源 |
| 安装 → 启动 → 卸载的完整回路 | **NOT_RUN**，交给用户在本机安装验证 |
| 双路录音实机 | **BLOCKED**，本机无麦克风端点 |

## 构建命令

```bash
cd /d/project/anvil-wt/anvil-rebuild
export PATH="/d/Program Files/nodejs:$PATH" \
       CARGO_TARGET_DIR=D:/anvil-target-meetings TEMP=D:/anvil-temp TMP=D:/anvil-temp \
       RUSTUP_AUTO_INSTALL=0 MINGW_ROOT=/d/tools/mingw64 \
       LIBCLANG_PATH=/c/Users/Administrator/AppData/Roaming/Python/Python313/site-packages/clang/native
. scripts/env-whisper.sh
npm --prefix frontend run build                     # tsc -b + vite build，exit 0
npx --yes @tauri-apps/cli@2 build \
    --config src-tauri/tauri.bundle.conf.json --bundles nsis -- --locked
```

* 前端构建 exit 0，`frontend/dist/index.html` 更新。
* `tauri build` 产出 `D:/anvil-target-meetings/release/bundle/nsis/Anvil_0.1.40_x64-setup.exe`，随后以
  `Error A public key has been found, but no private key` 退出（`createUpdaterArtifacts` 需要签名私钥）。
  这是**打包后**的签名步骤，不影响安装包本身。
* `tauri.bundle.conf.json` 带入两处资源：`frontend/dist/` → `frontend/dist/`，`bundle-runtime/pi/` →
  `runtime/pi/`。`bundle-runtime/pi` 为既有暂存（243 MB，manifest schema 1，node 24.16.0，pi 1.8.0）。
* 未改 `tauri.conf.json` 的 `version`（仍为 `0.1.40`），未打 tag，未推 `main`。

产物校验：

```text
84af83ef6cecc8cc03793fe4589ad87d7b44f3aea231a3ed35d31f5e5f5fa833  Anvil_0.1.40_x64-setup.exe
```

## 启动冒烟（真实桌面，agent-desktop）

用隔离数据目录直接启动 release 二进制：

```bash
ANVIL_DATA_DIR=D:/anvil-temp/smoke-data \
ANVIL_WEBVIEW_DATA_DIR=D:/anvil-temp/smoke-webview \
D:/anvil-target-meetings/release/anvil.exe
```

* 进程存活（`tasklist` 可见 `anvil.exe`），数据目录被创建：`catalog.sqlite`、`agents/`、`extensions/`。
* `agent-desktop snapshot` 读到窗口标题 `工作台 · Anvil`、document URL `http://tauri.localhost/`。
* 点击侧栏「会议」后，同一窗口的交互树包含：`开始录音`、`导入录音`、`转写语言`(combobox)、`准备模型`。
* 页面静态文本包含：`录音、导入与本地转写。录音在宿主里进行，离开本页也不会中断。`、
  `本次转写将使用：zh`、`还没有会议。点「开始录音」，或导入一段已有录音。`
  —— 其中 `zh` 是本机 `GetUserDefaultLocaleName` 的结果，说明「跟随系统」在打包产物中生效。
* 侧栏顺序为 `工作台 / 对话 / 会议 / Bot`，原型九页未改动。

冒烟结束后终止进程并删除隔离目录，未触碰用户真实配置。

## 交给用户验证时要看的点

1. 安装包覆盖安装后启动，侧栏出现「会议」；进入后语言显示本机系统语言。
2. 插入麦克风后：开始录音（双路或仅麦克风）→ 切到「对话」页确认悬浮控件在计时 → 回到「会议」暂停/继续 → 结束 → 详情页播放。
3. 首次转写需要「准备模型」（252 MiB 下载），下载完成后结束录音会自动排队转写。
4. 关闭窗口时若仍在录音，应弹「录音还在进行」而不是直接退出。
5. 已知限制：本包没有更新签名，自动更新源仍是已发布的 0.1.41；包版本仍是 0.1.40。
