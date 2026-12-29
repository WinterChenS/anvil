# Anvil 会议接入 TinyASR 实施方案

> 基线：`main` @ `bf885e9`。工作树：`/Volumes/work/anvil-wt/tinyasr-meetings`。分支：`feature/tinyasr-meetings`。
> 上游：`https://github.com/dkaraush/tinyasr`，固定提交 `8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0`（源码已 vendor 到 `third_party/tinyasr/`，不把上游 models/ 目录带进仓库）；模型：`TelegramMessenger/TinyASR`。

## 0. 用户已确认的决策

- 接受 **GPL-3.0-or-later**（含 app store 例外），集成时保留 `LICENSE`、`LICENSE-EXCEPTION.md`、第三方声明和源码获取方式。
- 目标平台：**Windows、macOS、Linux** 都要支持。核心实现必须是跨平台 Rust；本机 macOS 真机验收，Windows/Linux 在当前主机无法真机验收的项如实记为 `NOT_RUN`，不伪造通过。
- 默认语言包：**按用户操作系统语言环境自动选择**（覆盖 TinyASR 全部 38 个语言包；未知语言回退英文包）。
- 默认模型：**实时滚动转写 + 终稿转写都使用 TinyASR**。现有 Whisper 模型保留为已安装用户的兼容回退 / 手动选择，不删除旧数据。
- 精度门槛：**由用户自己测试**；本迭代不设自动质量门禁，先交付可测的默认链路和探针数据。

## 1. 架构摘要

```
录音/导入 -> audio.wav (16 kHz PCM16 mono/stereo)
                  |-- 实时: live.rs 读 audio.wav.partial
                  |       TinyASR Session::push -> Partial/Commit/Eou/Replace -> LiveView
                  |-- 终稿: jobs.rs -> tinyasr_engine::transcribe
                          Transcription::push (分块流式) -> Segment[] -> 现有 transcripts 表

ModelCatalog / 设置页
  |- TinyASR 语言包（38 个）: zh.tzf.gz / en-es-it-pt.tzf.gz / ...
  |- 共享资产: silero_vad.onnx.gz / tinylid.bin.gz / tinypar.tpar.gz
  |- 兼容 Whisper 模型（保留）
```

关键约束：

1. TinyASR 运行时只接收**解压后的** `.tzf`、`silero_vad.onnx`、`tinylid.bin`、`tpar`；下载 `.gz` 后在本机校验压缩包 SHA-256、解压、再校验运行时文件并写 manifest。
2. 输入必须是 16 kHz 单声道 f32 `[-1, 1]`；现有录音和导入文件已经是此格式（双声道需按现有 `read_audio` 规则混为单声道）。
3. TinyASR 每次识别**只能指定一个语言 code**：`zh` 包对应 `zh-Hans` / `zh-Hant`，`yue` 单独包。
4. `Partial` 是替换语义；`Commit` 是追加；`Replace` 仅在 `finish` + `tinypar` 时出现。实时预览用事件流，终稿走 `Transcription` 文件 API，不把实时片段直接拼接成终稿。
5. 应用当前版本是 Apache-2.0，集成的二进制分发需要满足 GPLv3；本迭代先加入 TinyASR 许可文本、第三方声明和 README 许可章节说明，最终法务/发布文案由用户复核。

## 2. 模型包与语言映射

### 2.1 文件

在 `src-tauri/src/meetings/` 新增：

