# T4 TinyASR 探针对实测证据

- 日期：2026-12-29
- 任务：`docs/superpowers/plans/2026-12-29-tinyasr-meeting-integration.md` Task T4
- 探针：`tools/tinyasr-probe/`（独立 `[workspace]`，`tinyasr` 使用本地 path 依赖 `../../third_party/tinyasr`，未加入主 workspace）
- 本次未修改主 workspace 的 `Cargo.toml` / `Cargo.lock` / `src-tauri` / `frontend` 文件，未 `git commit`。
- 原始 JSON/时间日志/WAV 在 gitignored 的 `.tmp/tinyasr-evidence/`；真实模型在仓库外 `/Volumes/work/models/tinyasr/`。

## 1. 结论摘要

| 项 | 结果 |
|---|---|
| 构建 | `cargo build --locked --manifest-path tools/tinyasr-probe/Cargo.toml --release` 通过（exit 0；仅上游 `tinyasr` 一条 `dead_code: code0` 警告） |
| 中文 file | 13.809 s 样本 -> 1 段，文本非空、简体、带时间戳（`0..13520 ms`），RTF 0.0325（30.7x 实时） |
| 英文 file | 12.519 s 样本 -> 1 段，文本非空、带时间戳，RTF 0.0216（46.3x 实时） |
| 静音 | 8 s 纯静音 -> `segmentCount: 0`、`text: ""` |
| `--detect` | 中文样本判为 `zh-Hans`（0.9664）；英文样本判为 `en`（0.8128）；静音无结果时回退模型首语言并标 `fallback: true` |
| 流式事件 | 中文/英文样本均验证 `Partial` 替换链（`previousText` 逐条衔接）、`Commit` 只追加一次、`finish` 后 `Partial` 清空；英文样本出现 `Eou`；带 `tinypar` 的 26.8 s 英文样本出现 `Replace` |
| 长文件 | 429.257 s 中文样本 -> 22 段，推理 7583.706 ms，RTF 0.0177（56.6x 实时），峰值 RSS 325,943,296 B |
| 内存 | 短样本峰值 RSS 约 198 MB；143 s / 429 s / 858 s 长样本约 311 / 326 / 350 MB；858 s 运行中 `ps` 采样从 ~229 MB 升到 ~322 MB 后基本持平，未观察到随时长线性增长（见 §6.4 的保留说明） |
| macOS 实机 | 通过 |
| Windows / Linux | **NOT_RUN**（当前主机为 macOS arm64） |

## 2. 工具链与平台

| 项 | 值 |
|---|---|
| OS | macOS 15.4.1 (24E263), Darwin 24.4.0 |
| 机器 | Apple M4, Mac16,10, 10 核, 32 GB RAM |
| Rust | rustc 1.95.0 (59807616e 2026-04-14), cargo 1.95.0 |
| 环境变量 | `RUSTUP_HOME=/Users/winterchen/.rustup`, `CARGO_HOME=/Users/winterchen/.cargo`, `CARGO_TARGET_DIR=/Volumes/work/anvil-target-tinyasr-probe` |
| 构建配置 | release profile |
| tinyasr | vendored `third_party/tinyasr`（crate 0.1.0，edition 2024，Cargo.toml 为 path 依赖；`tinyasr::version() == 10`） |
| 探针 | `tinyasr-probe` 0.1.0，依赖 `tinyasr`（path）、`serde_json`、Unix `libc`、Windows `windows-sys`；`Cargo.lock` 已生成在 `tools/tinyasr-probe/Cargo.lock` |

构建命令：

```bash
export RUSTUP_HOME=/Users/winterchen/.rustup
export CARGO_HOME=/Users/winterchen/.cargo
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_TARGET_DIR=/Volumes/work/anvil-target-tinyasr-probe
cd /Volumes/work/anvil-wt/tinyasr-meetings
cargo build --locked --manifest-path tools/tinyasr-probe/Cargo.toml --release
# exit 0; 目标二进制 /Volumes/work/anvil-target-tinyasr-probe/release/tinyasr-probe (1,576,944 B)
```

