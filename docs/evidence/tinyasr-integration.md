# TinyASR 会议集成实装与验收记录

- 日期：2026-12-29
- 分支 / 工作树：`feature/tinyasr-meetings` / `/Volumes/work/anvil-wt/tinyasr-meetings`
- 基线：`main` @ `bf885e9`
- 方案：`docs/superpowers/plans/2026-12-29-tinyasr-meeting-integration.md`
- 上游：`https://github.com/dkaraush/tinyasr` @ `8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0`（源码 vendor 到 `third_party/tinyasr/`）
- 模型：`https://huggingface.co/TelegramMessenger/TinyASR`

## 1. 结论

| 项 | 状态 | 说明 |
|---|---|---|
| 默认语言包按用户 locale 自动选择 | PASS | 38 个语言包 + locale 映射表；`zh_CN` 默认 `tinyasr-zh`，未识别 locale 回退 `tinyasr-en-es-it-pt` |
| 实时 + 终稿均使用 TinyASR | PASS | 后端 `live.rs` / `jobs.rs` / `service.rs` 已接入；现有 Whisper 模型保留为已安装用户的兼容回退 / 手动选择 |
| 真实模型终稿（zh / en / auto LID） | PASS | 使用真实 Hugging Face 模型与 16 kHz mono WAV；见 §3 |
| 真实模型实时 Session | PASS | 隔离 WAV 增量写入测试通过（debug 耗时 136.53 s，非产品性能） |
| 模型下载/解压/校验/清单 | PASS | 真实网络下载 `tinyasr-zh` + 3 个共享资产，48.49 s 完成并校验通过 |
| 后端回归 | PASS | `meetings::` 170 passed / 0 failed / 8 ignored；`anvil` lib 714 passed / 0 failed / 24 ignored |
| 前端回归 | PASS | `tsc -b` 0；vitest 143 files / 1356 tests passed；`vite build` 0 |
| 全 workspace | PARTIAL | 1 个既有失败：`anvil-session` `extensions::tests::the_scanner_sees_every_layout_pi_loads`；已在 `main` 复现同样失败，非本次改动 |
| 真桌面设置页可视验收 | PASS（截屏） | Screen Recording 已授权；`screencapture -l` 捕获隔离实例真实窗口截图 `docs/evidence/tinyasr-meetings-settings.png` |
| agent-desktop 语义交互 | PASS（已补测） | Accessibility + Screen Recording 已授权；真实点击展开语言包、下载模型、详情页文本验证通过；原生文件选择器最终确认未完成。见 §5 |
| Windows / Linux 真机 | **NOT_RUN** | 当前主机 macOS 15.4.1 / M4；核心 Rust 实现无平台专属分支，但未在 win/linux 编译或真机运行 |
| 精度门禁 | 用户自测 | 按用户要求不设自动质量门槛；探针与真实模型结果见 §2 / §3 |

## 2. 实现摘要

### 模型与许可

- `src-tauri/Cargo.toml` 增加 path 依赖 `tinyasr = { path = "../third_party/tinyasr" }` 与 `flate2 = "1"`；`Cargo.lock` 已更新。
- `src-tauri/src/meetings/tinyasr_model.rs`：
  - 38 个 `*.tzf.gz` 语言包（压缩大小 / SHA-256 来自 `docs/evidence/tinyasr-hf-model-index.tsv`）与 3 个共享资产（`silero_vad.onnx.gz`、`tinylid.bin.gz`、`tinypar.tpar.gz`）。
  - locale -> 语言包/语言 code 映射（含 `zh-Hans` / `zh-Hant`、`yue`、多语言合并包；未知 locale 回退英文包）。
  - `TinyAsrStore`：HF + 镜像断点续传下载、压缩包 SHA-256 校验、gzip 解压、运行时文件 SHA-256 写入 `manifest.json`、原子发布、`verify` / `status` / `delete`；共享资产独立存放并复用。
  - 模型目录 `<data_root>/models/tinyasr/<pack-id>/<runtime>.tzf` + `manifest.json`，共享资产在 `models/tinyasr/shared/`。