- `tinyasr_model.rs`：
  - `pub const PACKS: &[TinyAsrPackSpec]`：38 个 `*.tzf.gz` 语言包。
  - `pub const SHARED_ASSETS: &[TinyAsrAssetSpec]`：`silero_vad.onnx.gz`、`tinylid.bin.gz`、`tinypar.tpar.gz`。
  - 每个 spec 固定：`id`（例如 `tinyasr-zh`）、`file`（例如 `zh.tzf.gz`）、`runtime_file`（例如 `zh.tzf`）、`label`、`compressed_bytes`、`compressed_sha256`、`languages`（该包可识别的语言 code 列表，例如 `["zh-Hans", "zh-Hant"]`）、`locale_primary`（用于 locale 匹配的语言前缀列表，例如 `["zh"]`）。
  - 压缩包 size/SHA-256 直接取 `docs/evidence/tinyasr-hf-model-index.tsv`（HF LFS oid 即压缩文件 SHA-256）。
  - `pub fn pack_spec(id: &str) -> Option<&'static TinyAsrPackSpec>`
  - `pub fn pack_for_locale(locale: &str) -> &'static TinyAsrPackSpec`
  - `pub fn language_for_locale(locale: &str) -> &'static str`
  - `pub fn pack_id_for_locale(locale: &str) -> String`（用于默认模型 id）
  - `pub struct TinyAsrPlan { pub pack_id: &'static str, pub language: &'static str, pub detect: bool }`
  - `pub fn plan_for_setting(setting: &str, locale: &str) -> TinyAsrPlan`：
    - `system`：按 locale 选包和语言；`zh` 依 `language::script_of_locale(locale)` 选 `zh-Hans`/`zh-Hant`。
    - `zh`：`zh` 包 + `zh-Hans`/`zh-Hant`。
    - `en`：英文包（优先 `en-es-it-pt`，若只装了 `en-ru-uk` 可在 engine 解析时允许） + `en`。
    - `auto`：按 locale 选包，`language` 为该 locale 的默认语言，`detect = true`；运行时用 `tinylid` 在该包的语言列表里检测，失败回退默认语言。
    - 未知 locale：回退 `en-es-it-pt` + `en`。
  - 完整 locale -> pack 映射至少覆盖：`zh->zh`; `en/es/it/pt->en-es-it-pt`; `en-ru-uk` 覆盖 `ru/uk`; `fr/de->fr-de`; `ja->ja`; `ko->ko`; `yue->yue`; `vi->vi`; `th/lo->th-lo`; `id/ms->id-ms`; `hi/mr/ur->hi-mr-ur`; `bn->bn`; `ar->ar`; `he->he`; `el->el`; `fa->fa`; `tr/az->tr-az`; `pl/cs/sk->pl-cs-sk`; `ro/sq->ro-sq`; `hu/fi/et->hu-fi-et`; `nl/sv/no/da/is/af->nl-sv-no-da-is-af`; `bg/sr/hr/bs/sl/mk->bg-sr-hr-bs-sl-mk`; 其余 file 按文件名中的语言前缀映射（见 PACKS 表）。未知回退英文。
  - `pub struct TinyAsrStore`：
    - 目录：`<data_root>/models/tinyasr/<pack-id>/<runtime>.tzf` + `manifest.json`；共享资产：`<data_root>/models/tinyasr/shared/<runtime>` + `manifest.json`。
    - 方法：`status(&spec) -> ModelStatus`、`verify(&spec) -> Result<()>`、`resolved(&spec) -> Option<PathBuf>`、`install(&spec, cancel: &AtomicBool, on_progress: impl FnMut(u64,u64)) -> Result<()>`、`delete(&spec) -> Result<()>`。
    - 下载 URL 优先 `https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/<file>`，镜像 `hf-mirror.com`、`hf-mirror.net`；支持 Range 断点续传（复用/抽取 `transcription.rs` 的 `download_into`、`sha256_file`；可把这两个函数改为 `pub(crate)`）。
    - 安装顺序：下载压缩包 `.partial` -> 校验压缩包 size/SHA-256 -> 解压到临时 staging -> 计算并校验运行时文件（记录到 staging `manifest.json`：runtime file、size、sha256）-> 原子重命名/发布。共享资产逐个同样处理；`verify` 校验压缩包常量对应的运行时文件与 manifest，缺任一文件返回 `codes::MODEL_MISSING`，内容不符返回 `codes::MODEL_INVALID`。
    - `status.installed` 仅当语言包运行时文件 + 三个共享资产全部存在且 manifest 匹配；`bytes` = 语言包压缩大小 + 共享资产压缩大小总和；`bytes_on_disk` 汇总已有 `.partial`/已安装文件；`license` = `"GPL-3.0-or-later (tinyasr)"`；新增字段见 §3。
    - `delete` 删除该语言包目录；共享资产不删（可被其他语言包使用，用户显式删模型时保留共享是安全的）。
    - 需要 `flate2`（gzip 解压）依赖；如 Cargo.lock 已有兼容版本优先复用。
