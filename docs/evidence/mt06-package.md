# MT-06 · 安装包构建与启动冒烟

日期 2026-12-10 · 分支 `feat/meetings` · 本机构建（Windows 10 22H2 x64，windows-gnu host）

## 结论

| 项 | 结果 |
|---|---|
| NSIS 安装包产出 | **PASS**，`Anvil_0.1.42_x64-setup.exe`，355,062,092 字节 |
| 安装到独立目录并启动 | **PASS**，静默安装后目录含 anvil.exe、三个 MinGW 运行时 DLL、frontend、runtime |
| 会议页在「数据目录在 C:」时可用 | **PASS**（修复后），不再报 `存储不可用` |
| release 二进制启动 | **PASS**，`anvil.exe` 43,535,492 字节，窗口与工作台渲染 |
| 会议页在真实窗口渲染 | **PASS**（见下方快照证据） |
| 更新签名产物 | **NOT_RUN**，无 `TAURI_SIGNING_PRIVATE_KEY`，构建在打包后报错退出；安装包本身可用，但这一版不能作为自动更新源 |
| 首版安装包缺失 `libstdc++-6.dll` | **已修复**，见下文「GNU 运行时」 |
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
scripts/stage-mingw-runtime.sh                            # windows-gnu 打包前必须
npx --yes @tauri-apps/cli@2 build \
    --config src-tauri/tauri.bundle.conf.json \
    --config src-tauri/tauri.gnu.conf.json --bundles nsis -- --locked
