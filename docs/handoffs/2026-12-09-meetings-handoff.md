# 交接：Anvil 会议功能（feat/meetings）

> 写于 2026-12-09 17:20。接手者请先读完第 0、1、5 节再动手。

## 0. 一句话现状

MT-00 / MT-01 / MT-02 / MT-03 / MT-04 / **MT-04R / MT-05 / MT-06 的代码部分已提交并自测通过**
（HEAD `9a0b812`）。剩余的是**只在真机/真产物上才能完成的验收**：双路录音实机、真实桌面交互、
打包与升级回归（见第 6、10 节）。

> 2026-12-09 18:30 接手记录：交接文档原写「MT-03 后端代码已全部写完」，实测**不成立**——
> 缺导入（`meeting_import`）与回听（`meeting_playback`）整块，且 `read_audio` 拒绝录音器自己写出的
> 双声道文件。三处都已在 `467d3bf` 补齐，详见第 3 节。

## 1. 仓库与分支

| 项 | 值 |
|---|---|
| 仓库 | `D:\project\anvil-wt\anvil-rebuild` |
| 分支 | `feat/meetings`（从 `main` @ `a2ca515`，0.1.40 拉出） |
| 当前 HEAD | `3f30163 feat(meetings): one recorder behind the host, and its commands [MT-02]` |
| 任务书 | `docs/superpowers/plans/2026-12-08-anvil-meetings-implementation-plan.md`（205 行，checkbox **未被维护**，进度以本文档为准） |
| 上游参考 | `D:/project/anvil-wt/ref/meetily`（Meetily v0.5.0，commit 9e50dc2，MIT） |

**用户硬性约束：未经用户明确确认，不得合并回 `main`，不得打 tag、不得改 `tauri.conf.json` 的 version。**
版本号只在真正发版时递增，本地反复打包不要动。

## 2. 进度

| 任务 | 状态 | 说明 |
|---|---|---|
| MT-00 基线与音频风险 | ✅ 完成 | cpal WASAPI loopback 可用；whisper 探针全套实测；证据在 `docs/evidence/` |
| MT-01 仓储与恢复 | ✅ 已提交 `a78620b` | 独立 `meetings.sqlite3`、原子改名发布、删除重试、`reconcile` 封口 |
| MT-02 双路录音 | ✅ 已提交 `7590b83` / `daa3924` / `3f30163` | 设备枚举、双路采集、16k 重采样、WAV 每 5s 回填、`MeetingService` 单录音 + 11 条命令 |
| MT-03 导入 + 离线转写 + 回听 | ✅ 已提交 `467d3bf` | 导入 4 格式、离线转写、宿主回听；见第 3 节 |
| MT-04 页面 + 悬浮控件 | ✅ 已提交 `dad5499` | `/meetings` 列表、`/meetings/:id` 详情（播放/转写稿/版本/重转写）、壳层悬浮录音控件、单一快照订阅 |
| MT-04R 复核修复 | ✅ 已提交 `0aedcda`…`ba4a4fd` | 见第 10 节 |
| MT-05 会话交接 + Skill | ✅ 已提交 `69ef5fa` / `d5138da` | `meeting_prepare_chat`、`meeting_install_skill`、草稿交接 |
| MT-06 退出保护 | ✅ 已提交 `9a0b812` | 关闭/更新前询问，不丢录音；打包回归未做 |
| MT-06 退出保护 + 打包 | ⬜ 未开始 | |

MT-02 自测：会议模块 48 单测 + `host_contract` 30 全过；`cargo test --locked --workspace` 25 套件 ok。

## 3. MT-03 实际交付（`467d3bf`）

原工作区的 13 个改动 + 6 个新路径已全部提交，并在其上补齐：

- **导入**（`meetings/import.rs`，命令 `meeting_import` / `meeting_cancel_import`）：Symphonia 0.5.4
  解码 WAV/MP3/M4A(AAC)/FLAC，**按内容识别**；逐包头流式解码 + 重采样到 PCM16 16k 写
  `audio.wav.partial`，probe 通过才 rename 发布，失败/取消删目录，绝不留半成品会议行。
  一次只允许一个导入；picker 在宿主里（`workspace::pick_audio_file` + `PickKind::Audio`），
  页面拿不到路径。
- **回听**（`meetings/playback.rs`，命令 `meeting_playback`）：`play/pause/seek/status/close`。
  feed 线程读文件并重采样到设备率，cpal 回调只搬帧、不碰文件；位置按**已播放**帧数算。
  录音开始时停回听（否则系统轨会把回听内容录进去）；删除会议前先停流。