- `src-tauri/src/meetings/mod.rs` 增加 `pub mod tinyasr_model; pub mod tinyasr_engine;`。
- `third_party/tinyasr/LICENSE`、`third_party/tinyasr/LICENSE-EXCEPTION.md` 已由协调者放入；新增根目录 `THIRD_PARTY_NOTICES.md`，写明 TinyASR 版本/提交、GPL-3.0-or-later、app store 例外、模型来源 `TelegramMessenger/TinyASR`（weights 同许可证）、Silero VAD MIT、YODAS v3 CC BY 3.0 归因；更新 `README.md` / `README.zh-CN.md` 的 License 章节指向 notices。

### 2.2 模型列表集成

修改 `src-tauri/src/meetings/transcription.rs`：

- `ModelStatus` 增加：`pub engine: String`（`"whisper"` / `"tinyasr"`）、`pub recommended: bool`。现有 Whisper 构造处填 `"whisper"`、`false`（TinyASR 首选包填 `true`）。
- 新增 `pub enum EngineStore { Whisper(ModelStore), TinyAsr(tinyasr_model::TinyAsrPackStore) }`（名字可调整），统一提供 `id/status/verify/install/delete/resolved/engine`；`resolved` 对 TinyASR 返回包运行时 `.tzf` 路径，`verify` 调 TinyASRStore。保留原 `ModelStore` 和现有 Whisper 测试不改语义。
- `MODEL_ID` / `MODEL_FILE` / Whisper 常量保留给旧打包与桌面兼容测试；新增 `pub fn preferred_model_id(locale: &str) -> String` 返回 `tinyasr-<pack>`（例如 `tinyasr-zh`）。

修改 `src-tauri/src/meetings/service.rs`：

- `store_for(id)` 同时识别 Whisper id 与 TinyASR pack id，返回 `EngineStore`。
- `effective_ids()` 的 `preferred` 改为 `preferred_model_id(&language::system_locale())`；已安装的存储选择优先，其次首选默认，再其次任一已安装模型（保留现有 `choose_model` 逻辑）。
- `model_catalog()`：按以下顺序输出 `models`：推荐 TinyASR 包（`recommended=true`）、其他已安装 TinyASR 包、剩余 TinyASR 包、现有 Whisper 模型。`final_model`/`live_model` 由 `choose_model` 计算（默认均为推荐 TinyASR 包；若未安装但 Whisper 已安装则回退已安装 Whisper）。
- `model_status`、`install_model`、`cancel_model_download`、`select_model`、`delete_model` 适配 `EngineStore`；模型下载状态仍复用 `DownloadState`（一次只下载一个模型包；共享资产算在同一任务内）。
- `transcribe()` 冻结任务时：解析 effective final store；如果它是 TinyASR，计算 `TinyAsrPlan`（请求的 `language` 参数若为 `zh`/`en`/`auto` 按 `plan_for_setting` 覆盖存储设置；`system` 用系统 locale）；`transcript_jobs.language` 继续写现有 app 级值（`zh`/`en`/`auto` 或 locale 映射出的基础语言），JobContext 额外携带 TinyASR 的 `pack_id`/`TinyAsrPlan`/store。
- `start()` 实时预览：按 effective live store 校验；TinyASR 则计算 live plan（默认 system/locale；`auto` 实时先按 locale 默认语言启动，避免等待 30s LID；终稿仍可 LID），传新的 `LiveSpec` 给 `live::Pass::start`。
- `queue_when_ready()` 保持“已安装即自动排队”，对 TinyASR 默认模型同样生效。