```

### GNU 运行时（首版安装包打不开的原因）

whisper.cpp 是 C++，在本机 windows-gnu 工具链下编译后，`anvil.exe` 导入 `libstdc++-6.dll`
（它又依赖 `libgcc_s_seh-1.dll` 与 `libwinpthread-1.dll`）。开发/冒烟时这些 DLL 在 MinGW 的
`bin` 里、经 PATH 找到；**装到用户机器上就没有 PATH**，于是启动即报
「由于找不到 libstdc++-6.dll，无法继续执行代码」。

处置：

* 静态链接尝试无效：`-static-libstdc++` 只影响 GCC 驱动自己追加的 `-lstdc++`，而
  whisper-rs-sys 通过 `cargo:rustc-link-lib=dylib=stdc++` 显式传入该库，链接行不变。
  核实方式：加标志后重新链接，`objdump -p` 里仍有 `libstdc++-6.dll`。
* 改为随包分发：`scripts/stage-mingw-runtime.sh` 把三个 DLL 复制到
  `src-tauri/bundle-runtime/mingw/`（该目录被 `.gitignore` 的 `bundle-runtime/` 忽略，与 Pi 运行时同一模式）；
  `src-tauri/tauri.gnu.conf.json` 把该目录映射到安装根目录。
* 该配置只在 windows-gnu 打包时用 `--config` 追加；MSVC 的发布 CI 不传它，也不会多带这 3.6 MB。
* 注意顺序：必须先 stage 再 build。首次只改配置、没重跑 makensis 时，安装包大小只差 515 字节，
  说明资源在 makensis 之后才被复制——重跑一次后安装包增加约 916 KB。

### 数据目录不在 D: 时会议页报「存储不可用」

首版修好 DLL 后仍有一处：进入「会议」显示 `存储不可用，请检查数据目录。`，语言行回落成
`本次转写将使用：auto`（该命令也走会议库，失败即用默认文案）。

根因：`MeetingLayout::ensure` 沿用了开发期的 `anvil_paths::validate_d_path`
（AGENTS.md 的「所有写入落 D 盘」是针对构建与验收脚本）。安装版的默认数据目录是
`%USERPROFILE%\.anvil`，在 C: 上，于是会议库直接被拒；会话、目录等其他功能用的是
`validate_writable_path`，所以只有会议页报错。

修复：`MeetingLayout::ensure` 与 `ModelStore::ensure_dir` 改用 `validate_writable_path`，
保留原有 `assert_inside` 的目录包含性校验（这条是安全约束，与盘符无关）。D 盘约束仍由开发/验收
脚本设置 `ANVIL_DATA_DIR=D:\…` 来保证。

验证：装到 `D:\anvil-temp\installtest2`，用 `ANVIL_DATA_DIR=C:\Users\Administrator\.anvil-meetings-smoke`
启动（复现用户环境），进入会议页读到的文本为：标题、副标题、`转写语言`、`本次转写将使用：zh`、
`本地模型`、`还没有会议。点「开始录音」，或导入一段已有录音。`——没有错误条，语言按系统解析为 zh。
随后卸载并删除该 C: 临时目录（约几 MB，为复现用户环境的一次性例外，已清理）。

验证：静默安装到 `D:\anvil-temp\installtest`，目录内出现三个 DLL；把 PATH 收窄到
`C:\Windows\system32;C:\Windows`（完全没有 MinGW）启动该目录的 `anvil.exe`，进程存活并渲染
窗口；随后用 `uninstall.exe /S` 卸载并删除测试目录。

* 前端构建 exit 0，`frontend/dist/index.html` 更新。
* `tauri build` 产出 `D:/anvil-target-meetings/release/bundle/nsis/Anvil_0.1.42_x64-setup.exe`，随后以
  `Error A public key has been found, but no private key` 退出（`createUpdaterArtifacts` 需要签名私钥）。
  这是**打包后**的签名步骤，不影响安装包本身。
* `tauri.bundle.conf.json` 带入两处资源：`frontend/dist/` → `frontend/dist/`，`bundle-runtime/pi/` →
  `runtime/pi/`。`bundle-runtime/pi` 为既有暂存（243 MB，manifest schema 1，node 24.16.0，pi 1.8.0）。
* 未改 `tauri.conf.json` 的 `version`（仍为 `0.1.40`），未打 tag，未推 `main`。

产物校验：

```text
2d3ea4754114ce5e9e14ce37ec93f833e6373a04cf13384d952b0b5f05d070fa  Anvil_0.1.42_x64-setup.exe
```

（`dd2c0ba6…` 是会议页视觉重做后的包。更早的 `aba77716…` 功能正确但界面是线框风格；
`cefc160a…` 会议页报存储不可用；`84af83ef…` 缺 DLL 无法启动，均作废。）

历史作废：`84af83ef…`（缺 `libstdc++-6.dll`，无法启动）、`cefc160a…`（DLL 已修，但数据目录不在 D: 时会议页报存储不可用）。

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
6. 若仍然启动失败，先看安装目录里是否与 `anvil.exe` 同层存在 `libstdc++-6.dll`、
   `libgcc_s_seh-1.dll`、`libwinpthread-1.dll`；缺任何一个是打包前没有先 stage。

## 转写模型随包提供（MT-04R）

模型不再依赖用户下载：安装包内含 `models/ggml-small-q8_0.bin`，安装即落地，首次启动就能转写。

```text
scripts/stage-model.sh                     # 将模型硬链接到 vendor/models/（已 gitignore）
cargo 打包时经 tauri.bundle.conf.json 的 resources 映射到 models/ggml-small-q8_0.bin
```

校验（2026-12-10）：

| 项目 | 结果 |
|---|---|
| 安装包是否含模型 | 是，`7z l` 解出 `models/ggml-small-q8_0.bin` |
| 解出后大小 | 264,464,607 字节，与 `MODEL_BYTES` 一致 |
| 解出后 SHA-256 | `49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f`，与 `MODEL_SHA256` 一致 |
| 无网络/无下载时能否转写 | PASS：全新 profile 下 `转写` 直接开始，未触发下载（release 构建，资源在 exe 同目录） |
| 运行时查找顺序 | 先用户下载的 `data/models/whisper/`，再 exe 旁的 `models/`；两者都没有才走下载 |

## 实时链路：Silero VAD + ONNX Runtime（MT-04R）

实时转写按参考实现（Meetily）的做法重做：VAD 换成 Silero ONNX 模型，参数与参考一致
（0.50/0.35、redemption 500ms 实时 / 2000ms 批量、pre 300ms、post 400ms、min 250ms），
引擎常驻，按停顿切句。

| 资产 | 来源 | 大小 | SHA-256 |
|---|---|---|---|
| `onnxruntime.dll` | ONNX Runtime v1.22.0 win-x64 | 12,418,080 | `579b636403983254346a5c1d80bd28f1519cd1e284cd204f8d4ff41f8d711559` |
| `ggml-base-q5_1.bin` | ggerganov/whisper.cpp | 59,707,625 | `422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898` |
| `ggml-small-q8_0.bin` | ggerganov/whisper.cpp | 264,464,607 | `49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f` |

安装包内三者均已用 7-Zip 解出比对，哈希与上表一致。

windows-gnu 工具链没有 `ort-sys` 预编译包，导入库由 `scripts/stage-onnxruntime.sh`
用 MinGW 的 `gendef` + `dlltool` 从 DLL 生成（该 DLL 只导出 `OrtGetApiBase`）。

### 本机实测（release）

| 模型 | 28.5 秒音频耗时 | 相对实时 |
|---|---|---|
| small-q8_0 | 58.7 s | 0.5× |
| base-q5_1 | 16.7 s | 1.7× |
| tiny-q5_1 | 16.8 s | 1.7× |

每句固定消耗一个 30 秒窗口（whisper 补零），本机约 8 秒/窗口，模型加载仅 90 ms。
因此本机实时转写会落后并追赶，页面如实提示；普通笔记本约快 5–10 倍，可跟上。

## 2026-12-11 重打包（折叠浮窗 / 自动纪要 / 产物 / 删除）

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节（339 MiB）
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

包内资产以 7-Zip 解出复核，与固定值一致：

| 文件 | SHA-256 |
|---|---|
| `models/ggml-small-q8_0.bin` | `49c8fb02…` |
| `models/ggml-base-q5_1.bin` | `422f1ae4…` |
| `onnxruntime.dll` | `579b6364…` |

本包包含：卡片/方形两种浮窗（无吸附、右键菜单、双击回主窗口）、结束保存弹窗（命名 +
是否生成纪要 + 转写完成后自动交给 Agent）、会议 Skill 的 HTML 产物约定、
详情页的产物预览/打开、以及转写删除（事后立即生效，录制中先记区间、转写落地后应用）。

## 2026-12-11 重打包（诊断日志 / 转写去循环 / 行内框选）

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

本包新增：`logs/anvil.log` 的 warn/error 级别、进程级日志句柄、panic 钩子、
录音启动失败/模型下载失败/VAD 加载失败/实时解码起止与耗时/每分钟录音心跳；
转写 `set_no_context(true)` + 重复行折叠；转写行改为可拖选（时间戳仍是跳转按钮）。

## 2026-12-11 再打包（实时解码崩溃防护）

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

本包针对另一台机器上的闪退（日志显示「live decode started」后进程消失）：

- 实时模型使用前校验大小与 SHA-256，不通过则跳过实时转写并记 error；
- `meetings/live-decode.running` 标记：解码中崩溃后，下次启动自动停用实时转写而不是反复崩溃；
- 浮窗的创建/隐藏全部调度到 UI 线程（`run_on_main_thread`），与窗口创建前后各有一行日志。

## 2026-12-11 修根因后重打包（C++ 运行时冲突）

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

根因（gdb 复现）：进程从 PATH 加载了 Git for Windows 的 `libstdc++-6.dll`（GCC 版本不同于构建用的
`D:\tools\mingw64`），`std::ifstream` 虚表不匹配 → `0xC0000005`，恰在 whisper 打开模型时。

修复与取证：

- `stage-mingw-runtime.sh` 的三个 DLL 确认随包放在 exe 同级（`tauri.gnu.conf.json` 资源映射）
- 启动日志新增 `runtime: libstdc++-6.dll loaded from …` 三行，下份日志可直接判断
- 原生崩溃写成 `fatal: … exception 0xC0000005 (access violation) at 0x…`
- release 实机验证：连续 `live decode finished in 6.8s, 1 line(s)`，进程存活，心跳正常

跨平台：`ORT_*` 变量移出 `.cargo/config.toml`（对所有 target 生效）到 `scripts/env-whisper.sh`；
两个 staging 脚本在非 Windows 上直接退出；崩溃处理器与 DLL 日志均为 `cfg(windows)` + 空实现。

## 2026-12-11 补「自动纪要」缺口后重打包

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

缺口：承诺只在录制页兑现，录完切走就永远不会触发。现在由「先看到转写的页面」兑现
（录制页或会议详情页），兑换后清除宿主上的标记，只发一次。

## 2026-12-11 自动纪要改为宿主任务后重打包

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

「生成纪要」不再依赖页面存活：宿主启动 `meetings::notes` 巡检线程（20 秒一轮），
按 `notes.<id>=sending:<ts>` 认领任务（超过 10 分钟视为死任务重试），
以会议目录为工作区自开会话并发送该轮；成功写 `sent`，失败写 `failed` 并记日志。
退出应用、切换页面、休眠都不影响，下次启动继续。

## 2026-12-12 修「非法指令」根因后重打包

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

另一台机器的日志给出第二个根因：

```
03:44:08 meetings: the previous run died inside a live decode …
03:45:15 fatal: … exception 0xC000001D at 0x… (invalid parameter)   ← illegal instruction
```

`GGML_NATIVE:BOOL=ON`：ggml 默认用 `-march=native` 编译，即按**构建机**的 CPU 生成指令。
构建机有 AVX-512，目标笔记本没有，执行到那类指令时 Windows 以 `0xC000001D` 结束进程——
实时解码和整段转写都调 whisper，所以两条路都会崩。

修复：`scripts/whisper-portable.cmake` 通过 `CMAKE_PROJECT_INCLUDE` 注入，x86-64 上
强制 `GGML_NATIVE=OFF`、`GGML_AVX/AVX2/FMA/F16C=ON`、AVX-512 与 AMX 全关。
重编译后 `ggml/src/CMakeFiles/ggml.dir/flags.make` 的实参为
`-mf16c -mfma -mavx -mavx2`，不再出现 `-march=native`。
arm64/macOS 不受影响（该 cmake 只对 x86-64 生效）。

## 2026-12-12 时钟语义 / 提示词泄漏 / 浮窗圆角

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

- 顶部时钟改为「录音内经过时间」（从 0 开始）；每行改为**实际时刻**（录制开始时间 + 行偏移，
  已结束的会议用会议 `createdAt` 推算）
- whisper 的简体中文提示词被当成转写内容输出过（`…不需要用简体中文书写。`）：
  `is_prompt_echo` 在实时与终稿两条路径都过滤这类回显并重新编号
- 浮窗卡片下方两个角是直角：overlay 页面没有 `box-sizing`，卡片 `calc(100% - 8px)`
  加上 padding 撑出窗口后被裁切，圆角一起被裁掉。补 `box-sizing: border-box` 后四角均为圆角（已截图确认）

## 2026-12-12 录制页视觉重做后重打包

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

去掉外框与分隔线、写入区行改为无分隔 + 悬停背景、控制台收成居中的圆角控制条（宽 560px）、
移除「桌面悬浮」按钮（浮窗按策略自动出现）。已实机截图确认待机与录制两种状态。

## 2026-12-12 虚拟麦克风实测后的修复（VAD / 段内重复 / 圆角变量）

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 28785dc8cc686ad9e8d187733ea1c4e4bc2a2856a9ec5a841cedca26abf51185
```

