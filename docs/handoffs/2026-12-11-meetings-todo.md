# 会议功能待办（2026-12-11）

按用户提出的顺序记录，防止漏项。每项写明"做完的判据"，避免用"看起来能用"结案。

## 一、设置页

- [x] **去掉内部细节说明**
  设置 → 会议 → 转写模型卡片里删掉「下载后按固定的大小和 SHA-256 校验…」和
  「录制过程中用随包提供的 Whisper base…」两行。
  判据：卡片只留模型名、大小、许可、状态和一个按钮。
  代码：`frontend/src/pages/settings/MeetingSettingsPanel.tsx`

## 二、结束保存

- [x] **保存前可填会议名称，留空则由 Agent 命名**
  结束并保存 → 弹窗含名称输入框；留空写入 `未命名` 作为标记，并在交给 Agent 的
  prompt 追加一句「这场会议还没有名字，请根据内容起名，写在第一行 `<title>`」。
  判据：填名字 → 会议标题即刻变成该名字；留空 → 标题为 `未命名`，prompt 带命名要求。
  代码：`RecordPage.tsx`（`UNTITLED`、`saveTitle`、`namedByAgent`）

- [x] **弹窗询问是否生成会议纪要，选是则转写完成后自动交给 Agent**
  标记存在宿主（`summary.<id>`），由**先看到转写的页面**兑现：录制页还开着就由它兑现，
  已经离开就由会议详情页兑现（`keepSummaryPromise`），兑现后清除标记，只发一次。
  转写落地（`activeTranscriptVersion > 0`）后自动 `prepareChat` + `parkHandoff({auto:true})`
  并跳转 `/chat?meetingHandoff=1`，聊天页直接发送该轮（不需要用户按发送）。
  判据：停止录音并选「生成纪要」→ 转写完成后自动进入会话并发出请求。
  代码：`meetings/autoSummary.ts`、`RecordPage.tsx`、`MeetingDetailPage.tsx`、
  `handoff.ts`、`ChatPage.tsx` 的 `onAutoSend`
  实现方式（2026-12-11 改为宿主任务）：`meetings/notes.rs` 的后台巡检每 20 秒扫描
  「有承诺 + 有转写 + 未发送」的会议，用 `notes.<id>=sending:<时间戳>` 认领（超过 10 分钟视为
  死任务重试），自己开一个以会议目录为工作区、标题为「会议纪要 · 标题」的会话并发送该轮。
  因此：退出应用、切页面、休眠都不影响；下次启动继续。成功写 `sent`，失败写 `failed` 并记日志。
  未覆盖：默认 agent 的模型不可用（比如还没配模型）时该轮会失败，日志有记录，页面仍可手动「交给 Agent」。

## 三、纪要产物（HTML + 图片）

- [x] **Skill 要求产出 HTML，且页面内可导出 PNG**
  `src-tauri/src/meetings/skill/anvil-meeting-notes/SKILL.md`：
  - 产物必须是**单个 HTML 文件**，写到 `items/<会议id>/notes/<标题>.html`
  - 第一行（`<head>` 内）必须有 `<title>`，无名字的会议据此命名
  - 页面右上角有「导出 PNG」按钮，用 `foreignObject`→canvas 实现，不引外部依赖
  - 判据：装上 Skill 跑一次真实会议，文件夹里出现该 HTML，浏览器里点按钮能下载 PNG

- [x] **留空名称的会议，由产物里的 `<title>` 自动命名**
  新增 host 命令 `meeting_adopt_title(meetingId)`：标题为 `未命名` 且有 HTML 产物时，
  读取 `<title>` 并 `rename`。
  判据：`未命名` 的会议在产物落盘后标题变成产物里的名字；标题已知时不被覆盖。

- [x] **历史会议里能预览、打开源文件、导出 PNG**（导出 PNG 由产物页内按钮完成）
  会议详情页新增「产物」区：
  - 列出 `items/<id>/notes/` 下的文件（名称、大小、时间）
  - 「预览」在应用内窗口打开（复用 overlay 的第二窗口机制或系统默认浏览器）
  - 「打开源文件」用系统默认程序打开
  - 「导出 PNG」打开带 `?export=1` 的产物，由页面自行导出
  判据：存入一个 HTML 后，三件事都能在历史会议里点到并成功。
  代码：新增 host 命令 `meeting_artifacts(meetingId)` + `MeetingDetailPage.tsx`

## 三乙、悬浮窗（本轮新增要求）

