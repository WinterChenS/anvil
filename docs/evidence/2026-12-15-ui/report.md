# 2026-12-15 桌面验收报告（macOS 15.4.1 · Apple Silicon）

被测包：`/private/tmp/AnvilTest2.app` —— 安装版 Anvil.app 0.1.45 的副本，替换了本次构建的 `anvil` 二进制与 `frontend/dist`，并用 `src-tauri/entitlements.plist`（含 `com.apple.security.device.audio-input`）重新 ad-hoc 签名。数据目录使用真实 `~/.anvil`；测试期间对 `models.json` / `settings.json` 的写入已在结束后还原（备份 `/tmp/{models,settings}.json.bak`）。

## 1. 对话顶部样式 + 主题 — PASS

- `01-chat-topbar-light.png`：traffic lights 仍只在侧栏上方；"对话" header 现在从窗口顶边开始，整条 topbar 同色，没有更高的一条底色带。
- `02-chat-topbar-dark.png`：深色主题同样连续。
- 结构：macOS 下 chat header 保持 52px（不再 `52px + inset`），`z-index: 46` 高于固定拖拽条；Linux 仍保留 inset（窗口按钮压在本列上）。
- 蓝线来源：`.page:focus-visible { outline: 2px solid var(--accent) }` —— 正文滚动容器拿到键盘焦点时沿整页画一圈蓝色描边（截图里表现为菜单与对话之间的一条竖线）。已对 `.page-chat` 关闭该描边；浅色/深色截图里均不再出现。

## 2. 本地路径区块 — PASS（右键菜单：单元测试覆盖，物理右键无法合成）

- `03a-path-chip.png`：回答里的 `/Volumes/work/projects/my-agent-go/README.md` 渲染成 chip（显示 `README.md`，title 是全路径）。
- `03-file-preview.png`：点击后右侧预览面板打开并渲染 README（markdown），项目外路径也能预览。
- 右键菜单：`agent-desktop` 的物理右键/`right-click` 在本机 WKWebView 上不产生 `contextmenu` 事件（语义 `right-click` 报 "All chain steps exhausted"），因此没有截到菜单。菜单的四项、点击项调用 `path_open/path_reveal/path_copy`、复制路径与 Escape 关闭由 `frontend/src/pages/chat/__tests__/filePathLink.test.tsx`（9 例）覆盖并通过；宿主侧 `file_actions` 4 例 + `preview::read_any` 3 例通过。

## 3. 附件 hover 预览自动消失 — PASS

- `05-hover-preview.png`：指针停在图片 chip 上，浮层出现在 chip 上方。
- `06-hover-gone.png`：`mouse-move --xy 60,880` 把指针移到侧栏空白处后，浮层消失（同一附件仍在输入框里）。
- `06b-hover-switch-conversation.png`：发送/切换会话后浮层不残留。
- 说明：一次误判为 FAIL 的截图是"又重新 hover 到 chip"之后拍的；按真实移出流程复测通过。

## 4. macOS 麦克风权限 — PASS

- `07-mic-prompt.png`：进入会议录制时出现系统弹窗"AnvilTest2.app 想访问麦克风"，并显示 Info.plist 的用途说明。
- tccd 日志（22:47:47）从修复前的 `Prompting policy for hardened runtime; service: kTCCServiceMicrophone requires entitlement com.apple.security.device.audio-input but it is missing` → `Policy disallows prompt ... denied`，变为 `AUTHREQ_PROMPTING`（弹窗被允许显示）。
- `08-mic-ok.png`：点"允许"后录制页显示"等待会议开始"，不再报"没有录音权限"。

## 5. 退出不崩溃 — PASS

- 通过 AppleScript `quit`（与 ⌘Q/菜单退出同一条 AppKit 路径）退出：进程消失，`~/Library/Logs/DiagnosticReports/anvil-*.ips` 数量 13 → 13（没有新崩溃报告）。
- 移除补丁的同一份源码可以稳定复现 `Abort trap: 6` + `libc++abi: ... mutex lock failed`（见 `docs/tasks/2026-12-15-fix-batch.md` #7 的 A/B 证据）。
- `09-quit-clean.png`：退出后的桌面，无"意外退出"弹窗。

## 6. 模型上限保存（`invalid args draft` 修复 + 上下文/思考/压缩串联）— PASS

- `10-limits-dialog.png`：magpie 的"模型上限"对话框显示每个模型的上下文窗口、最大输出、支持思考与档位、压缩预留/保留近文；`auto/deepseek-v4.1-flash` 读出 1048576 / 384000（来自 `modelOverrides`，标记"已改"）。
- `11-limits-saved.png`：把压缩预留从 16384 改成 16385 后保存，提示"已保存模型上限，下一个请求按新值运行"，没有 `invalid args draft` 报错。
- 落盘验证：`~/.anvil/settings.json` 出现 `compaction.modelOverrides["magpie/auto/deepseek-v4.1-flash"] = { reserveTokens: 16385 }`；`models.json` 的窗口/输出值未变。测试后两个文件已还原。

## 未验证 / 风险

- Windows/Linux 分支的 `path_open/path_reveal/path_copy`、Linux 窗口控件布局只做了 `cfg` 编译，没有真机执行。
- 右键菜单缺少真机截图（见第 2 条的环境限制）；菜单逻辑由单元测试覆盖。
- macOS 权限记录与本副本的签名绑定：安装版是另一个 ad-hoc 签名，首次使用时可能再弹一次。