实现说明：

- file 模式用 `tinyasr::Transcription`：WAV data chunk 按 `--chunk-ms`（默认 1000 ms）分块读入，逐块 `push` 并 `next()` 取出 piece，过滤空白/纯标点，按 `join` 标志拼接并 clamp 到音频总时长；`tinypar` 通过 `Models::set_para_file` 加载。
- stream 模式用 `tinyasr::Session`：按 `--chunk-ms` 分块 `push`，`finish()` 收尾；记录每个事件与 `atMs`（该事件返回时已喂入的音频时长），汇总 `Partial`/`Commit`/`Eou`/`Replace`。
- `--detect` 先读前 30 s 进内存，用 `tinylid::Model::from_file` + `set_vad` + `detect(&pcm, &models.langs())`；`--lang` 作为固定语言或检测失败时的回退语言，都未提供时回退模型第一个语言。
- WAV 解析只接受 16 kHz 单声道 PCM16（含 `WAVE_FORMAT_EXTENSIBLE` PCM），不做重采样；48 kHz 样本实测报错退出：`tinyasr-probe: expected 16000 Hz WAV, got 48000 Hz`（exit 1）。

## 3. 模型下载、压缩包校验与运行时文件

下载目录：`/Volumes/work/models/tinyasr/`（仓库外）。下载命令（选择 `zh`、`en-es-it-pt` 与全部共享资产）：

```bash
mkdir -p /Volumes/work/models/tinyasr
cd /Volumes/work/models/tinyasr
for f in zh.tzf.gz en-es-it-pt.tzf.gz silero_vad.onnx.gz tinylid.bin.gz tinypar.tpar.gz; do
  curl -fL --retry 3 --retry-delay 2 --max-time 300 -o "$f" \
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/$f"
done
```

按 `docs/evidence/tinyasr-hf-model-index.tsv` 逐项比对压缩包大小和 SHA-256，全部匹配：

| 压缩包 | 字节数 | SHA-256 | 与 HF index |
|---|---:|---|---|
| `zh.tzf.gz` | 37248428 | `533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59` | 匹配 |
| `en-es-it-pt.tzf.gz` | 32201841 | `7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20` | 匹配 |
| `silero_vad.onnx.gz` | 1936861 | `4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13` | 匹配 |
| `tinylid.bin.gz` | 3877996 | `40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876` | 匹配 |
| `tinypar.tpar.gz` | 714826 | `cc84c450dd4e4fd84932e09f1e4154cced22ce2026a2e949d26ceeca072a4d50` | 匹配 |

解压（`gunzip -k`，保留 `.gz`）：

| 运行时文件 | 字节数 | SHA-256 |
|---|---:|---|
| `zh.tzf` | 49852403 | `77e634e6b16298862169df056b9f279dc9d4fd13f982eccc4f690c86a35e1bdd` |
| `en-es-it-pt.tzf` | 36923569 | `93d31b5893148bc52012611ad0075fd84d1b51eee5b32bac8fca39fa1c8afdf3` |
| `silero_vad.onnx` | 2204103 | `f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31` |
| `tinylid.bin` | 4443098 | `fd4535843d26625a3267b5ca269e145007c62188da718672930bb409653e64bc` |
| `tinypar.tpar` | 809036 | `0a1d94dd4580a67ba3a38946ff66681e2640bf02e411604410a12b6103896ac9` |

## 4. 样本生成

全部在 `.tmp/tinyasr-evidence/`（`git status --ignored` 确认 `.tmp/` 被忽略）：

