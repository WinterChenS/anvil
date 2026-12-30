# FOLLOWUP-STYLE-01 — 主动跟进按普通助手回复渲染（去除黄色卡片与“主动跟进”徽标）

日期：2026-12-29
工作树：`/Volumes/work/anvil-wt/followup-normal-style`，分支 `feature/followup-normal-style`，base `6488fdc`。
提交：`[FOLLOWUP-STYLE-01] Render proactive follow-ups as ordinary assistant replies`（见最终回复 commit hash）。
仅前端呈现层改动；未改后端持久化/协议（消息 role 仍为 `followup`）、未改主动跟进调度、未新增依赖、未使用真实 app 数据或登录。

## 用户反馈与根因

用户反馈（附截图）：「主动跟进跟普通的回复一样，不要加这种样式，这个安排修改一下吧」。截图里主动跟进显示为黄色/橙色卡片，带闪电图标与「主动跟进」徽标，与普通助手气泡明显不同。

根因（代码）：

- `frontend/src/pages/superbot/SuperbotPage.tsx` 在 `message.role === 'followup'` 分支单独渲染 `.sb-message-followup` / `.sb-bubble-followup` / `.sb-followup-badge`（`<Icon name="zap" />` + `t('superbot.role.followup')`），没有走普通助手分支的 `sb-bubble-wrap` + sr-only 角色标签 + 同一气泡结构。
- `frontend/src/pages/superbot/superbot.css` 为 `.sb-bubble-followup` 设置了 `--warn-soft` 背景与 `--warn` 色边框，`.sb-followup-badge` 用 `--warn` 色显示徽标；`.sb-message-followup` 单独出现在左对齐分组选择器里。

## 实现

### 前端渲染（`frontend/src/pages/superbot/SuperbotPage.tsx`）

- 合并 `assistant` 与 `followup` 两个分支：`if (message.role === 'assistant' || message.role === 'followup')`，共用同一份普通助手回复结构：
  - `<li className="sb-message sb-message-assistant …">`（不再输出 `sb-message-followup`），`data-role={message.role}` 保留 `data-role="followup"` 供时间线语义与测试使用，`data-testid="superbot-message-${id}"` 不变。
  - `sb-bubble-wrap` + `<span className="sb-sr-only sb-role">{t(ROLE_KEYS[message.role])}</span>` + 时间戳（sr-only）+ `<div className="sb-bubble sb-bubble-assistant …">`（不再输出 `sb-bubble-followup`）。
  - 文本仍为 `<p className="sb-message-text selectable">`；气泡内的 `BubbleAttachments`（approvals/pendings）与普通助手共用同一逻辑，若某个 followup 条目确实携带 attachments 也能正常显示（现网 followup 消息不携带）。
  - 删除 `sb-followup-badge` 块（含 `Icon name="zap"`）。
  - `renderMessageReactions`、`renderMessageMore`、右键/悬浮消息菜单 (`messageContextMenuProps`) 与普通助手完全一致。
  - 角色文案 `superbot.role.followup`（「主动跟进」/「Proactive follow-up」）只保留在 `sb-sr-only` 无障碍标签里，界面上不再可见。

### 样式（`frontend/src/pages/superbot/superbot.css`）

- 删除 `.sb-bubble-followup`（`--warn-soft` 背景、`--warn` 边框、`border-radius: 18px`）。
- 删除 `.sb-followup-badge`（`--warn` 色徽标）。
- 从 `.sb-message-assistant, .sb-message-task { justify-content: flex-start; }` 分组中移除 `.sb-message-followup`。
- 普通助手气泡 `.sb-bubble-assistant`（`--surface-2` 背景、18px 圆角、既有进入动画与 reduced-motion 规则）直接作用于 followup；未新增任何选择器或颜色。

### 行为不变范围

- `frontend/src/pages/superbot/timeline.ts` 未改：followup 仍按 host 顺序/时间戳参与时间线排序，「最近助手回复」仍只认 `role === 'assistant'`，approvals 旧式锚定仍指向最后 assistant。
- `MessageMenu.tsx`（`MessageMenuRole` 含 `followup`）、`client.ts`（`SuperbotMessageRole` 含 `followup`）、`SuperbotPage.tsx` 的右键菜单允许角色判断保持原样：followup 继续支持复制/回复/表情回应等相同操作。
- 后端 `followup` 角色持久化、主动跟进触发与调度未改。

## 测试与结果

新增/更新（jsdom；无真实 app/Pi/登录/网络）：

- `frontend/src/pages/superbot/__tests__/superbot.test.tsx`
  - 时间线四角色用例：followup 行断言 `sb-message-assistant`，角色文案「主动跟进」断言位于 `sb-sr-only`。
  - 新增 `renders a proactive follow-up with the ordinary assistant reply layout and no badge`：断言 `data-role="followup"`、行 class 为 `sb-message-assistant` 且无 `sb-message-followup`、气泡为 `sb-bubble-assistant` 且无 `sb-bubble-followup`/`sb-followup-badge`、角色与时间均为 `sb-sr-only`、气泡内无可见「主动跟进」、气泡 class 与普通助手气泡完全一致、存在 `.sb-message-more`。
  - 英文界面用例：followup 行断言 `sb-message-assistant`，「Proactive follow-up」仅在 `sb-sr-only`，无 `sb-followup-badge`。
  - 聊天式重设计用例：followup 行/气泡改为 `sb-message-assistant` + `sb-bubble-assistant` 断言，断言无旧 followup class、无徽标、无可见「主动跟进」；approval 气泡用例同样改为断言 followup 走普通助手气泡。
  - CSS 源码断言：`.sb-message-followup`、`.sb-bubble-followup`、`.sb-followup-badge` 列入“已移除选择器”；必需选择器列表移除 `.sb-bubble-followup`；圆角断言循环只保留 `.sb-bubble-user` / `.sb-bubble-assistant`。
- `frontend/src/pages/superbot/__tests__/messageMenus.test.tsx`
  - followup 菜单用例扩展：followup 行/气泡为助手样式、无 `sb-followup-badge`，菜单含 6 个表情回应，点击 👍 后 `superbot-message-reactions-f1` 正常出现（与普通助手一致）。

命令与结果（工作树根目录执行）：

```text
npm --prefix frontend test -- --run src/pages/superbot/__tests__/superbot.test.tsx src/pages/superbot/__tests__/messageMenus.test.tsx
# Test Files  2 passed (2) / Tests  47 passed (47)

npm --prefix frontend test -- --run
# Test Files  154 passed (154) / Tests  1505 passed (1505)

npm --prefix frontend run build
# tsc -b && vite build：exit 0（仅既有 chunk > 500 kB 提示）

git diff --check
# exit 0，无空白/冲突问题
```

## 限制与后续

- 本机为 macOS 工作树，仅跑了 jsdom 单元测试与前端构建；真实桌面窗口截图与安装包（DMG）取证由协调者按真机流程补充，不在本次改动内。
- 未运行 `cargo` 侧测试：本次未改 Rust 代码，followup 角色持久化/协议未变。
- 实际界面显示需在真实桌面预览确认：主动跟进应只显示与普通助手相同的 `--surface-2` 圆角气泡文本，无黄色/橙色背景或边框、无闪电图标或「主动跟进」徽标。
