# HTTP-CONNECTOR-01 — Declarative HTTP connector + OpenAPI import

2026-11-10 · branch `feature/http-connector` · worktree `/Volumes/work/anvil-wt/http-connector`

## Summary

Added a built-in declarative `HTTP` connector kind so an ordinary Agent or
Superbot can create, probe and call REST services without a new build or
arbitrary scripts. The same mechanism also imports an OpenAPI 3 subset and
ships a declarative HTTP copy of the existing static Notion connector
(`notion-http` preset) as a working parity example. The static `MAIL`,
`NOTION` and `DINGTALK_DOC` kinds are unchanged.

- Catalogue/type schema: `crates/anvil-catalog/src/http_connector.rs`,
  `crates/anvil-catalog/src/connector.rs`
- Runtime (probe/call/template/auth): `src-tauri/src/connectors/declarative.rs`
- OpenAPI 3 subset converter: `src-tauri/src/connectors/openapi.rs`
- Dynamic tool views / probe / call / agent list: `src-tauri/src/connectors/mod.rs`
- App actions: `connector.import_openapi` (Write), `connector.presets` (Read);
  `connector.call` risk now follows the declared `readOnly` flag
- Superbot `app.read` / `app.write`, the ordinary Agent bridge
  (`/app/read`, `/app/write`, `/connector/call`) and `anvil-app.mjs` /
  `anvil-connector.mjs` all pick up HTTP tools and the new action automatically
- UI: `textarea` field kind for `tools`, HTTP type/field localization,
  edit form keeps saved tools and masks stored secrets

## HTTP connector config schema

Stored in the existing `connector.config` JSON (same validation/normalize/
redaction pipeline as other kinds):

| Field | Kind | Notes |
|---|---|---|
| `baseUrl` | text, required | absolute `http://` or `https://`; no userinfo, query or fragment; optional path prefix; trailing `/` trimmed |
| `authType` | select | `none` (default when blank) / `bearer` / `header` / `basic` |
| `token` | secret | Bearer token or Basic password; blank on edit keeps the stored value |
| `username` | text | required only for `authType=basic` |
| `headerName` | text | required only for `authType=header`; valid header token, host/framing headers rejected |
| `headerValue` | secret | required only for `authType=header`; blank on edit keeps stored value |
| `probePath` | text | relative path for the probe GET; blank defaults to `/` |
| `tools` | textarea, required | JSON array string, ≤16 KiB, 1..20 tools, unique names |