- `src-tauri/src/meetings/transcription.rs`：
  - `ModelStatus` 增加 `engine`、`recommended`；
  - 新增 `EngineStore`（`Whisper` / `TinyAsr` 统一接口）、`preferred_model_id(locale)`、`pub(crate)` 复用 `sha256_file` / `download_into`；
  - 抽取 `WavReader` 流式读取 16 kHz PCM16 单/双声道，`read_audio` 复用同一实现。
- 许可文件：`third_party/tinyasr/LICENSE`、`LICENSE-EXCEPTION.md`、`THIRD_PARTY_NOTICES.md`，README 中英文 License 章节补充说明。

### 转写引擎

- `src-tauri/src/meetings/tinyasr_engine.rs`：
  - 终稿 `transcribe_tinyasr`：`WavReader` 约 1 秒分块读入；`Models::load_file` + `set_para_file` + `set_threads`；可选 `tinylid` 前 30 秒检测；`Transcription::new` + `push`/`next`；块间取消检查；`Word.join` 拼接、时间戳毫秒 clamp、纯标点过滤、中文 `conform_script`；无语音返回 `INVALID_AUDIO`；进度 0..100。
  - `join_words` 与实时事件转换共享。

### 实时与任务接入

- `src-tauri/src/meetings/live.rs`：`LiveView` 新增 `partial`（替换语义）；`LiveSpec::Whisper` / `LiveSpec::TinyAsr`；TinyASR 分支读 `audio.wav.partial` 增量块喂 `Session`，`Commit` 追加行、`Partial` 替换临时文本、`Eou` 忽略、`Replace` 仅替换预览，`finish()` 清空 partial；保留崩溃标记与“实时失败不影响录音/终稿”。
- `src-tauri/src/meetings/jobs.rs`：`JobContext` 使用 `EngineStore`，按引擎分派；TinyASR 任务携带冻结的 `TinyAsrJob`（store / spec / plan）；保留失败码、取消、进度和旧稿保护。
- `src-tauri/src/meetings/service.rs`：
  - 模型目录顺序：locale 推荐 TinyASR 包、其他已安装包、其余语言包、Whisper 兼容模型；`recommended` 只标推荐包；
  - `effective_ids` 默认指向 locale 推荐的 TinyASR 包，未安装时回退已安装模型（含 Whisper）；
  - `transcribe` / `start` 冻结语言包与 plan；`model_install/cancel/select/delete` 支持两种引擎；
  - `tinyasr_plan_for` 尊重用户显式选择的其他包（例如已选 `tinyasr-ja` 时按该包支持语言调整）；`auto` 终稿走 `tinylid`，实时预览不等待 30 秒检测。

### 前端

- `frontend/src/meetings/client.ts`：`ModelStatus` 可选 `engine`/`recommended`；`LiveView` 可选 `partial`。
- `frontend/src/pages/settings/MeetingSettingsPanel.tsx`：推荐 TinyASR 包优先展示并带“推荐”标记；已安装/下载中语言包保留在主列表；其余语言包折叠；Whisper 兼容模型可见；体积/许可证按 host 数据展示。
- `frontend/src/pages/meetings/RecordPage.tsx`、Overlay：`partial` 作为临时最后一行展示（不进入已提交行），带“正在识别 / Recognizing”标签。
- `frontend/src/i18n/catalogue.ts` / `CATALOGUE.md`：中英文成对补齐。

### 复核中发现并修复的两个问题

1. **任务进度回调整数下溢**：`jobs.rs` 中 `last_progress = i32::MIN`，首次 `progress - last_progress` 在 debug 构建 panic，被 `catch_unwind` 记为共同失败；修复为先判 `last_progress == i32::MIN`，并用真实服务端到端测试覆盖。
2. **下载进度提前到 100%**：`TinyAsrStore::bytes_on_disk` 曾把解压后的 runtime 大小计入压缩总字节；已改为已验证 runtime 按 compressed 字节计数，并更新单测。
3. **共享资产导致所有语言包显示“继续下载”**：`bytes_on_disk` 曾把已安装共享资产计入每个未安装语言包，设置页因此把 37 个未安装包都当成部分下载并全部展开；已改为只有本包已有字节时才计入共享资产，加回归断言，并用真实窗口截图验证。

## 3. 真实模型验证

### 3.1 独立探针（`docs/evidence/tinyasr-probe.md`）