修改 `src-tauri/src/meetings/jobs.rs`：

- `JobContext.models` 改为 `EngineStore`；新增 TinyASR plan/pack 信息（或用 `models.resolve_tinyasr()` 获取）。
- `execute`：`models.verify()` 后按 engine 分派：Whisper 走原 `transcription::transcribe_with_model`，TinyASR 走 `tinyasr_engine::transcribe_tinyasr`；进度事件、取消、失败码、旧稿保护保持原契约。

## 3. 引擎实现（`tinyasr_engine.rs`）

依赖（`src-tauri/Cargo.toml`）：

```toml
tinyasr = { path = "../third_party/tinyasr" }
flate2 = "1"
```

不要启用 `c-api` feature（Rust 原生调用即可）；上游 release profile 的 `panic = "abort"` 不影响本仓库 profile。上游仓库包含约 1.3 GB 的 `models/` 且 Cargo git 依赖会拉取全部 blob；因此使用 `third_party/tinyasr/` 源码快照作为 path 依赖，不把模型带进 git。Cargo.lock 会记录本 crate，提交 lock。

### 3.1 终稿转写

`pub fn transcribe_tinyasr(store: &TinyAsrPackStore, spec: &'static TinyAsrPackSpec, plan: &TinyAsrPlan, audio: &Path, cancel: Arc<AtomicBool>, on_progress: impl FnMut(i32) + Send + 'static) -> Result<(Vec<Segment>, i64)>`

- 从 WAV 读取头部，按块读 16 kHz mono f32（约 1 秒/块），不要整文件读入；复用/抽取 `transcription.rs` 的 WAV 解析与混音规则（单/双声道 PCM16 + 支持冻结头长度按实际字节）。
- 加载 `Models::load_file(store.pack_tzf(spec), store.shared_vad())`；`set_para_file(Some(tinypar))`；`set_threads(inference_threads() as usize)`。共享资产缺失/损坏返回 `codes::MODEL_MISSING` / `MODEL_INVALID`。
- 语言：若 `plan.detect`，用 `tinyasr::lid::Model::from_file(tinylid)` + `set_vad(&vad_bytes)`，收集前 30 秒音频后调用 `detect(&pcm, &models.langs())`；成功用返回 code，失败用 `plan.language`。否则直接用 `plan.language`。
- 创建 `tinyasr::Transcription::new(&models, &lang, tinyasr::DEFAULT_BEAM)`；循环 push 块；每块之间检查取消并返回 `Error::conflict(codes::CANCELED, ...)`；把 `trans.next()` 产出的 `Vec<Word>` 转成 `Segment`：文字按 `Word.join` 拼接（`join=true` 时前面不加空格），`start_ms = first.start*1000`、`end_ms = last.end*1000`，clamp 到音频总时长；过滤空文本和纯标点；对 `zh`/`zh-Hant` 可继续用现有 `conform_script` 做简繁一致性；最后 `finish()` 后 drain 完剩余段，按 `seg-00001` 重新编号。
- 空音频/无有效语音返回与服务现有语义一致的 `codes::INVALID_AUDIO`（“no speech was recognised in this audio”），不要误发成功空稿。
- 进度：`Transcription::position()/duration()` 映射到 `0..100`，开始调用一次 0，结束 100；取消检查在块间，最坏 1 秒响应。
- 不启用 `tinyasr_set_context`（留作后续增强）；不调用现有 `silero::spans`（TinyASR 内置 VAD）。

### 3.2 实时滚动转写

修改 `src-tauri/src/meetings/live.rs`：

