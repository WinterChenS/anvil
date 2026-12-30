# 主动跟进普通样式 + 声明式 HTTP/OpenAPI 连接器 + 最终验收

日期：2026-12-30  
分支：`integration/pi-superbot-candidate`  
提交：`55d37ae`（HTTP-CONNECTOR-01）、`26a9279`（FOLLOWUP-STYLE-01）

## 1. 主动跟进消息与普通助手回复一致（FOLLOWUP-STYLE-01）

- 用户反馈：主动跟进不应有单独的黄色卡片/「主动跟进」徽标样式，应与普通回复一样。
- `SuperbotPage.tsx` 将 `role === 'followup'` 并入普通 assistant 渲染：`.sb-message-assistant` / `.sb-bubble-assistant`，共享气泡、时间戳、附件/审批、reactions、消息菜单与右键菜单；`data-role="followup"` 与 testid 保留，仅 sr-only 无障碍标签保留“主动跟进”，界面不再显示黄色卡片和 badge。
- `superbot.css` 删除 `.sb-bubble-followup` / `.sb-followup-badge` / `.sb-message-followup` 特殊样式；更新 `superbot.test.tsx` / `messageMenus.test.tsx` 断言。
- 真实桌面隔离验收（`followupvis` 流程，种子 followup 消息）：渲染为普通 assistant 气泡，无黄色卡片、无「主动跟进」可见标签，消息文字/时间/菜单正常。截图：`docs/evidence/superbot-ui/followup-normal-desktop.png`。证据：`docs/evidence/superbot-ui/followup-normal-style.md`。

## 2. 声明式 HTTP 连接器 + OpenAPI 导入（HTTP-CONNECTOR-01）

- 新增内置 `HTTP` 连接器类型（`crates/anvil-catalog/src/http_connector.rs`、`src-tauri/src/connectors/declarative.rs`）：
  - 配置：`baseUrl`、`authType`（none/bearer/header/basic）、secret `token`/`headerValue`、`username`/`headerName`、`probePath`、`tools`（JSON 数组，≤16KiB、≤20 个工具）。
  - 每个工具：`name/description/method/path/query/headers/body/readOnly/responsePath`；支持 `{param}` 模板（path/query 编码、body 保留类型）、host 注入认证、JSON/文本响应、responsePath 点/索引提取。
  - 动态工具进入 `connectors_overview`、`list_for_agent`、`connector.call`、Superbot `read_connector/write_connector`、`app.read/app.write`；`readOnly=true` 为 Read，false/未知为 SensitiveWrite（Superbot 审批卡）。
  - 安全：只允许 http/https、baseUrl 禁止 userinfo/query/fragment、相对路径禁止 `//`/`..`/scheme、结果 URL 必须同 origin、禁用重定向（3xx 报错）、20s 超时、256KiB 请求/响应上限、header/query 长度限制；token/headerValue/Basic 值不进 overview/日志/错误/返回内容/审计。
  - OpenAPI 3 子集导入：`connector.import_openapi`（Write）支持 JSON object/string ≤512KiB，生成 tools（operationId 清洗/去重、path/query 参数、一层 JSON body 模板、readOnly 分类、x-anvil-response-path、bearer/basic/apiKey header 认证映射）；最多 30 操作。
  - **现有 Notion 连接器的 HTTP 复制**：`connector.presets` 提供 `notion-http` 模板（`docs/evidence/http-connector/notion-http-preset.json`），包含 `notion_search`/`notion_read_page`/`notion_create_page` 三个声明式工具；本地 loopback mock Notion API 测试验证 probe + 三工具请求方法/path/Bearer/Notion-Version/body 与返回提取，原静态 `NOTION` 连接器未改动。
  - 前端 connectors 页面支持 HTTP 类型表单与 `tools` textarea、认证字段中英文文案；普通 Agent bridge/CLI 文档支持 `connector.import_openapi`/`connector.presets`；`anvil-connector.mjs` 仍可用于 list/call。
  - 详细设计/限制见 `docs/evidence/http-connector/http-connectors.md`。限制：纯声明式 HTTP，不支持任意 Python/脚本、OAuth2 流、multipart/文件上传、WebSocket/SSE；OpenAPI 仅 JSON 子集、无 `$ref`/YAML；未做私网/域名白名单级 SSRF 隔离（仅限制在配置的 http(s) origin 内，loopback 供本地测试）；无专门 OpenAPI 导入 UI 对话框（由 Agent/CLI/app actions 调用）。

## 3. 验证与最终 DMG

- Rust workspace：**1899 passed / 0 failed / 56 ignored**（`/tmp/final9-rust.log`）。
- Frontend：**154 files / 1507 tests passed**；`npm --prefix frontend run build` exit 0；`node scripts/browser-runtime-check.mjs` exit 0；`git diff --check` clean。
- 最新 DMG：`/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`（98.36 MiB）
  - SHA-256：`0b70f3eadf63c158153194057bc1e43518340136828ba2b0466bf9468a3c3062`
  - `hdiutil verify` VALID；`codesign --verify --deep --strict` 通过（ad-hoc 未公证）；bundle id `app.anvil.desktop`，version 0.1.53，`CFBundleIconFile=icon.icns`；前端资产 `SuperbotPage-Bzt9NAHr.js`/`main-CfRwjHDm.js` 已含新样式；bundled Pi 1.11.0 / Node v24.16.0。
- 集成代码 HEAD `26a9279`（docs 随后提交）；`main/origin` 仍停在 `bf885e9`，未推送/合并 GitHub main。