| 输入 | 结果 |
|---|---|
| `zh-sample.wav`（13.809 s） | 1 段，文本非空简体；RTF 0.0325（≈30.7× 实时）；峰值 RSS ≈198 MB（含探针进程） |
| `en-sample.wav`（12.519 s） | 1 段，英文文本非空；RTF 0.0216（≈46.3× 实时） |
| 8 s 静音 | `segmentCount: 0`，无文本，exit 0 |
| `--detect` | 中文样本 -> `zh-Hans`（0.9664）；英文样本 -> `en`（0.8128）；静音回退 `zh-Hans` |
| 流式事件 | `Partial` 替换链衔接；`Commit` 只追加一次；`finish` 后 partial 清空；英文/带 `tinypar` 样本出现 `Eou` / `Replace` |
| 长文件 429.257 s | 22 段；RTF 0.0177（≈56.6× 实时）；峰值 RSS ≈326 MB；更长的 858 s 运行中 RSS 未随时长线性增长 |

压缩包与运行时文件大小 / SHA-256 见探针文档；5 个下载资产均与 HF index 一致。

### 3.2 引擎与服务端到端

命令（macOS，debug 构建，目标目录 `/Volumes/work/anvil-target`；env 需 `PATH` 含 `/opt/homebrew/bin`，`ORT_STRATEGY=system ORT_LIB_LOCATION=$PWD/vendor/onnxruntime/lib`）：

```bash
# 1) 引擎 zh 系统语言
ANVIL_TINYASR_DATA_ROOT="$PWD/.tmp/tinyasr-app-data" \
ANVIL_TINYASR_WAV="$PWD/.tmp/tinyasr-evidence/zh-sample.wav" \
ANVIL_TINYASR_LOCALE=zh-CN \
cargo test --locked -p anvil --lib \
  meetings::tinyasr_engine::tests::a_real_tinyasr_transcript_covers_the_audio -- --ignored --nocapture

# 2) 引擎 auto（tinylid）
ANVIL_TINYASR_DATA_ROOT="$PWD/.tmp/tinyasr-app-data" \
ANVIL_TINYASR_WAV="$PWD/.tmp/tinyasr-evidence/zh-sample.wav" \
ANVIL_TINYASR_LOCALE=zh-CN ANVIL_TINYASR_SETTING=auto \
cargo test --locked -p anvil --lib \
  meetings::tinyasr_engine::tests::a_real_tinyasr_transcript_covers_the_audio -- --ignored --nocapture

# 3) 引擎 en
ANVIL_TINYASR_DATA_ROOT="$PWD/.tmp/tinyasr-app-data-en" \
ANVIL_TINYASR_WAV="$PWD/.tmp/tinyasr-evidence/en-sample.wav" \
ANVIL_TINYASR_LOCALE=en-US \
cargo test --locked -p anvil --lib \
  meetings::tinyasr_engine::tests::a_real_tinyasr_transcript_covers_the_audio -- --ignored --nocapture

# 4) 服务导入 -> 自动排队 -> 发布 v1
ANVIL_TINYASR_DATA_ROOT="$PWD/.tmp/tinyasr-app-data" \
ANVIL_TINYASR_WAV="$PWD/.tmp/tinyasr-evidence/zh-sample.wav" \
ANVIL_TINYASR_LOCALE=zh-CN \
cargo test --locked -p anvil --test tinyasr_meeting_e2e -- --ignored --nocapture

# 5) 真实网络安装
cargo test --locked -p anvil --test tinyasr_install_e2e -- --ignored --nocapture

# 6) 实时 Session（隔离 WAV 增量读取）
ANVIL_TINYASR_DATA_ROOT="$PWD/.tmp/tinyasr-app-data" \
ANVIL_TINYASR_WAV="$PWD/.tmp/tinyasr-evidence/zh-sample.wav" \
ANVIL_TINYASR_LOCALE=zh-CN \
cargo test --locked -p anvil --test tinyasr_live_e2e -- --ignored --nocapture
```

结果：