Each tool object accepts only:
`name` (`^[a-z][a-z0-9_]{0,47}$`), `description` (≤200 chars), `method`
(`GET/POST/PUT/PATCH/DELETE/HEAD`), `path` (relative, starts `/`, no `//`, no
`..`, no scheme/query/fragment, `{param}` placeholders), optional `query`
(string values, placeholders, ≤32 entries), optional `headers` (same bounds,
host/framing/content-type headers rejected), optional `body` (any JSON, not
allowed on GET/HEAD; strings support `{param}` and the whole-string form keeps
the caller's JSON type), `readOnly` (bool, default false = write), optional
`responsePath` (dot/index path, ≤128 chars, e.g. `data.items.0.id`).

Example:

```json
[{
  "name": "list_contacts",
  "description": "列出联系人",
  "method": "GET",
  "path": "/contacts",
  "query": { "limit": "{limit}" },
  "headers": { "X-Title": "{title}" },
  "body": null,
  "readOnly": true,
  "responsePath": "data.items"
}]
```

## Security boundaries implemented

- Only `http://` / `https://` base URLs; `file://` and other schemes rejected.
- Base URL credentials/userinfo, query and fragment rejected; `baseUrl` path
  segments cannot contain `.`/`..`.
- Tool paths are relative to `baseUrl`; caller parameters are substituted into
  paths with RFC 3986 percent-encoding, so a caller cannot inject `/`, `?`, `#`
  or `..` segments or override the host/origin. The composed URL is checked to
  stay under the configured `baseUrl` origin.
- Unknown tool keys, unknown methods, duplicate/oversized names, >20 tools and
  >16 KiB tool JSON are rejected before saving.
- Requests use the existing `ureq` dependency (no new crate) with redirects
  disabled (`redirects(0)`): a 3xx answer is an error and is never followed to
  another host. Connect timeout 10 s, total timeout 20 s, response body bounded
  to 256 KiB, request body bounded to 256 KiB, rendered header/query/path values
  bounded.
- Auth headers are injected by the host and replace any same-named tool header;
  `token` and `headerValue` are stored secrets (blanked in `connectors_overview`
  / `list_for_agent` / `connector.list` / `app.read`, reported only through
  `secretsSet`). Error bodies/messages and returned JSON/text are scrubbed of
  the configured secrets (including the Basic base64 value) before they reach
  the UI, agent, call log, bridge or audit.
- `connector.call` classifies declared HTTP tools by `readOnly`:
  `readOnly=true` → Read (allowed via `app.read` / `read_connector`);
  `readOnly=false` → SensitiveWrite (requires `app.write` + one-shot approval in
  Superbot, `write_connector` in the legacy action path). Unknown HTTP tools
  fail closed as SensitiveWrite. The static kinds keep their existing tool-name
  heuristic.
- Tests use local loopback `TcpListener` fixtures only; no external network,
  real app data, `~/.anvil`, `~/.pi` or credentials are touched.

## OpenAPI 3 subset import

`connector.import_openapi` (Write; args
`{name, document, baseUrl?, authType?, token?, username?, headerName?, headerValue?, probePath?}`):

- `document` is an OpenAPI 3.x JSON object or JSON string, bounded to 512 KiB;
  its `name`/`document`/secret values go through the same `connector_save`
  validation, normalize, store and redacted overview path as `connector.save`.
- `servers[0].url` → `baseUrl` unless `baseUrl` overrides it (required when
  servers is missing, relative or templated). Only `http(s)` URLs accepted.
- `paths` operations `get/post/put/patch/delete/head` → tools (0 operations and
  >30 operations are rejected; deterministic path/method ordering).
  - tool name from `operationId` sanitized/camel-case split to
    `^[a-z][a-z0-9_]{0,47}$`, deduped with `_2`, `_3`, …; fallback
    `method_path_segments`.
  - description from `summary`/`description` (≤200 chars) plus declared
    parameter/body parameter names.
  - required query parameters become `"{param}"` templates; optional query
    parameters with a schema default use that literal default; path `{name}`
    placeholders are preserved (names sanitized if needed).
  - `requestBody.content["application/json"].schema.properties` becomes a JSON
    body template; one nested object level is supported (`parent.child` →
    `{parent_child}`); arrays/objects can be passed as typed caller params.
  - `readOnly=true` for GET/HEAD, false otherwise; `responsePath` only from
    `x-anvil-response-path` (never guessed).
  - `components.securitySchemes` → one default auth method: HTTP bearer
    (`authType=bearer`), HTTP basic (`basic`), or `apiKey` in header
    (`header` + `headerName`); otherwise `none`. Caller overrides win; secrets
    are never read from the document.
- `connector.presets` (Read) lists `notion-http` (see
  `docs/evidence/http-connector/notion-http-preset.json`), which can be saved
  through `connector.save` (overriding `baseUrl` for a local mock and supplying
  `token`).

## Notion HTTP copy (preset parity)

`connectors::notion_http_preset()` mirrors the three static Notion tools using
declarative HTTP:

| Tool | Request | readOnly |
|---|---|---|
| `notion_search` | `POST /v1/search` + `Notion-Version: 2026-03-11`, body `{page_size:10, query:"{query}"}` | true |
| `notion_read_page` | `GET /v1/pages/{page_id}` + `Notion-Version` | true |
| `notion_create_page` | `POST /v1/pages`, body parent/properties title template | false |

The integration test creates the copy from the preset, points `baseUrl` at a
local loopback mock Notion server, probes it, and calls all three tools while
verifying method, path, `Authorization: Bearer …`, `Notion-Version`, JSON body
and returned data. The built-in `NOTION` descriptor and its tools remain
unchanged.

## Tests and validation

Commands run on macOS (worktree `/Volumes/work/anvil-wt/http-connector`):

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-http-connector RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
# exit 0: 1899 passed; 0 failed; 56 ignored
# anvil lib unit tests: 1037 passed; 0 failed; 25 ignored

npm --prefix frontend test -- --run
# 154 files, 1506 tests passed

npm --prefix frontend run build
# vite build succeeded

git diff --check
# clean
```

New/updated tests:

- `crates/anvil-catalog/src/http_connector.rs` (5): base URL rules, tool
  parsing, auth-specific secret rules + saved-secret keep, unknown keys /
  traversal / scheme / GET-body rejection, count/16 KiB bounds.
- `crates/anvil-catalog/src/connector.rs` (1 new + updated): HTTP descriptor
  fields/textarea/public config; tool list meta test accounts for dynamic HTTP.
- `src-tauri/src/connectors/declarative.rs` (3): Base64 vectors, placeholder
  substitution/body type preservation, GET body refusal, Notion preset shape.
- `src-tauri/src/connectors/openapi.rs` (4): paths/params/body/responsePath
  conversion, security scheme mapping/overrides, operationId sanitize/dedupe,
  invalid docs/limits.
- `src-tauri/src/connectors/mod.rs` (3): save/list/agent list/probe/call/toggle/
  delete with dynamic tools, template/query/header/body, responsePath, error
  scrubbing, call log counts; header/basic/none auth, path escape encoding,
  redirect refusal, validation rejections, oversize response + timeout; Notion
  HTTP copy probe/search/read/create against local mock.
- `src-tauri/src/app_actions/tests.rs` (1 + updated): presets and
  `connector.import_openapi` persistence/redaction, dynamic risk classification
  (`create_report` readOnly → Read, `sync` POST → SensitiveWrite), app.read
  denial for write tools, malformed/oversized docs, 20-tool save >4 KiB.
- `src-tauri/src/superbot/agent_loop_tests.rs` (1): `app.read` on
  `connector.import_openapi` denied before dispatch; `app.write` shows one-shot
  approval card, redacts token in preview/snapshot, and dispatches in write mode.
- `src-tauri/src/bridge.rs` (updated): bridge body envelope accepts a large
  import document within the 512 KiB action limit, keeps the 32 KiB bound for
  other actions (except connector.save, bounded to 64 KiB for HTTP tools JSON), and CLI docs mention `connector.import_openapi` /
  `connector.presets`.
- `frontend/src/pages/connectors/__tests__/connectorsLive.test.tsx` (2):
  HTTP type form renders `tools` as a textarea, auth select options and submits
  the HTTP draft; edit form shows saved tools and the stored-token placeholder.

## Limitations / open items

- Declarative HTTP only: no arbitrary scripts/Python, no OAuth2/OIDC flows, no
  non-HTTP protocols, no multipart/file uploads, no WebSocket/SSE.
- OpenAPI support is a deliberate subset: JSON only (no YAML), one body media
  type (`application/json`), one nested body property level, no `$ref`
  resolution, no parameter schemas beyond required/default, no response schema
  conversion, max 30 operations, no automatic pagination.
- Redirects are never followed (3xx is an error); tools that rely on redirects
  need the final URL in `baseUrl`.
- SSRF scope: any `http(s)` host the user explicitly configures is allowed
  (including loopback, needed for local mocks); there is no private-IP/domain
  allowlist or network sandbox beyond the configured origin + declared tools.
- `responsePath` extraction is a simple dot/index path; a missing path is an
  honest structured error, not `null`.
- The UI supports HTTP type fields (including `textarea`) and edit/secret
  masking, but there is no dedicated OpenAPI import button/dialog; agents and
  CLIs use `connector.import_openapi` / `connector.presets` through the app
  action bridge.
- No real external service or real Notion account was called; parity is proven
  against a local loopback mock Notion server. Windows 10 22H2 (primary
  acceptance platform) and Linux were not run in this task; Rust code is
  platform-neutral and uses `ureq`, which is already used by the DingTalk
  channel on those platforms.
- No merge, push, tag, install or release was performed.
