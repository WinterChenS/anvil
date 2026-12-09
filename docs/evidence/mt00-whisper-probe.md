# MT-00 Whisper 探针：CPU 转写可行性

- 日期：2026-12-09
- 基线：`feat/meetings` @ `3f30163`（`0.1.40` 之后）
- 机器：Intel N100（4 核 4 线程），Windows，rustc 1.95.0 `x86_64-pc-windows-gnu`
- 探针：`tools/whisper-probe`（独立 workspace，不进主 workspace 的 `cargo test --workspace`）
- 原始数据：`docs/evidence/raw/whisper-probe/*.json`

## 1. 结论

| 项 | 结果 |
|---|---|
| 工具链能否构建 Whisper | **能**，但需要 libclang、MinGW 头路径、advapi32 三处补丁（见 §2） |
| 首版模型选择 | **`ggml-small-q8_0`（252 MiB）**：三段样本文本与 f16 完全一致，RTF 最高、内存最低 |
| 中文简体 | 必须显式指定语言并给简体 `initial_prompt`，否则默认输出繁体 |
| 长音频 | 必须做 VAD 过滤（去静音幻觉）与时间戳 clamp（whisper 会给出超过音频总长的 endMs） |
| 中英混说 | **质量不达会议纪要标准**：长音频里英文会被"汉化"或意译（`deadline`→`队连中`/`死亡線`，`marketing`→`市场的`） |
| 语言自动检测 | 长混说音频上表现最差：繁体、幻觉、额外一次 encode（174.8s 音频多花约 130s） |

**RTF 口径**：音频时长 ÷ 推理耗时。>1 表示快于实时。N100 上 `small-q8_0` 短样本 0.78–0.92，3 分钟长音频 1.12–1.64（encode 成本被摊薄）。

## 2. 构建环境（已固化为 `tools/whisper-probe/build.sh`）

上游 `whisper-rs-sys 0.11.1` 的构建链在 windows-gnu 上有三处断点，全部实测：

1. **bindgen 需要 libclang**。系统没有 LLVM。用 PyPI 的 `libclang` wheel（约 28 MB）即可：
   `python -m pip install --user libclang`，`LIBCLANG_PATH=<site-packages>/clang/native`。
   走 `WHISPER_DONT_GENERATE_BINDINGS=1` 用上游预生成绑定**不可行**：那份绑定在 glibc 下生成，
   含 `_IO_FILE` 等结构体大小断言，Windows 上直接编译失败（`12 - 16` 溢出）。
2. **bindgen 默认按 MSVC 找头文件**，windows-gnu 下报 `stdbool.h not found`。必须：
   `BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="--target=x86_64-w64-mingw32 -isystem <mingw>/x86_64-w64-mingw32/include -isystem <mingw>/lib/gcc/x86_64-w64-mingw32/<ver>/include"`。
   注意路径必须是 Windows 形式（clang 不认 MSYS 的 `/c/...`）。
3. **advapi32 未链接**。whisper.cpp 的 ggml 在 Windows 上读注册表，gnu 下报
   `__imp_RegOpenKeyExA` 未定义。必须用 `cargo:rustc-link-arg=-ladvapi32` 追加到链接命令末尾；
   `rustc-link-lib` 会把库放在 rlib 之前，GNU ld 不回头重扫，仍然缺符号。

**对 MT-03 的影响**：主 workspace 引入 whisper 依赖后，CI 与打包机都要装 libclang 并设置上述变量，
否则整包构建失败。这是必须在派工前解决的交付依赖，不是本机特例。

## 3. 模型对比（中文样本 18.7s，`--language zh` + 简体 prompt）

| 模型 | 大小 | 采样 | 耗时 | RTF | 峰值内存 | 文本 |
|---|---|---|---|---|---|---|
| `small` f16 | 465 MiB | greedy | 31.6s | 0.59 | 782 MiB | 正确 |
| `small-q8_0` | 252 MiB | greedy | **20.3s** | **0.92** | **570 MiB** | 与 f16 完全一致 |
| `small-q5_1` | 181 MiB | greedy | 25.3s | 0.74 | 499 MiB | 与 f16 完全一致 |

q5_1 比 q8_0 慢 25%：q8_0 的 SIMD 反量化路径更成熟。**首版选 q8_0**。