- **两处既有缺陷**：`transcription::read_audio` 原先只接受 mono，而录音器固定写双声道
  （左麦/右系统）→ 任何录音都转写失败 `invalid_audio`；现接受 1–2 声道，立体声用饱和求和
  混成 mono（纯麦克风录音不会白掉 6 dB）。`workspace::pick_file` 增加 filter 参数。
- **测试夹具**：`src-tauri/tests/fixtures/audio/` 6 个小文件（4 容器 + 44.1k 立体声 WAV +
  无音轨 MP4），由 ffmpeg 从 0.6 s 正弦音生成后入库。

验证：`cargo test --locked --workspace` 25 套件 **657 passed / 0 failed**（基线为 635）。

### MT-04 补充（`dad5499`）

- 路由：`SHELL_ROUTES` 仍锁 9 条（G0 证据依赖它），会议走 `PRODUCT_ROUTES` + 前缀解析；
  侧栏插在「对话」之后；两条原 shell 测试改成「9 条全在且顺序不变 + 产品条目是增量」。
- 状态：`RecordingProvider` 轮询宿主快照并按 `revision` 丢弃旧值；两次轮询之间页面本地推进
  最多一个轮询间隔，宿主 `activeMs` 仍是准绳。
- 宿主新增一条命令 `meeting_transcript`（分页，`version` 缺省取当前版本）：详情页需要正文，
  而 `meeting_detail` 故意只带版本头，避免每次列表刷新捎带两小时转写稿。
- 验证：`npm --prefix frontend test` 64 文件 528 通过；`vite build` 通过；`host_contract` 30 通过。

### 仍未验证

- 真机双声道录音与中文转写：本机无麦克风端点，见第 6 节决策 2。
- 打包 / 干净安装 / 升级路径：属 MT-06，未开始。

## 3b. MT-04R / MT-05 / MT-06 实际交付（`0aedcda`…`9a0b812`）

按 `docs/anvil-meetings-technical-review.md` 逐项复核后，插入 MT-04R 并补齐后续任务。逐项结论见实施方案 §9。

- **录音（`0aedcda`）**：`capture::start` 等待设备真正开播（10 秒超时），任一路失败释放另一路；每个音频块带单调时间戳，写入按时间轴对齐，掉线超过 500 ms 用静音补齐并计入 `gaps`/`gapMs`；音频队列上限 2 分钟/轨，超限丢新块并报错；重采样改为跨块连续（消除约 3 ms/百回调的漂移）；暂停先排空再移时间轴原点，停止排空全部尾帧。
- **恢复与路径（`0aedcda`）**：`reconcile` 会修复 `audio.wav.partial` 的头部并发布为 `interrupted`；失败一次的行下次启动重试；只有已发布音频旁边的残留 partial 才清理；`publish_audio` 传播 sync 错误（Windows 需写权限）；`WavSink::write` 拒绝越过 RIFF 上限；`ensure_item`/`remove_item` 做 canonical 包含检查。
- **转写（`17e40c3`、`2352eab`）**：`read_audio` 改为 1 MiB 流式读取（峰值从约 920 MB 降到约 460 MB 一份 f32）；`clamp_span` 同时夹住起点与终点；全静音（无 VAD 区间且 RMS < 0.005）判为「未识别到语音」；任务终态不再静默吞错，写入失败重试一次后落 `interrupted`；进度事件只发主窗口；`update_job` 命中 0 行现在报 `NotFound`。
- **回听（`4a1c341`）**：首次播放用哨兵强制定位到 data 块与请求起点；`frames_to_take` 允许在文件读完后取尾帧并用静音补齐缓冲；输出设备启动失败置 stopped（页面看到 idle）；录音中拒绝播放（`recording_busy`）。
- **前端状态与页面（`afbbe3e`、`cf3fd63`、`ba4a4fd`）**：快照排序改为「同场比 revision、换场直接接受」，并记住已结束的录音，防止迟到的响应把控件翻回「录音中」；详情页支持分页加载、本场本地控制、缺口提示；列表页可选设备/模式、删除确认、下载进度与取消、导入取消；录音结束或导入完成后模型就绪则自动排队转写。
- **会话交接（`69ef5fa`、`d5138da`）**：`meeting_prepare_chat` 把选中版本渲染成 `items/<id>/transcripts/v<n>.md`（幂等、原子、路径不越界）；`meeting_install_skill` 用 `include_str!` 的模板安装 `anvil-meeting-notes`，已有用户版本不覆盖；详情页「交给 Agent」只把提示词、`@skill` 与快照路径放进草稿，**不调用任何 `session_*`**，草稿非空时不覆盖并给出提示。
- **退出保护（`9a0b812`）**：关闭主窗口时若有录音，`prevent_close` 并发 `anvil://meeting-exit-requested`；页面弹窗「继续录音 / 结束并退出」，后者经 `meeting_exit_choice("stop")` 封存（跳过自动转写）后由宿主关窗；更新安装在录音进行中被拒绝。