- [x] **去掉吸附**
  不再贴边、不再收成条；由用户自己摆放。
  判据：拖动窗口靠近屏幕边缘时形态不变。
  代码：`src-tauri/src/meetings/overlay.rs`（Edge/Dock/decide 全部删除）

- [x] **可折叠成方形浮窗**
  卡片右上角「缩小」→ 120×164 的方形窗：上方方形区域只显示时间，右上角「放大」还原；
  方形下方是暂停/停止两个按钮。缩放用 12 帧缓动（约 160 ms），保持右上角锚点不动。
  判据：缩小后窗口为 120×164，放大回到 320×108，位置不跳。
  代码：`overlay.rs` 的 `Collapsed`/`size_of`/`reshaped`/`animate`；`Overlay.tsx`

- [x] **双击打开主窗口**
  两种形态都支持双击 → `meeting_overlay_focus`。
  判据：双击后主窗口恢复并置前。

## 四、转写内容与音频的删除

- [x] **悬停某一行可直接删除（二次确认）**
  停止后的转写里，行尾出现「删除」；点击弹确认；确认后该行文本消失。
  判据：删除后刷新页面该行不再出现，`total` 减一。

- [x] **框选文字可删除（二次确认）**
  在行内选中一段文字后出现「删除所选」；确认后仅移除所选文字。

- [x] **删除的同时把音频对应片段静音**
  host 新增 `meeting_delete_span(meetingId, startMs, endMs, ...)`：
  - 在 `audio.wav` 内把该区间写成静音（保持文件长度和总时长不变）
  - 行级删除按 segment 的 `[startMs, endMs)` 处理
  - 文本级删除按选中文字在该 segment 内的时间比例换算区间
  - 判据：删除后回放该处是静音，其他位置不变；用 ffprobe/wav 探针核对长度未变。

- [x] **实时行也能删除，但走"先记录、后处理"**
  录制中删除：文字变成划线灰色，只把时间区间记进 `items/<id>/deletions.json`；
  转写落地后第一次读取时应用（静音音频 + 去掉文字），然后清空记录。
  判据：实时行删除后划线；最终转写里该段消失，音频该段静音。
  代码：`meetings/deletions.rs`、`service.rs` 的 `mark_deletion`/`apply_deletions`、
  `RecordPage.tsx` 的划线状态

## 五、录音时钟

- [x] **头部时钟显示真实时间**
  录制中显示当天时间（`HH:MM:SS`），不再从 `00:00` 起算；时长逻辑不变，
  转写时间戳仍按录音内偏移。
  判据：录制中时钟与系统时间一致；停止后回落到时长显示。
  代码：`RecordPage.tsx` 的 `clockOf()`、`startedAt`

## 六、打包与验收

- [x] **重打 NSIS 安装包并更新证据**（2026-12-12 完成，见 `mt06-package.md`）
  包含：两个 Whisper 模型、`onnxruntime.dll`、上述前端改动。
  判据：`docs/evidence/mt06-package.md` 记录大小与 SHA-256，7z 解出的资产哈希一致。

- [ ] **真机验收**（仍缺：本机音频端点丢失，见 `2026-12-12-meetings-handoff.md`）
  - 协议：停止保存（填名/留空）→ 选生成纪要 → 自动发出 → 产物 HTML → 历史里预览/打开/导出 PNG
  - 删除：行级删除后文本消失且该段静音；框选删除同理
  - 时钟：录制中显示真实时间

## 已知限制（不在本次范围）

- 本机 whisper 约 0.5–1.7× 实时，实时转写会落后并追赶；页面已如实提示。
- 删除只做"静音 + 去文本"，不做音频重排；时间轴不变，既有的转写版本都会受影响。
- 更新包没有签名（机器上无私钥），安装包不能走自动升级。

## 状态更新（2026-12-12）

- 本节 §六 的打包已完成，安装包 `355,722,550 B / sha256 9562db0e…afa3`。
- `2026-12-11` 的「由页面兑现纪要承诺」已改为**宿主 supervisor**（`meetings/notes.rs`），
  与页面是否存活无关；失败原因是 runtime 为空，已按 Agent 开会话修掉。
- 实时转写已改为参考实现的形状（每句一解 + 双线程），本节「已知限制」里
  "实时会落后并追赶" 只在 4 核以下机器成立。
- 当前完整状态与待验证项见 `docs/handoffs/2026-12-12-meetings-handoff.md`。