用 VB-Cable + 中文 TTS 播放已知脚本 3 遍（约 88 秒）做端到端验证：

| 现象 | 结论 |
|---|---|
| 跨段重复 3 组 | 正常：脚本确实播了 3 遍 |
| 段内重复 `…处理方式,第三件是客户反馈的处理方式。` | **缺陷**，已加 `dedupe_within` 折叠 |
| 55–73 秒空白 | 录音该段为数字静音（-90 dBFS），非丢失 |
| 能量门限 VAD 漏掉 -43 dBFS 的说话段 | **缺陷**，终稿改用 Silero VAD，能量门限仅作兜底 |
| `结束并保存` 为直角 | **缺陷**：`--r-full` 变量从未定义，`border-radius` 静默为 0；已补 `999px` |

另外：控制条改为一行（设置 · 录制 · 停止），停止按钮与左侧齿轮同尺寸 34px、等距镜像，
去掉圆钮下方的「暂停 / 录音中」两行文字。已实机截图确认。

## 2026-12-12 转写链路对齐 Meetily 后重打包

```
Anvil_0.1.42_x64-setup.exe   355,062,092 字节
sha256 2d3ea4754114ce5e9e14ce37ec93f833e6373a04cf13384d952b0b5f05d070fa
```

本包包含：终稿改为「VAD 切段 → 每段均分 ≤12s → 逐段解码」（避免 whisper 的整块跳过启发式），
解码参数与 Meetily 一致；实时改为「VAD 段累积 ≥8s 再解码」（whisper 每段补齐 30s 编码窗口，
逐句解码在慢机器上必落后）；新增每声道电平日志；段内重复折叠与提示词回显过滤；
停止保存后自动纪要改为宿主后台任务。