```bash
EV=/Volumes/work/anvil-wt/tinyasr-meetings/.tmp/tinyasr-evidence
mkdir -p "$EV"

say -v Tingting -o "$EV/zh-sample.aiff" \
  "大家好，欢迎参加今天的项目会议。今天我们主要讨论三个议题：产品进度、测试计划和下周的发布安排。请大家踊跃发言，我们开始吧。"
afconvert -f WAVE -d LEI16@16000 -c 1 "$EV/zh-sample.aiff" "$EV/zh-sample.wav"

say -v Samantha -o "$EV/en-sample.aiff" \
  "Good morning everyone, welcome to today's project meeting. Today we will discuss three topics: product progress, the test plan, and next week's release schedule. Please share your thoughts, and let's get started."
afconvert -f WAVE -d LEI16@16000 -c 1 "$EV/en-sample.aiff" "$EV/en-sample.wav"

# 静音：python wave 写 8 s 零 PCM16（256044 B）
# 长文件：zh-sample 波形（含 0.5 s 静音间隔）重复 30 次 -> zh-long.wav；60 次 -> zh-xlong.wav
# EOU 暂停样本：say + [[slnc 1000]]
# 段落样本：英文 ~445 字符、含 1 s 暂停 -> en-para.wav（触发 tinypar Replace）
```

| 样本 | 时长 | 字节数 | SHA-256 |
|---|---:|---:|---|
| `zh-sample.wav` | 13.809 s | 445970 | `9363f6fd9a55725f1e48a33d91440621b96999fbe8f6134985733e74991bc037` |
| `en-sample.wav` | 12.519 s | 404710 | `70f09d6f692a52d7f008f855868113946f6a5cc55ba05ad0959782b50de4194b` |
| `silence.8s.wav` | 8.000 s | 256044 | `190415015d40eef0cd797e1b59ffe00846b01873050b12d44b3a216de3faa2a9` |
| `zh-long.wav` | 429.257 s (7.15 min) | 13736264 | `2a144a5f30116da04f022f1876cd613b91da87987e97e56e07cf9dc4db7e5cd9` |
| `en-pause.wav` | 7.202 s | 234550 | `09aca23cf5be4cca035eebc265bf011cfc0d20bd30254f6a088deca46d559164` |
| `en-para.wav` | 26.788 s | 861308 | `a9816301ee237776fb79d0eeccd760c8a36ef6c6b0562560f0be05f7dc752597` |

所有 WAV 均用 `file` 确认：`RIFF (little-endian) data, WAVE audio, Microsoft PCM, 16 bit, mono 16000 Hz`。

## 5. 实测命令与结果

统一变量：

```bash
BIN=/Volumes/work/anvil-target-tinyasr-probe/release/tinyasr-probe
M=/Volumes/work/models/tinyasr
EV=/Volumes/work/anvil-wt/tinyasr-meetings/.tmp/tinyasr-evidence
```

### 5.1 file 模式：中文 / 英文 / 静音

```bash
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/zh-sample.wav" --lang zh --mode file > "$EV/zh-file.json"

$BIN --asr "$M/en-es-it-pt.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/en-sample.wav" --lang en --mode file > "$EV/en-file.json"

$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/silence.8s.wav" --lang zh --mode file > "$EV/silence-file.json"
```

中文输出（关键字段）：

```json
{
  "mode": "file",
  "language": { "requested": "zh", "used": "zh", "detect": false, "fallback": false },
  "modelLangs": ["zh-Hans", "zh-Hant"],
  "audio": { "sampleRate": 16000, "channels": 1, "bits": 16, "frames": 220937, "durationMs": 13809 },
  "chunks": 14,
  "segmentCount": 1,
  "segments": [{
    "id": "seg-00001",
    "startMs": 0,
    "endMs": 13520,
    "text": "大家好，欢迎参加今天的项目会议。今天我们主要讨论三个议题：产品进度、测试计划和下周的发布安排，请大家踊跃发言。我们开始吧。",
    "wordCount": 54
  }],
  "timing": {
    "loadMs": 157.93, "detectMs": null, "inferenceMs": 449.158,
    "totalMs": 607.275, "audioMs": 13809, "rtf": 0.0325, "realtimeMultiple": 30.744
  },
  "memory": { "peakRssBytes": 198426624 },
  "threads": 10, "beam": 4, "tinyasrVersion": 10
}
```