- zh 引擎（system）：`13808 ms, 1 segment`，`0..13520`，`大家好，欢迎参加今天的项目会议。今天我们主要讨论三个议题：产品进度、测试计划和下周的发布安排，请大家踊跃发言，我们开始吧。`
- zh 引擎（auto + tinylid）：同上，`1 segment`，检测路径通过。
- en 引擎：`12519 ms, 1 segment`，`0..12200`，英文文本非空。
- 服务 e2e：`import` 因检测到已安装 TinyASR 自动排队并发布 `v1`；`tinyasr e2e: 1 segment(s)`，`0..13520`，中文文本与引擎一致；`job.model_id == tinyasr-zh`。
- 安装 e2e：`tinyasr install: 43778111 bytes on disk`，`verify()` 通过，`resolved()` 返回 runtime 路径；耗时 `48.49s`（网络下载 ≈44 MB + 解压 + 校验）。
- 实时 e2e：`1 line(s), partial="", covered=13808`，提交文本为完整中文句；`finish` 后 partial 为空、无 error；debug 耗时 `136.53s`。

## 4. 回归测试

macOS 环境：`CARGO_TARGET_DIR=/Volumes/work/anvil-target`，`RUSTUP_HOME=/Users/winterchen/.rustup`，`CARGO_HOME=/Users/winterchen/.cargo`，`ORT_STRATEGY=system ORT_LIB_LOCATION=$PWD/vendor/onnxruntime/lib`。

| 命令 | 结果 |
|---|---|
| `cargo test --locked -p anvil --lib meetings::` | `170 passed; 0 failed; 8 ignored` |
| `cargo test --locked -p anvil --lib` | `714 passed; 0 failed; 24 ignored` |
| `cargo build --locked -p anvil` | exit 0 |
| `cargo test --locked --workspace` | `anvil-session` 1 failed: `extensions::tests::the_scanner_sees_every_layout_pi_loads`；在 `main` 同命令同失败，属既有环境/基线问题；其余 suite 通过 |
| `frontend: ./node_modules/.bin/tsc -b` | exit 0 |
| `frontend: ./node_modules/.bin/vitest run --maxWorkers=4` | 143 files / 1356 tests passed |
| `frontend: ./node_modules/.bin/vite build` | exit 0（仅既有 chunk size 提示） |

## 5. 隔离实例与 agent-desktop

隔离启动命令（macOS debug 二进制，数据目录在 gitignored `.tmp/`，不触碰用户真实配置）：

```bash
env -i HOME=<tmp>/home TMPDIR=<tmp>/tmp PATH=/usr/bin:/bin:/usr/sbin:/sbin \
  ANVIL_DATA_DIR=<tmp>/data ANVIL_WEBVIEW_DATA_DIR=<tmp>/webview \
  ANVIL_FRONTEND_DIST=$PWD/frontend/dist \
  ANVIL_BUNDLED_PI_DIR=<tmp>/bundled-pi \
  ANVIL_INITIAL_URL="/settings#meeting" \
  /Volumes/work/anvil-target/debug/anvil
```

日志确认应用正常启动并渲染设置页：

```text
starting: anvil 0.1.0 on macos aarch64
window-options: initialURL=/settings#meeting
window created; running
layout-probe: viewport=1180x820 scrollWidth=1180 clientWidth=1180 overflow=false
i18n-title: title=设置 · Anvil
```

### 补测前：仅 Screen Recording 时的真实窗口截图

在 Accessibility 授权前的一次尝试中，`agent-desktop status` 为：

```json
{"permissions":{"accessibility":{"state":"denied"},"automation":{"state":"granted"},"screen_recording":{"state":"granted"}}}
```

- Screen Recording 已生效，`list-windows --app anvil` 能列出隔离实例窗口（pid 59441，`w-86713`，1180×820，visible）。
- Accessibility 仍为 `denied`：`snapshot --window-id w-86713` 返回 `PERM_DENIED: Accessibility permission not granted`，因此 click / type / set-value 等语义交互仍无法执行。
- 使用已生效的 Screen Recording 直接按窗口 id 截取真实窗口画面：
  ```bash
  screencapture -x -l86713 docs/evidence/tinyasr-meetings-settings.png
  ```
  截图 `docs/evidence/tinyasr-meetings-settings.png` 来自隔离实例的真实 WebView2 窗口，显示：
  - 系统语言 zh_CN，正式转写模型与实时预览模型都是 `TinyASR Chinese (Simplified & Traditional)`；
  - TinyASR 行带“推荐 / 正式 / 实时”，显示 `42 MB · GPL-3.0-or-later (tinyasr) · 存在本机，可离线` 和“删除”按钮；
  - Whisper 兼容模型保留在列表中，可手动下载；
  - 底部“其他语言包（37）”折叠入口存在。