- `LiveView` 增加 `#[serde(default)] pub partial: String`（未确定文本，替换语义）；`Live::default` 默认空串。
- `Live` 增加方法：提交已确定行（追加并按现有 RING 截断，更新 covered_ms）与设置/清空 partial；`partial` 变化不进入 `lines` ring。
- `Pass::start` 参数改为引擎选择枚举，例如：

```rust
pub enum LiveSpec {
    Whisper { model: PathBuf, language: String },
    TinyAsr { store: TinyAsrStore, spec: &'static TinyAsrPackSpec, plan: TinyAsrPlan },
}
```

- Whisper 分支保持现有 Silero Segmenter + `LiveEngine` 流程不变。
- TinyASR 分支：保留从 `audio.wav.partial` 读增量块（`slice`/`TAIL_MS`/`MAX_READ_MS`/TICK）与 crash mark 原则；在同一个函数栈帧内加载 `Models` + `Session`（避免自引用结构）；逐块 `session.push(&samples)`，处理事件：
  - `Commit(words)`：转成一行/必要时按 EOU 分行，追加到 `LiveView.lines`（时间用 word.start/end 秒 -> ms；不重复拼接）。
  - `Partial { open, tail }`：替换 `LiveView.partial`（拼接 open+tail）。
  - `Eou { .. }`：记录/忽略，不产生重复文本。
  - `Replace(words)`：实时只作为替换预览（可清空 lines 并写入 replace 文本），终稿不受影响。
  - 停止时调用 `session.finish()` 并处理尾事件；不阻塞录音停止超过当前块。
- Lang for live: `plan.detect` 在实时按 plan.language 启动（不做 30s LID）；`finish` 后终稿可 LID。
- 保留 `live.fail(code)` 仅展示稳定错误码；模型缺失/损坏在启动前由 service 的 verify 拦截并日志记录，不拖垮录音。

## 4. 前端

修改 `frontend/src/meetings/client.ts`：

- `ModelStatus` 增加可选 `engine?: string`、`recommended?: boolean`。
- `LiveView` 增加可选 `partial?: string`（默认空串）。

修改 `frontend/src/pages/settings/MeetingSettingsPanel.tsx`：

- 推荐模型（`recommended === true`）优先显示并带“推荐/当前系统语言”提示；保留已安装模型与 Whisper 兼容模型列表；其余语言包可折叠在“其他语言包”区域，避免 38 行默认铺满。
- 文案不再写死 547 MB / Whisper；显示每个模型自己的体积与许可证（TinyASR 显示 GPL-3.0-or-later）。
- 现有 `meeting_model_*` 命令调用签名不变。
- 同步 `frontend/src/i18n/catalogue.ts` 中英文成对 key 与 `CATALOGUE.md`（若测试要求）。

修改 `frontend/src/pages/meetings/RecordPage.tsx` 与 `frontend/src/overlay/Overlay.tsx`（实际路径以仓库为准）：若 `live.partial` 非空，显示为最后一行“正在识别”临时文本，样式与已确定行区分；不写入历史行数组。更新 `frontend/src/pages/meetings/__tests__` 与 settings 测试，覆盖 recommended 模型展示、TinyASR 许可证/体积、partial 替换显示。

## 5. 探针与证据（独立 workspace）

新增 `tools/tinyasr-probe/`（独立 `[workspace]`，不加入主 workspace members，类似 `tools/whisper-probe`）：

- 读取 asc/vad/par/lid 路径 + WAV 路径 + `--lang`/`--detect`；支持 file 与 streaming 两种模式，打印 JSON 结果（segments、事件摘要、耗时、相对实时倍数、RSS 估算可选）。
- 下载 zh、en、shared 到 `/Volumes/work/models/tinyasr/`（仓库外），校验 `docs/evidence/tinyasr-hf-model-index.tsv` 中的 size/SHA-256；用 macOS `say` + `afconvert` 生成 16 kHz mono 中文/英文样本及静音样本（放 `.tmp/`，不入库）。
- 实测并写入 `docs/evidence/tinyasr-probe.md`：工具链/平台、真实模型 hash、最小链路、静音不产出文本、流式 partial/commit 语义、长文件内存不随时长增长（可用重复拼接样本）、耗时/RTF、与现有 Whisper 的定性说明；Windows/Linux 未实测如实写 NOT_RUN。
- 不修改主 workspace 或产品代码；探针的 `Cargo.lock` 提交。