英文输出（关键字段）：

```json
{
  "mode": "file",
  "language": { "requested": "en", "used": "en", "detect": false, "fallback": false },
  "audio": { "durationMs": 12519, "frames": 200307 },
  "segmentCount": 1,
  "segments": [{
    "id": "seg-00001", "startMs": 0, "endMs": 12200,
    "text": "Good morning, everyone. Welcome to today's project meeting. Today we will discuss three topics: product progress, the test plan, and next week's release schedule, please share your thoughts, and let's get started.",
    "wordCount": 32
  }],
  "timing": {
    "loadMs": 129.272, "inferenceMs": 270.534, "audioMs": 12519,
    "rtf": 0.0216, "realtimeMultiple": 46.275
  },
  "memory": { "peakRssBytes": 175718400 }
}
```

静音输出：`segmentCount: 0`，`segments: []`，`text: ""`；`inferenceMs: 6.66`，`loadMs: 90.233`，`peakRssBytes: 95223808`（exit 0，无文本）。

### 5.2 `--detect`（tinylid）

```bash
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" --lid "$M/tinylid.bin" \
  --detect --wav "$EV/zh-sample.wav" --mode file > "$EV/zh-file-detect.json"

$BIN --asr "$M/en-es-it-pt.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" --lid "$M/tinylid.bin" \
  --detect --wav "$EV/en-sample.wav" --mode file > "$EV/en-file-detect.json"

$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" --lid "$M/tinylid.bin" \
  --detect --wav "$EV/silence.8s.wav" --mode file > "$EV/silence-detect-file.json"
```

| 输入 | detected | confidence | used | fallback | detectMs | 文本 |
|---|---|---:|---|---|---:|---|
| `zh-sample.wav` | `zh-Hans` | 0.9664 | `zh-Hans` | false | 62.644 | 与固定 `--lang zh` 相同的简体中文段（`seg-00001`，0–13520 ms） |
| `en-sample.wav` | `en` | 0.8128 | `en` | false | 51.680 | 与固定 `--lang en` 相同的英文段 |
| `silence.8s.wav` | null | null | `zh-Hans`（模型首语言） | true | 26.324 | 0 段 |

### 5.3 stream 模式：Partial / Commit / Eou / Replace

```bash
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/zh-sample.wav" --lang zh --mode stream --chunk-ms 200 > "$EV/zh-stream.json"

$BIN --asr "$M/en-es-it-pt.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/en-sample.wav" --lang en --mode stream --chunk-ms 200 > "$EV/en-stream.json"

$BIN --asr "$M/en-es-it-pt.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/en-pause.wav" --lang en --mode stream --chunk-ms 200 > "$EV/en-pause-stream.json"

$BIN --asr "$M/en-es-it-pt.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/en-para.wav" --lang en --mode stream --chunk-ms 200 > "$EV/en-para-stream.json"
```

| 输入 | events | partial | commit | eou | replace | 推理耗时 | RTF |
|---|---:|---:|---:|---:|---:|---:|---:|
| `zh-sample.wav` (13.809 s) | 38 | 37 | 1 | 0 | 0 | 5358.023 ms | 0.3880 |
| `en-sample.wav` (12.519 s) | 33 | 27 | 3 | 3 | 0 | 2915.581 ms | 0.2329 |
| `en-pause.wav` (7.202 s) | 24 | 17 | 3 | 4 | 0 | 1139.014 ms | 0.1582 |
| `en-para.wav` (26.788 s) | 73 | 62 | 6 | 4 | 1 | 5862.674 ms | 0.2189 |

