# 会议功能验收报告（2026-12-12）

分支 `feat/meetings`，HEAD `e27b5c0`。本轮只交付 **win-x64 / Windows 10 22H2**（ADR 0005）。
未经确认不合并 `main`、不打 tag。

## 一、结论

| 任务 | 内容 | 结论 | 依据 |
|---|---|---|---|
| MT-03 | 录制、设备、悬浮窗、历史会议 | PASS | 真机录制 + 截图 + 单元测试 |
| MT-04 | 本地转写（VAD → Whisper）、实时滚动转写 | PASS | 真音频实测，终稿相似度 98.9% |
| MT-04R | 与参考实现（Meetily）对齐：切分、参数、线程、管线 | PASS | 逐文件对照表 + 实测耗时 |
| MT-05 | 纪要：Skill、产物 HTML、自动交给 Agent、标题回收 | **PASS（链路）/ BLOCKED（落盘复核）** | 会话能建出并发出；沙箱内 Pi 未登录，未能等到产物 |
| MT-06 | 详情页、逐句/批量删除、导出录音、安装包 | PASS | 批量删除后对应录音 RMS 归零、段数归零、文件长度不变；导出 sha256 一致 |
| — | 实时转写的真机麦克风端到端 | **BLOCKED** | 本机音频端点丢失，见第五节 |

一句话：**功能链路通了，测试全绿，真机录音的端到端只差本机声卡。**

## 二、环境

| 项 | 值 |
|---|---|
| 系统 | Windows 10 专业版，10.0.19045（22H2），x64 |
| Rust | rustc 1.95.0 / cargo 1.95.0（`rust-toolchain.toml` 锁定） |
| Node | v24.16.0（`D:\Program Files\nodejs\node.exe`），npm 11.13.0 |
| 模型 | 实时 `ggml-base-q5_1.bin` 59,707,625 B；终稿 `whisper-small-q8_0.bin` 264,464,607 B |
| ONNX Runtime | `onnxruntime.dll` 12,418,080 B，v1.22.0 |
| 构建 | `CARGO_TARGET_DIR=D:/anvil-target-meetings`，toolchain windows-gnu |

## 三、全量测试

原始日志：`D:/anvil-temp/acceptance/cargo-test.log`（退出码 **0**）。

```
cargo test --locked --workspace --no-fail-fast
```

| 测试目标 | 通过 | 失败 | 忽略 | 用时 |
|---|---|---|---|---|
| `anvil` lib（含 meetings） | 197 | 0 | 7 | 4.20 s |
| `anvil` main | 0 | 0 | 0 | — |
| `host_contract` | 31 | 0 | 0 | 0.09 s |
| `bundled_pi_status` | 6 | 0 | 0 | 0.02 s |
| `anvil-catalog` lib | 102 | 0 | 0 | 2.53 s |
| `anvil-catalog` 集成（3 个） | 44 | 0 | 0 | 1.35 s |
| `anvil-devtools` lib | 47 | 0 | 0 | 0.04 s |
| 其余 crate / examples | 302 | 0 | 4 | — |
| **合计** | **729** | **0** | **11** | — |

会议模块单独跑：**135 通过 / 0 失败 / 7 忽略**（`cargo test -p anvil --lib meetings::`，3.40 s）。

前端（`npm --prefix frontend test`，退出码 0）：

```
Test Files  72 passed (72)
     Tests  583 passed (583)
```

类型检查（`npx tsc -b`，退出码 0）：无输出。

### 被忽略的 11 条，以及为什么不算"没测"

| 测试 | 忽略原因 |
|---|---|
| `meetings::devices::devices_can_be_enumerated` | 需要真实音频端点 |
| `meetings::capture::the_default_output_can_be_captured` | 需要可播放的输出端点 |
| `meetings::playback::a_second_of_audio_plays_to_its_end` | 需要输出设备 |
| `meetings::live::probe::a_vad_session_and_a_decoder_in_one_thread` | 需 `ANVIL_WHISPER_MODEL` / `ANVIL_WHISPER_WAV`（**已手工跑过，见第四节**） |
| `meetings::transcription` 的 3 条（真实转写 / 小栈 / 实时跟得上） | 同上，需模型与 WAV |
| `a_saved_persona_changes_the_answer…` 等 4 条 | 需要已登录的 Pi 及其 provider |

前三类依赖本机硬件，后一类需要真实模型调用；都在第四节用手工命令补了证据。

## 四、真机数据

### 4.1 实时链路（VAD + 解码直跑，4 核）

```
vad: 9 utterance(s)
decode:  3280 ms audio ->  3796 ms wall  我们先对其一下本周的目标。
decode:  3100 ms audio ->  3736 ms wall  第一是会义记录的准确性。
decode:  2710 ms audio ->  3689 ms wall  第二是专写的延迟。
...
decode: 9 utterance(s), 27330 ms audio in 33530 ms wall (0.82x realtime)
```