## 4. 本机工具链真相（踩过的坑，别重踩）

- host 是 **x86_64-pc-windows-gnu**（rustc 1.95.0，MinGW gcc 16.2.0 + ld），**不需要 MSVC**。
- `scripts/env-rs.ps1` 仍断言 `D:/Microsoft/VS/2022/BuildTools` 存在，该目录已不存在 → **该脚本恒 exit 2，不要用**。
  构建一律 bash + 上面的环境变量。
- **2026-12-09 18:00 环境事故**：C 盘清理把整个 WinGet 包目录删空，`mingw64`（gcc 16.2.0 + cmake
  4.4.4 + mingw32-make）随之消失，构建直接失败。已下载同版本 WinLibs 便携包解压到
  **`D:\tools\mingw64`**（gcc 16.2.0 / cmake 4.4.4，与旧构建记录一致）。构建命令：

  ```bash
  export CARGO_TARGET_DIR=D:/anvil-target-meetings TEMP=D:/anvil-temp TMP=D:/anvil-temp \
         RUSTUP_AUTO_INSTALL=0 MINGW_ROOT=/d/tools/mingw64 \
         LIBCLANG_PATH=/c/Users/Administrator/AppData/Roaming/Python/Python313/site-packages/clang/native
  . scripts/env-whisper.sh
  cargo test --locked --workspace
  ```

  `env-whisper.sh` 现在依赖上面两个已导出的变量，否则自己探测会失败（默认 `python` 没有 `clang` 模块）。
- **跑测试必须去掉 `PI_CODING_AGENT_DIR`**：Pi harness 会导出它，`anvil-catalog` 的 provider 测试会
  去读真实 `~/.pi/agent/auth.json`，稳定假红 5 个。用 `env -u PI_CODING_AGENT_DIR cargo test ...`。
- `cargo fmt --all -- --check` 在基线就有 **230 处差异**（rustfmt 2024 import 排序），不是本次引入。
  **不要全仓 fmt**，新增文件单独 `rustfmt --edition 2024 <file>`。
- whisper-rs 在 windows-gnu 上的三个硬坑已固化进 `scripts/env-whisper.sh`：
  1. bindgen 需要 libclang（`pip install libclang`）；
  2. 必须 `BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu` 指 MinGW target + 头目录，且路径用 Windows 形式；
  3. gnu 下缺 advapi32，已由 `src-tauri/build.rs` 用 `rustc-link-arg` 补。
- `hound 0.3` 在 rustc 1.95 编不过，探针里改为手写 WAV 解析。
- 契约改动必须**三处同步**：`permissions/anvil.toml`（手写 allow 列表）、`capabilities/main.json`、
  `src-tauri/tests/host_contract.rs`（对命令数组做精确断言）。漏一处测试就红。

## 5. 磁盘红线（最重要，上次就是这么爆的）

C 盘只有 150 GB，**2026-12-09 16:40 曾被打到剩 0 MB**。根因和处置：

- **根因**：WorkBuddy 的「修改文件前备份」会把构建产物镜像到
  `C:\Users\Administrator\.workbuddy\workspace\sessions\<session>\modify_backup`，一次 Rust/Tauri 构建能镜像 18 GB。
- **已做**：在 `excluded_backup_roots.json` 里加了 11 条排除（`D:\anvil-target-meetings`、`D:\anvil-temp`、
  `D:\anvil-models`、`D:\anvil-evidence`、`node_modules`、`frontend\dist`、`src-tauri\target`、
  `tools\whisper-probe\target`、`D:\maven\repository` 等）。**同一会话有效，换会话要重新确认。**
- **要求：构建产物一律直接删除，不经过回收站。**

```bash
# 正确：直接删，不进回收站，不弹确认
rm -rf /d/anvil-target-meetings /d/anvil-temp
rm -rf /d/project/anvil-wt/anvil-rebuild/frontend/dist
rm -rf "/c/Users/Administrator/.workbuddy/workspace/sessions/<session>/modify_backup"
```

- **不要**用 `Remove-Item`、`del`、`.NET Directory.Delete`、`robocopy /MIR` 删大批量文件：
  这台机器上它们会**静默失败**（PowerShell 报 exit 1 且无任何输出，日志都写不出来），
  已实测；Git Bash 的 `rm -rf` 一次成功。
- 删任何东西前只删这几类：`target/`、`dist/`、`*-temp`、`modify_backup`、`Temp`、`logs`、`*-updater`。
  **不要碰** `D:\anvil-models`（whisper 模型，重下要几十分钟）、`docs/`、`D:\anvil-evidence`、`AppData\Local\hermes`。