语义校验（对每个 JSON 用脚本验证，输出保存在 `.tmp/tinyasr-evidence/stream-checks.txt`）：

- **Partial 是替换而非追加**：每个 `partial` 事件带 `previousText` 和 `replacesPrevious: true`，且 `previousText` 严格等于上一条 `partial.text`；四个样本全部 `partial replace chain ok: True`。
- **Commit 只追加、不重复**：`summary.committedText` 严格等于所有 `commit` 事件文本以换行拼接；`commitCount` 与 `commits` 数组长度一致；事件 `atMs` 单调不减；四个样本全部 `committedText equals commit events once: True`。
- **`finish` 后不重复**：所有样本最后一个 `partial` 事件 `text == ""`（清空，不是再次输出已提交文本）。中文样本只有 1 个 `commit`，其文本包含整句且未与之前的 36 条 partial 拼接重复。
- **Eou**：英文样本出现 `Eou { at, p }`，例如 `en-pause` 中 `atS=1.48 p=0.4945`、`atS=1.72 p=0.5825`、`atS=5.16 p=0.9026`、`atS=7.24 p=0.6901`。`zh.tzf` 中未找到 `eou_head.e.0.weight` 张量（`grep -a -c` 为 0；`en-es-it-pt.tzf` 为 1），因此中文包 stream 的 `eouCount` 为 0 是模型本身没有 end-of-turn head，不是探针漏报。
- **Replace**：`en-para.wav` 有 6 个 `commit`、总文本 445 字符，`finish()` 触发 1 个 `Replace`；`summary.replaceText` 非空，`finalText == replaceText`，`replaceCount: 1`。
- Partial 演进示例（中文样本，体现替换）：
  - `atMs=400`：“大家好，”
  - `atMs=800`：“大家好，我是。”
  - `atMs=1400`：“大家好，欢迎收听。”
  - `atMs=3600`：“大家好，欢迎参加今天的项目会议。”
  - `atMs=13600`：“...请大家踊跃发言，我们开始。”
  - `atMs=13809`：`commit` 整句（含“我们开始吧。”），随后一条 `partial` 为空串。

### 5.4 长文件与内存

命令：

```bash
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/zh-long.wav" --lang zh --mode file > "$EV/zh-long-file.json"
```

结果：

| 样本 | 时长 | chunks | segments | loadMs | inferenceMs | RTF | realtimeMultiple | peakRssBytes |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 短中文 | 13.809 s | 14 | 1 | 157.930 | 449.158 | 0.0325 | 30.744 | 198,426,624 (189 MiB) |
| 长中文（30x） | 429.257 s | 430 | 22 | 93.882 | 7583.706 | 0.0177 | 56.603 | 325,943,296 (311 MiB) |
| 长中文无 tinypar（30x） | 429.257 s | 430 | 22 | 88.771 | 7636.999 | 0.0178 | 56.208 | 312,754,176 (298 MiB) |
| 中等中文（10x） | 143.086 s | - | 8 | 88.252 | 2586.799 | 0.0181 | 55.314 | 311,033,856 (297 MiB) |
| 超长中文（60x） | 858.514 s (14.3 min) | - | 43 | 86.557 | 16616.394 | 0.0194 | 51.667 | 350,175,232 (334 MiB) |