## 6. 分工（给 subagent）

所有实现 subagent 在 `/Volumes/work/anvil-wt/tinyasr-meetings` 工作，禁止 `git commit`、禁止改版本号；只改各自范围文件；若需越界先停下报告。macOS 构建统一设置：

```bash
cd /Volumes/work/anvil-wt/tinyasr-meetings
export CARGO_TARGET_DIR=/Volumes/work/anvil-target-tinyasr
```

- **Task T1（worker）**：依赖、`tinyasr_model.rs`、语言映射、下载/解压/校验/manifest、`ModelStatus`/`EngineStore` 基础与单元测试、license/notices 文件。先跑 `cargo check` 更新 `Cargo.lock`，再跑聚焦测试。不得改 service/jobs/live/frontend。
- **Task T2（worker，等 T1 完成后）**：`tinyasr_engine.rs` 终稿 + `live.rs` 实时分支 + `jobs.rs`/`service.rs` 接线 + 后端测试；完成后跑 `CARGO_TARGET_DIR=... cargo test --locked -p anvil --lib meetings::`。不得改 frontend。
- **Task T3（worker，可与 T1 并行）**：前端 client/settings/live partial/i18n/测试；前端 node_modules 从 `/Volumes/work/projects/my-agent-go/frontend/node_modules` 软链接到 worktree（不提交）后运行 `./node_modules/.bin/tsc -b`、`./node_modules/.bin/vitest run ...`。不得改后端。
- **Task T4（worker，可与 T1 并行）**：`tools/tinyasr-probe` + 下载真实模型 + 生成样本 + 实测 + `docs/evidence/tinyasr-probe.md`。不得改主 workspace 文件（`Cargo.toml`/`Cargo.lock`/产品代码）。
- **协调者（我）**：复核 T1-T4 改动、修冲突/补缺、跑全量相关测试、构建 macOS debug 应用、按 agent-desktop skill 做隔离实例真实桌面验收，记录证据与未覆盖平台。

## 7. 验收清单

- [ ] `cargo test --locked -p anvil --lib meetings::` 通过（macOS 本地，无模型依赖单测 + 可选真实模型测试）。
- [ ] 前端 `tsc -b` + 相关 vitest 通过。
- [ ] 真实 TinyASR 模型（zh 至少）加载成功，16 kHz mono WAV -> 非空中文文本/标点/时间戳；静音不产出文本；长文件分块处理；取消在一个块内生效。
- [ ] 实时 Session 事件机测：`Partial` 替换、`Commit` 追加、`finish` 后不重复；`Replace` 不破坏终稿。
- [ ] 默认模型选择：`zh-CN` 环境默认 `tinyasr-zh`，`en-US` 默认 `tinyasr-en-es-it-pt`；未安装时现有 Whisper 已安装模型可回退；安装 TinyASR 后 realtime/final 均走 TinyASR。
- [ ] 已安装 Whisper 模型的旧数据、删除/重转写/导出流程不回归。
- [ ] GPL 许可文件、第三方声明、README 说明存在。
- [ ] `agent-desktop` 隔离实例：设置页可见推荐 TinyASR 包/语言、模型安装状态；如权限允许则完成一次真实录制/转写或导入转写截图；权限被拒时如实记录 BLOCKED 和 `agent-desktop` 原始输出。
- [ ] 证据落盘 `docs/evidence/tinyasr-integration.md`（含 probe 输出、命令、退出码、截图路径、Windows/Linux NOT_RUN 说明）。