- 每次大构建前后各看一眼：`df -h /c | tail -1`，低于 3 GB 就先清 `modify_backup`。

## 6. 需要用户拍板的两个决策（不要自行决定）

1. **whisper 默认语言**：计划书写「默认自动」，但实测 `auto` 最差（输出繁体 + 幻觉 + 多一次 encode，
   174.8s 样本用 237s）。实测最优是 `--language zh` + prompt「以下是普通话的句子，用简体中文书写。」。
   → 是否改成默认中文、auto 只作为显式选项？
2. **双路录音实机验收**：本机 `Get-PnpDevice -Class AudioEndpoint` **只有两个输出端点**（G7u Pro / Mi TV），
   **没有麦克风端点**，双路的麦克风一路 BLOCKED。要插 USB 麦克风或换机才能做 MT-02/MT-06 的实机验收。
   MT-02 的代码与单测已完成，但「实机录到自己和远端」这一条无法在本机通过。

## 7. 已确认的 whisper 实测结论（可直接照做）

- 模型选 **`small-q8_0`**：中英文短样本文本与 f16 一致，RTF 0.78–0.92，峰值 570 MiB（f16 0.59 更快但大一倍，q5_1 反而更慢）。
- `greedy` 比 `beam5` 快 20%、省 120 MiB，文本只差标点 → 默认 greedy。
- 时间戳必须 clamp（whisper 会给出超出音频长度的 endMs）。
- 长静音会幻觉：用「**整段推理 + VAD 区间过滤**」，156s → 106s；**分段推理反而 504s**（每段一次 encode）。
- 产品边界：长音频中英混说会汉化/意译（deadline→队连中、marketing→市场的、Alice→Alas），需在 UI 上说明。
- 证据：`docs/evidence/mt00-whisper-probe.md` + `docs/evidence/raw/whisper-probe/*.json`；
  模型在 `D:/anvil-models/whisper/`（f16 / q8_0 / q5_1）。

## 8. 下一步顺序（建议）

1. ~~编译验证 + 补 MT-03~~ → 已完成（`467d3bf`）。
2. ~~MT-04~~ → 已完成（`dad5499`）。
3. ~~MT-04R 复核修复~~ → 已完成（`0aedcda`…`ba4a4fd`）。
4. ~~MT-05 会话交接 + Skill~~ → 已完成（`69ef5fa`、`d5138da`）。
5. ~~MT-06 退出保护~~ → 已完成（`9a0b812`）。
6. **剩余的都是真机/真产物验收**，见第 10 节。全部完成后**停下来等用户确认**，再谈合并与发版。

## 10. 仍未完成的验收（不得记为 PASS）

| 项 | 状态 | 需要什么 |
|---|---|---|
| 双路录音实机（麦克风 + 系统声音） | **BLOCKED** | 本机 `Get-PnpDevice -Class AudioEndpoint` 只有两个输出端点，没有麦克风端点。插 USB 麦克风或换机后按 MT-02/MT-06 验收。 |
| 中文/英文/混说转写质量（CER/WER、关键事实） | **BLOCKED** | 同上：需要真实会议录音与人工参考文本；模型本身已在 MT-00 用探针验证过 RTF/内存/语言行为。 |
| 真实桌面交互（agent-desktop） | **NOT_RUN** | 需要打开当次构建的客户端：会议页、悬浮控件、跨页暂停/恢复、窄窗口、内嵌浏览器遮挡、退出弹窗。 |
| 打包与升级回归（干净安装 / 0.1.40 升级 / 模型未下载） | **NOT_RUN** | 需要产出安装包并在干净环境安装；本轮未做 release 打包。 |
| 60 分钟录音 + 120 分钟导入的压力与并发 | **NOT_RUN** | 依赖上面的真机麦克风。 |
| 播放/录音互斥、退出保护、更新拒绝的端到端 | **NOT_RUN** | 代码与单测已覆盖可测部分；端到端需要真桌面。 |

已用自动化验证的部分：`cargo test --locked --workspace` 25 套件 698 通过；`host_contract` 30 通过；
`npm --prefix frontend test` 69 文件 565 通过；`tsc -b` 与 `vite build` 通过。

## 9. 交付前自检

- [x] `git status` 干净（仅 `.openidea/` 未跟踪），commit 都在 `feat/meetings`，没有推 `main`
- [x] `cargo test --locked --workspace` 全绿，`host_contract` 精确数组已同步
- [x] 新增文件单独 `rustfmt --edition 2024`，没有全仓 fmt 噪声
- [x] `df -h /c` 剩余 18 GB，`df -h /d` 剩余 36 GB
- [ ] 未验证项（无麦克风实机、目标客户端联调）在交付说明里明确标 BLOCKED，不写成 PASS