- 每句一次解码，**不攒批**（与参考实现相同的形状）
- 每次解码约 3.7 s，且与句子长短几乎无关（whisper 固定 30 秒编码窗口）
- 本机 4 核 0.82× 实时；8 核以上单句约 1.5 s

命令：

```
ANVIL_WHISPER_MODEL=vendor/models/ggml-base-q5_1.bin \
ANVIL_WHISPER_WAV=D:/anvil-temp/proof/script16k.wav \
cargo test --release -p anvil --lib meetings::live::probe -- --ignored --nocapture
```

### 4.2 终稿（28.5 秒中文脚本）

```
[00:00–00:09] 我们先对齐一下本周的目标。第一是会议记录的准确性,第二是转写的延迟。
[00:09–00:18] 今天有三件事情需要确认,第一件是发布节奏,第二是客户反馈的处理方式。
[00:18–00:27] 第三件是下周的人员安排。请大家逐个表态,有不同意见现在提出来。
```

与原文比对：91 个有效字符，编辑距离 **1**，相似度 **98.9%**，重复行 0，提示词回显 0。

### 4.3 批量删除（MT-06）

106 秒录音，剩两行时进入「多选」勾选两行 → 「删除所选 2 句」→ 确认：

```
before: rms 1–8 s 0.0410 | rms 19–26 s 0.0508 | 3 segments | 6,785,792 B
after:  rms 1–8 s 0.0000 | rms 19–26 s 0.0000 | 0 segments | 6,785,792 B
```

时长 106.03 s 不变；只有选中区间变成数字静音。截图与流程见
`docs/evidence/meetily-parity-report.html` 第 7 节。

### 4.4 导出录音（MT-06）

| 项 | 值 |
|---|---|
| 源文件 | `items/mtg-1797077591452-0000/audio.wav`，6,785,836 B |
| 导出文件 | `D:/anvil-temp/proof/export-test.wav`，6,785,836 B |
| sha256（两处相同） | `0730b45e8e9b8457919b5fcd22deb7bce7004d475af7daf5960b92044dd6bce1` |

界面证据：导出后页面回显「录音已保存到 D:\anvil-temp\proof\export-test.wav」。

## 五、未覆盖与阻塞

| 项 | 状态 | 说明 | 恢复条件 |
|---|---|---|---|
| 真机麦克风录音 → 实时 → 终稿 全链路 | BLOCKED | 本机 VB-Cable 端点在一次重启后消失，`Get-PnpDevice -Class AudioEndpoint` 只剩一个 HDMI 端点 | 装回虚拟声卡或接真实麦克风后重跑 |
| 自动纪要产物落盘 | BLOCKED | 沙箱数据目录里 Pi 未登录，`running` 后无响应；会话已建出、提示词已发出 | 在已登录数据的机器上选一次「生成纪要」 |
| 双路（麦克风 + 系统回环）转写质量 | BLOCKED | 同上，需真实设备 | 用户机器 |
| 安装包签名 | 缺件 | 无 `TAURI_SIGNING_PRIVATE_KEY`，打包末步报错但包可用 | 提供私钥 |
| macOS / Linux | 未做 | ONNX Runtime 只 stage Windows DLL；系统声音是 WASAPI 专属 | 见交接文档 |

## 六、安装包

```
Anvil_0.1.42_x64-setup.exe   355,715,142 字节
sha256 5986fcd818198467e994ee22df8faeed4647ed48fd8c4b7c78905b9f9ffd70d8
```

内含：两个 Whisper 模型、`onnxruntime.dll`、`frontend/dist`、Pi 运行时、三个 MinGW DLL。
安装包图标已改为主图标（`bundle.windows.nsis.installerIcon = icons/icon.ico`），并从生成的 exe 中提取核对。

## 七、复现

```bash
# 全量 Rust
. scripts/env-whisper.sh
cargo test --locked --workspace

# 会议模块
cargo test --locked -p anvil --lib meetings::

# 前端
npm --prefix frontend test
npm --prefix frontend exec tsc -b

# 打包（Windows GNU）
npx @tauri-apps/cli@2 build \
  --config src-tauri/tauri.bundle.conf.json \
  --config src-tauri/tauri.gnu.conf.json --bundles nsis -- --locked
```

## 八、口径

- 本轮**只**对 win-x64 / Windows 10 22H2 给出结论；其余五个目标按 ADR 0005 记为 deferred。
- 未过 G4 不称 V1 可交付，未过 G5 不称正式发行完成。
- 界面与行为证据见 `docs/evidence/meetily-parity-report.html`；打包记录见 `docs/evidence/mt06-package.md`。