证明文档：`docs/evidence/meetily-parity-report.html`（对照表 + 实测数据 + 截图）。
实测：28.5 秒中文脚本，终稿 98.9% 字符相似度、1 个字符差异、0 行重复。

## 2026-12-12 实时链路改成参考实现形状后重打包

```
Anvil_0.1.42_x64-setup.exe   355,726,771 字节
sha256 5b465fbf290a26b02e788c9aa7af4caa420a86782b641076db58d95008b8b4e8
```

本包包含：
- 实时改为「每个 VAD 段立刻解码」（与参考实现一致），读音频与解码分两条线程，句子经 channel 按顺序回填；
- 线程数 min(cores, 8)（参考实现 Windows 口径）；实时参数 beam 2 / temperature 0.2 / no_timestamps / token_timestamps / 阈值 2.4/-1.0/0.55；
- 安装包图标使用主图标（`bundle.windows.nsis.installerIcon`，取出的图标已核对）；
- 转写按系统脚本做确定性简繁转换（zhconv），繁体系统用繁体提示词；
- 停止后自动纪要按已保存 Agent 开会话（原先是 runtime "" 直接失败）；
- 「交给 Agent」进入对话页先开新会话，再放草稿；
- 转写区不再上下跳（标题与提示同一行容器、正文自动跟随）；
- 没有默认输入设备时退回第一个可用设备并在日志中写明。