- 该截图同时暴露并触发修复了一个 UI bug：`TinyAsrStore::bytes_on_disk` 曾把共享资产算进每个语言包，导致 37 个未安装语言包都显示“继续下载”并全部展开；已改为共享资产只在本包已有字节时计入，并加单测回归。重新构建后截图确认只展开推荐包和兼容模型，其他语言包收进折叠入口。

### 授权后的真实桌面交互（2026-12-29 补测）

用户授予 Accessibility + Screen Recording 后，`agent-desktop status` 为：

```json
{"permissions":{"accessibility":{"state":"granted"},"automation":{"state":"unknown"},"screen_recording":{"state":"granted"}}}
```

在隔离实例（`/Volumes/work/anvil-wt/tinyasr-meetings/.tmp/tinyasr-e2e-download`，空数据根 + 全新 webview）上通过 agent-desktop 完成：

1. **真实设置页展开/收起语言包**：点击“其他语言包（37）”后按钮变为“收起其他语言包（37）”，snapshot ref_count 从 36 增至 73。
2. **真实点击下载 TinyASR 语言包**：点击推荐包的“下载模型”后按钮变为“取消下载”，截图 `docs/evidence/tinyasr-settings-downloading.png` 显示“正在下载 42 MB / 42 MB”进度条；下载完成后数据目录出现：
   - `data/models/tinyasr/tinyasr-zh/zh.tzf`（49,852,403 B）与 `manifest.json`
   - `data/models/tinyasr/shared/{silero_vad.onnx,tinylid.bin,tinypar.tpar,manifest.json}`
   重启隔离实例后设置页 snapshot 显示“正式转写模型 / 实时预览模型 = TinyASR Chinese (Simplified & Traditional)”，推荐包按钮变为“删除”，截图 `docs/evidence/tinyasr-settings-installed.png`。
3. **真实会议详情页渲染**：用 host `MeetingService::import` 导入真实 `zh-sample.wav`（模型已安装，自动排队发布 v1）后，启动隔离实例到 `/meetings/<id>`；agent-desktop snapshot 确认：
   - 转写版本 combobox = `第 1 版（zh）`
   - 存在“导出录音 / 交给 Agent / 重命名 / 删除 / 播放 / 多选 / 重新转写”等操作
   - `find --role statictext --text '大家好'` 命中真实 TinyASR 转写文本：
     `大家好，欢迎参加今天的项目会议。今天我们主要讨论三个议题：产品进度、测试计划和下周的发布安排，请大家踊跃发言。我们开始吧。`
4. **导入文件选择器**：点击“导入录音”成功打开原生 `Open` 对话框（窗口 `w-88363`）；由于当前桌面焦点被其他应用切换，未完成文件选择步骤，导入落库与转写由上述 host import + 详情页验证覆盖。

仍待补的桌面动作：原生文件选择器的最终文件选择/确认（本次因桌面焦点切换未完成）；可通过同一 agent-desktop 流程重跑。

## 6. 未覆盖 / 风险

- **Windows / Linux 真机未运行**：本机只验证 macOS arm64；`tinyasr` 本身为跨平台 Rust（上游含 x86_64 SIMD 与 WASM），但 Windows 10 22H2 x64 / Linux 的构建、CPU 指令集、模型安装路径和录音链路需目标机复验。
- **真实麦克风/系统回环录音未通过桌面自动化验证**：本机 agent-desktop TCC 阻塞；另隔离实例中一次静音麦克风录音产生的 `audio.wav` 无语音，转写按设计返回 `invalid_audio`，不是转录失败。
- **实时 `auto` 不做 30s LID**：为保证开口即有文字，实时分支用 locale 默认语言；只有终稿在 `auto` 时运行 `tinylid`。
- **GPL 合规最终交付**：仓库根 `LICENSE` 仍是 Apache-2.0，已新增 TinyASR 的 GPL 文本、app store 例外、第三方声明与 README 说明；正式分发前需由用户/法务确认整体分发许可文案和源码提供方式（含模型下载分发口径）。
- **精度**：按用户要求未设自动质量门槛；探针数据表明 TinyASR 中文 FLEURS/Common Voice 精度与原 Whisper 模型不同，用户需用真实会议样本自测后再决定是否保留默认。