采样策略（q8_0，同一样本）：greedy 20.3s / 0.92 / 570 MiB；beam5 22.3s / 0.84 / 690 MiB。
文本仅标点与英文首字母大小写有差异。**greedy 足够，且省 20% 时间与 120 MiB 内存**。

## 4. 长音频（3 分钟，重复三段样本 + 20s 静音）

| 模式 | 耗时 | RTF | 峰值 | 段数 | 结果 |
|---|---|---|---|---|---|
| 无 VAD | 156.5s | 1.12 | 666 MiB | 26 | 尾部静音持续幻觉，最后一段 `endMs=184400` > 音频 174790ms |
| VAD 分段推理 | 504.5s | 0.35 | 587 MiB | 45 | 幻觉消失，但句子被切碎、英文段被汉化，耗时 3 倍 |
| **VAD 过滤**（整段推理后丢弃静音段） | **106.3s** | **1.64** | 666 MiB | 21 | 丢弃 5 段幻觉，尾部干净，句子完整 |

分段推理慢的原因是每段一次 encode（whisper 固定 30s 窗口成本），N100 上不可接受。
**产品实现应走"整段推理 + VAD 区间过滤 + 时间戳 clamp"**，计划 §4 的"分块舍弃非语音时维护
映射到原音频的时间偏移"按此口径落地。

## 5. 中文简体与语言设置

| 设置 | 输出 |
|---|---|
| `auto`，无 prompt | 繁体：`第一項議題,確認本周的發佈計劃` |
| `zh`，无 prompt | 繁体（f16 实测） |
| `zh` + `以下是普通话的句子，用简体中文书写。` | **简体，内容正确** |

自动检测另有一次 encode 成本：同一 18.7s 样本，`auto` 67.7s vs `zh` 41.2s（f16 beam5）。

长混说音频（174.8s）`auto` 实测：输出繁体、`Sara 職業者會重新重新重新`、`在周三的死亡線下`，
`deadline` 被当作"死亡线"意译。**自动检测不能作为默认策略**。

## 6. 短样本识别质量

| 样本 | 设置 | 结果 |
|---|---|---|
| 中文（议程、负责人、日期） | zh + 简体 prompt | 全对；`十二月十二日下午三点` → `12月12日下午3点`（语义等价） |
| 英文（发布计划、负责人、问题数） | en | 逐字正确 |
| 中英混说（OKR、marketing、Alice、deadline，14s 单段） | zh + 简体 prompt | 术语全部正确，`百分之十五`→`15%` |
| 中英混说（长音频上下文） | zh + 简体 prompt | `marketing`→`市场的`、`deadline`→`队连中`、`Alice`→`Alas` |

**混说在短段可用、长段不可靠**。单语言解码是 whisper 的固有约束，不是参数问题。

## 7. 需要用户拍板的决策

1. **模型**：建议 `small-q8_0`。若要求模型体积更小可退 `q5_1`（慢 25%）；不建议 f16（慢、内存高）。
2. **语言默认值**：计划写的是"自动/中文/英文，默认自动"，但实测自动最差。建议改成默认跟随
   用户显式选择（或系统语言），并在 UI 说明"中英混说建议手动指定语言"。
3. **混说边界**：是否接受"混说段落可能被汉化/意译"，只承诺纯中文、纯英文的质量？
   若要保证混说，需要按 30s 窗口做语言检测并分段重跑，成本约为当前的 2–3 倍。

## 8. 复现

```bash
cd tools/whisper-probe
MINGW_ROOT="<mingw64>" ./build.sh
python make-samples.py D:/anvil-evidence/whisper-probe/audio
D:/anvil-target-whisper/release/whisper-probe.exe \
  --model D:/anvil-models/whisper/ggml-small-q8_0.bin \
  --wav <audio.wav> --language zh \
  --prompt "以下是普通话的句子，用简体中文书写。" \
  --greedy --vad --json <out.json>
```

模型 SHA-256：

| 模型 | SHA-256 |
|---|---|
| `ggml-small.bin` | `1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b` |
| `ggml-small-q8_0.bin` | `49c8fb02b65e6049d5fa6c04f81f53b867b5ec9540406812c643f177317f779f` |
| `ggml-small-q5_1.bin` | `ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb` |