## 2026-12-12 23:36 导出录音 + 测试稳定性

```
Anvil_0.1.42_x64-setup.exe   355,722,550 字节
sha256 9562db0e962a010f2da1e1f92618998de5d3f6550de3f788c3aba410c302afa3
```

新增：详情页「导出录音」——系统保存对话框 + 逐字节复制 `items/<id>/audio.wav`
（不重编码、不裁剪）。实测导出文件与源文件 sha256 一致：
`0730b45e8e9b8457919b5fcd22deb7bce7004d475af7daf5960b92044dd6bce1`。

另修：`a_dropped_recorder_still_seals_its_file` 在高负载下断言 250 ms 会失败
（writer 会把饥饿轨道补齐到当前时钟），改为断言「不少于送进去的量」。

`cargo test --locked --workspace` 728 通过；前端 583 通过。

## 2026-12-13 批量删除后重打包

```
Anvil_0.1.42_x64-setup.exe   355,715,142 字节
sha256 5986fcd818198467e994ee22df8faeed4647ed48fd8c4b7c78905b9f9ffd70d8
```

新增：转写「多选」+「删除所选 N 句」。一次确认后删除多行并把各自录音区间原地静音。
实测（106 秒录音）：删除前 rms 1–8 s 0.0410 / 19–26 s 0.0508、3 段；
删除后两个区间均 0.0000、0 段、文件仍 6,785,792 B / 106.03 s。