- `/usr/bin/time -l` 对 `zh-long.wav` 的结果与探针 `getrusage` 一致：`7.68 real / 38.29 user / 3.91 sys`，`326025216 maximum resident set size`（与 JSON 的 325,943,296 差 82 KB，属于采样时点差异）。
- 超长 858.5 s 运行期间每 0.5 s 用 `ps -o rss=` 采样（MB）：`[3.9, 228.9, 242.3, 253.2, 265.5, 295.0, 299.4, 299.6, 299.6, 312.6, 312.7, 316.9, 321.1, 321.2, 321.2, 321.4, 321.4, 321.5, 321.5, 321.5, 321.5, 321.5, 321.5, 321.6, 321.6, 321.6, 321.6, 325.9, 325.9, 325.9, 325.9, 326.0, 326.0]`。RSS 在运行过程中升到约 322–326 MB 后持平，没有随处理时长线性上升；与 429 s 的 311–326 MB 同一量级。
- 保留说明：短样本（14 s）峰值 189 MiB、长样本（7–14 min）峰值约 298–334 MiB，峰值高于短样本且随运行略有波动（推测为分配器缓存/模型内部临时工作缓冲的峰值差，未深入定位）；本次数据只能说明在 7–14 min 量级上未出现随时长线性增长，**不能证明数小时录音绝对常量内存**。计划验收中的“长文件内存不随时长增长”如需严格结论，应补 1–2 小时样本长时间监控。

## 6. 限制与 NOT_RUN

- **Windows / Linux：NOT_RUN**。探针代码包含 Unix `getrusage` 与 Windows `windows-sys` 分支，但当前只在 macOS arm64 构建与实测。
- **debug profile：NOT_RUN**。本证据的耗时/RTF/内存均来自 release 构建（`CARGO_TARGET_DIR=/Volumes/work/anvil-target-tinyasr-probe`）。
- **与 Whisper 同机对比：NOT_RUN**。仓库已有 `docs/evidence/mt00-whisper-probe.md` 是 Intel N100 / Windows 上 `whisper.cpp` 的结果（`small-q8_0` 中文短样本 RTF≈0.92、峰值约 570 MiB），与本次 Apple M4 / TinyASR release 的机器、模型、线程数均不同，不能作直接数值对比。定性上：TinyASR 包体积更小（zh 运行时 49.9 MB / en 36.9 MB，Whisper q8_0 252 MiB）、加载与短样本推理在 M4 上为百毫秒级、无需 libclang/MinGW 构建链；但本次没有做同一批语料上的准确率对比。
- **WAV 输入**：探针只接受 16 kHz 单声道 PCM16；不支持重采样/混音（产品侧的 `WavReader` 负责该规则，不在 T4 范围）。
- **探针无取消参数**：探针未实现取消标志；取消路径由 `tinyasr_engine`/live 的产品测试覆盖，本 probe 不提供取消证据。
- **`--detect` 与 stream**：检测需要前 30 s；短于 30 s 的 stream 样本会先在内存里读满，再按 `--chunk-ms` 重放喂给 Session，因此 `atMs` 表示探针喂入/返回事件的时间点，不是事件在真实麦克风场景下的墙钟时间。
- **step 粒度**：`--chunk-ms` 默认 1000；流式证据用 200 ms 以观察更多 Partial。RTF 定义为 `inferenceMs / audioMs`（越小越快），`realtimeMultiple = audioMs / inferenceMs`。
- **语言包限制**：`zh.tzf` 的模型语言为 `zh-Hans`/`zh-Hant`，本 probe 直接透传模型输出，不做应用层的简繁脚本转换（`conform_script`）；`zh.tzf` 无 EOU head，`Eou` 事件只在英文等带 `eou_head` 的包出现。
- 未启用 `tinyasr_set_context` / 热词偏置（按计划留作后续增强）。

## 7. 原始产物

`/Volumes/work/anvil-wt/tinyasr-meetings/.tmp/tinyasr-evidence/`（gitignored）包含：

- `zh-file.json`, `en-file.json`, `silence-file.json`, `silence-detect-file.json`
- `zh-file-detect.json`, `en-file-detect.json`
- `zh-stream.json`, `en-stream.json`, `en-pause-stream.json`, `en-para-stream.json`
- `zh-long-file.json`, `zh-long-nopar.json`, `zh-medium-file.json`, `zh-xlong-file.json`, `zh-long-time.txt`
- `stream-checks.txt`, `wav-sha256.txt`
- 样本 WAV 与 AIFF 源文件
