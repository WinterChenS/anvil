# 会议功能交接（2026-12-12）

分支 `feat/meetings`，HEAD 见 `git log -1`。验收结论与证据在
`docs/evidence/mt-acceptance-2026-12-12.md`，界面/性能证据在
`docs/evidence/meetily-parity-report.html`。

## 一、现在是什么状态

| 能力 | 状态 | 说明 |
|---|---|---|
| 录制（麦克风 / 双路） | 可用 | cpal；Windows 用 WASAPI loopback 抓系统声音；无默认设备时退回第一个可用设备并写日志 |
| 实时滚动转写 | 可用 | Silero VAD（500 ms redemption）→ 每句一次解码；读音频与解码分两条线程；参数与参考实现一致（beam 2 / temp 0.2 / no_timestamps） |
| 终稿转写 | 可用 | VAD 切段 → 每段均分 ≤12 s → 逐段解码；实测 28.5 s 中文脚本 98.9% 字符相似度 |
| 简繁一致性 | 可用 | 提示词只作引导，解码后用 `zhconv` 按系统脚本做确定性转换；繁体系统给繁体提示词 |
| 纪要 | 链路可用 | 宿主机 supervisor 认领 `summary.<id>`，按**已保存的 Agent** 开会话；产物 HTML + `<title>` 回收标题 |
| 导出录音 | 可用 | 保存对话框 + 逐字节复制 `audio.wav`；实测 sha256 与源文件一致 |
| 删除（行 / 框选 / 批量） | 可用 | 文本移除 + 音频原位静音，时间轴不变；「多选」勾选多行后一次确认、一次命令；实时删除先记区间，落地后应用 |
| 悬浮窗 | 可用 | 卡片 288×100 ⇄ 方形 116×116，右键菜单，双击回主窗；**无吸附** |
| 安装包 | 可用（未签名） | NSIS，含两个模型 + onnxruntime.dll + MinGW DLL，图标为主图标 |

## 二、这一轮修掉的根因（别再踩回去）

1. **实时攒批**：曾把句子攒到 8 秒解码，文字成团出现。参考实现是"每段一解"，已照做；
   攒批只在机器跟不上时才启用，而现在的实现里没有这个开关，先保持和参考一致。
2. **读音频与解码同线程**：一次解码会停读同样长的时间。已拆成 reader + decoder（channel，顺序回填）。
3. **线程数**：曾是 `(cores-1).clamp(1,4)`；参考实现是 `min(cores, 8)`。本机 4 核解码 5.4 s → 3.7 s。
4. **整段丢给 whisper**：会触发 "single timestamp ending - skip entire chunk"，整块被丢。
   现在逐段解码，且 `no_timestamps(true)`。
5. **纪要 runtime "" 失败**：把默认 Agent 的 runtime+model 传给 `open_for_task`，该字段可能为空。
   现在走 `session.open_for_agent`（与定时任务同一条路径），pair 只作兜底。
6. **"交给 Agent" 复用旧会话**：ChatPage 收到 handoff 标志时先 `live.startNew()`。
7. **转写区上下跳**：状态提示曾是三行网格的第四个孩子，把正文行压成 `auto`。
   标题与提示放进同一个 `.mtg-stage-top`，正文自动跟随最新一行（用户上翻则不打扰）。
8. **方按钮**：来自未更新的 `release/frontend/dist`（旧前端产物），不是 CSS。
   已把半径钉成 `999px` + `aspect-ratio: 1/1`，并确认部署目录与新构建一致。

## 三、还有哪些没验证（换机器第一件事）

| 项 | 怎么验 |
|---|---|
| 真机麦克风全链路 | 开始录制 30 s → 看实时行是否在句子结束后 1–2 s 出现 → 停止 → 终稿对照原文 |
| 双路（mic + 系统回环） | 同时放一段系统音频 + 对着麦克风说话，两个来源都要出现在转写里 |
| 自动纪要落盘 | 结束并保存 → 选「生成纪要」→ 等 1–2 分钟 → 详情页产物区出现 HTML |
| 导出录音 | 详情页「导出录音」→ 保存 → 与 `items/<id>/audio.wav` 比 sha256 |

失败时先看 `logs/anvil.log`（`%APPDATA%`/安装目录旁的数据目录）：里面有
`live decode started/finished`、每声道 dBFS、`notes: ...` 的成败原因。

## 四、本机环境事实（会变，但先记着）

- 构建必须 `--locked`，目标目录 `D:/anvil-target-meetings`；构建前 `taskkill //IM anvil.exe //F`。
- 直接跑 release 时前端读 `release/frontend/dist`：**改了前端必须重新复制**，否则看到的是旧界面。
- 本机 VB-Cable 端点已丢失（只剩 HDMI 端点），`meetings::devices` 枚举为空 —— 这就是"真机录音链路"目前 BLOCKED 的原因。
- Windows 打包用 `tauri.gnu.conf.json` + `tauri.bundle.conf.json`；签名私钥缺失，末步会报错，包仍可用。

## 五、下一步建议顺序

1. 在装了麦克风的机器上跑一遍第三节的四条，把 `anvil.log` 带回来。
2. 若双路转写仍不对：先看日志里左右声道 dBFS，再导出 WAV 用波形确认是哪一路没进来。
3. 再谈 macOS/Linux（ONNX Runtime 的 dylib/so、系统声音的 BlackHole / PulseAudio monitor）。
