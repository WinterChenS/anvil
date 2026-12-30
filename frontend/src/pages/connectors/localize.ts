// Front-end localization for connector metadata.
//
// The connector catalogue and probe sentences come from the Rust host in
// Chinese. The host payload stays the fallback for unknown/future values; the
// names, field copy and known probe sentences the UI knows about are rendered
// through the active language catalogue instead.

import type { Language, MessageKey } from '../../i18n/catalogue'
import type { ConnectorField, ConnectorProbeOutcome, ConnectorRecord, ConnectorToolView, ConnectorType } from './client'

export type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

const TYPE_NAME_KEYS: Record<string, MessageKey> = {
  MAIL: 'connectors.type.mailLive',
  NOTION: 'connectors.type.notionLive',
  DINGTALK_DOC: 'connectors.type.dingtalkDoc',
  HTTP: 'connectors.type.httpLive',
}

const TYPE_DESC_KEYS: Record<string, MessageKey> = {
  MAIL: 'connectors.typeDesc.mail',
  NOTION: 'connectors.typeDesc.notion',
  DINGTALK_DOC: 'connectors.typeDesc.dingtalkDoc',
  HTTP: 'connectors.typeDesc.http',
}

const FIELD_KEYS: Record<string, { label: MessageKey; hint?: MessageKey }> = {
  'MAIL.email': { label: 'connectors.field.mail.email.label', hint: 'connectors.field.mail.email.hint' },
  'MAIL.displayName': { label: 'connectors.field.mail.displayName.label', hint: 'connectors.field.mail.displayName.hint' },
  'MAIL.imapHost': { label: 'connectors.field.mail.imapHost.label', hint: 'connectors.field.mail.imapHost.hint' },
  'MAIL.imapPort': { label: 'connectors.field.mail.imapPort.label', hint: 'connectors.field.mail.imapPort.hint' },
  'MAIL.imapSsl': { label: 'connectors.field.mail.imapSsl.label', hint: 'connectors.field.mail.imapSsl.hint' },
  'MAIL.smtpHost': { label: 'connectors.field.mail.smtpHost.label', hint: 'connectors.field.mail.smtpHost.hint' },
  'MAIL.smtpPort': { label: 'connectors.field.mail.smtpPort.label', hint: 'connectors.field.mail.smtpPort.hint' },
  'MAIL.smtpSsl': { label: 'connectors.field.mail.smtpSsl.label', hint: 'connectors.field.mail.smtpSsl.hint' },
  'MAIL.username': { label: 'connectors.field.mail.username.label', hint: 'connectors.field.mail.username.hint' },
  'MAIL.password': { label: 'connectors.field.mail.password.label', hint: 'connectors.field.mail.password.hint' },
  'MAIL.allowSend': { label: 'connectors.field.mail.allowSend.label', hint: 'connectors.field.mail.allowSend.hint' },
  'MAIL.allowedRecipients': {
    label: 'connectors.field.mail.allowedRecipients.label',
    hint: 'connectors.field.mail.allowedRecipients.hint',
  },
  'NOTION.token': { label: 'connectors.field.notion.token.label', hint: 'connectors.field.notion.token.hint' },
  'NOTION.workspaceName': {
    label: 'connectors.field.notion.workspaceName.label',
    hint: 'connectors.field.notion.workspaceName.hint',
  },
  'NOTION.defaultPageId': {
    label: 'connectors.field.notion.defaultPageId.label',
    hint: 'connectors.field.notion.defaultPageId.hint',
  },
  'NOTION.maxBlocksPerPage': {
    label: 'connectors.field.notion.maxBlocksPerPage.label',
    hint: 'connectors.field.notion.maxBlocksPerPage.hint',
  },
  'NOTION.allowWrite': { label: 'connectors.field.notion.allowWrite.label', hint: 'connectors.field.notion.allowWrite.hint' },
  'NOTION.allowedPageIds': {
    label: 'connectors.field.notion.allowedPageIds.label',
    hint: 'connectors.field.notion.allowedPageIds.hint',
  },
  'DINGTALK_DOC.appKey': {
    label: 'connectors.field.dingtalk.appKey.label',
    hint: 'connectors.field.dingtalk.appKey.hint',
  },
  'DINGTALK_DOC.appSecret': {
    label: 'connectors.field.dingtalk.appSecret.label',
    hint: 'connectors.field.dingtalk.appSecret.hint',
  },
  'DINGTALK_DOC.operatorId': {
    label: 'connectors.field.dingtalk.operatorId.label',
    hint: 'connectors.field.dingtalk.operatorId.hint',
  },
  'DINGTALK_DOC.defaultWorkspaceId': {
    label: 'connectors.field.dingtalk.defaultWorkspaceId.label',
    hint: 'connectors.field.dingtalk.defaultWorkspaceId.hint',
  },
  'DINGTALK_DOC.maxBlocks': {
    label: 'connectors.field.dingtalk.maxBlocks.label',
    hint: 'connectors.field.dingtalk.maxBlocks.hint',
  },
  'DINGTALK_DOC.allowWrite': {
    label: 'connectors.field.dingtalk.allowWrite.label',
    hint: 'connectors.field.dingtalk.allowWrite.hint',
  },
  'HTTP.baseUrl': { label: 'connectors.field.http.baseUrl.label', hint: 'connectors.field.http.baseUrl.hint' },
  'HTTP.authType': { label: 'connectors.field.http.authType.label', hint: 'connectors.field.http.authType.hint' },
  'HTTP.token': { label: 'connectors.field.http.token.label', hint: 'connectors.field.http.token.hint' },
  'HTTP.username': { label: 'connectors.field.http.username.label', hint: 'connectors.field.http.username.hint' },
  'HTTP.headerName': { label: 'connectors.field.http.headerName.label', hint: 'connectors.field.http.headerName.hint' },
  'HTTP.headerValue': {
    label: 'connectors.field.http.headerValue.label',
    hint: 'connectors.field.http.headerValue.hint',
  },
  'HTTP.probePath': { label: 'connectors.field.http.probePath.label', hint: 'connectors.field.http.probePath.hint' },
  'HTTP.tools': { label: 'connectors.field.http.tools.label', hint: 'connectors.field.http.tools.hint' },
}

const TOOL_KEYS: Record<string, MessageKey> = {
  mail_list: 'connectors.tool.mailList',
  mail_read: 'connectors.tool.mailRead',
  mail_send: 'connectors.tool.mailSend',
  notion_search: 'connectors.tool.notionSearch',
  notion_read_page: 'connectors.tool.notionReadPage',
  notion_create_page: 'connectors.tool.notionCreatePage',
  dingtalk_search_docs: 'connectors.tool.dingtalkSearchDocs',
  dingtalk_read_doc: 'connectors.tool.dingtalkReadDoc',
  dingtalk_list_workspaces: 'connectors.tool.dingtalkListWorkspaces',
  dingtalk_get_doc_by_url: 'connectors.tool.dingtalkGetDocByUrl',
}

function upper(value: string): string {
  return value.trim().toUpperCase()
}

export function connectorKindLabel(kind: string, fallback: string, t: Translate): string {
  const key = TYPE_NAME_KEYS[upper(kind)]
  return key ? t(key) : fallback || kind
}

export function connectorTypeLabel(type: Pick<ConnectorType, 'id' | 'name'>, t: Translate): string {
  return connectorKindLabel(type.id, type.name, t)
}

export function connectorTypeDescription(
  type: Pick<ConnectorType, 'id' | 'description'>,
  t: Translate,
): string {
  const key = TYPE_DESC_KEYS[upper(type.id)]
  return key ? t(key) : type.description
}

export function connectorFieldLabel(typeId: string, field: ConnectorField, t: Translate): string {
  const entry = FIELD_KEYS[`${upper(typeId)}.${field.key}`]
  return entry ? t(entry.label) : field.label
}

export function connectorFieldHint(typeId: string, field: ConnectorField, t: Translate): string {
  const entry = FIELD_KEYS[`${upper(typeId)}.${field.key}`]
  return entry?.hint ? t(entry.hint) : field.hint
}

export function connectorOptionLabel(
  field: ConnectorField,
  option: { value: string; label: string },
  t: Translate,
): string {
  const key =
    field.key === 'allowSend' || field.key === 'allowWrite'
      ? option.value === 'true'
        ? 'connectors.option.allow'
        : 'connectors.option.denyReadOnly'
      : field.key === 'imapSsl' || field.key === 'smtpSsl'
        ? option.value === 'true'
          ? 'connectors.option.yes'
          : 'connectors.option.no'
        : field.key === 'authType'
          ? option.value === 'none'
            ? 'connectors.option.authNone'
            : option.value === 'bearer'
              ? 'connectors.option.authBearer'
              : option.value === 'header'
                ? 'connectors.option.authHeader'
                : option.value === 'basic'
                  ? 'connectors.option.authBasic'
                  : undefined
          : undefined
  if (!key) return option.label
  return t(key as MessageKey)
}

export function connectorToolDescription(tool: Pick<ConnectorToolView, 'name' | 'description'>, t: Translate): string {
  const key = TOOL_KEYS[tool.name]
  return key ? t(key) : tool.description
}

export function connectorAccountOf(connector: ConnectorRecord, t: Translate): string {
  const config = connector.config
  if (upper(connector.kind) === 'MAIL') {
    return [config.email, config.imapHost].filter(Boolean).join(' · ')
  }
  if (upper(connector.kind) === 'NOTION') {
    return config.workspaceName || 'Notion'
  }
  if (upper(connector.kind) === 'HTTP') {
    return config.baseUrl || connectorKindLabel(connector.kind, connector.kindName, t)
  }
  return config.operatorId
    ? `operator · ${config.operatorId}`
    : connectorKindLabel(connector.kind, connector.kindName, t)
}

// ---------------------------------------------------------------------------
// Probe sentences from the host. Exact fixed copy and the stable templates the
// host builds are translated; a server/error detail we do not know is kept
// verbatim rather than inventing a translation.
// ---------------------------------------------------------------------------

const EXACT_MESSAGES: Record<string, MessageKey> = {
  连接正常: 'connectors.probe.connected',
  服务器没有说明原因: 'connectors.probe.noReason',
  没有错误输出: 'connectors.probe.noStderr',
  'SMTP 认证成功（只握手，没有发信）': 'connectors.probe.mail.smtpOk',
  'AppKey / AppSecret 有效，已换取 accessToken': 'connectors.probe.dingtalk.tokenValid',
  '已把操作人 staffId 换算为 unionId': 'connectors.probe.dingtalk.operatorConverted',
  '一条都搜不到通常是没授权：集成令牌要在页面「…」→「添加连接」里选中': 'connectors.probe.notion.noSearchResults',
  '以操作人身份访问成功，但这个身份没有加入任何知识库（仍可按关键词搜索文档）':
    'connectors.probe.dingtalk.noWorkspaces',
  '缺少 AppKey / AppSecret（可在连接器留空，复用已启用的钉钉机器人渠道凭据）':
    'connectors.probe.dingtalk.missingAppCredentials',
  '缺少 AppKey / AppSecret，无法换算操作人 unionId':
    'connectors.probe.dingtalk.missingAppCredentialsUnion',
  '缺少操作人：请在连接器里填写 unionId / staffId，或启用钉钉机器人渠道并先与机器人单聊一次（会自动取最近直聊用户）':
    'connectors.probe.dingtalk.missingOperator',
  '还没有可用的操作人：请在连接器填写 operatorId，或在已启用的钉钉机器人渠道与机器人单聊一次（会自动取最近直聊用户）':
    'connectors.probe.dingtalk.missingOperatorProbe',
}

const SUFFIX_KEYS: Array<[string, MessageKey]> = [
  [
    '。若操作人填写的是 staffId，需要应用具备通讯录成员信息读权限（qyapi_get_member）才能换算 unionId，也可以直接填写 unionId',
    'connectors.probe.dingtalk.staffIdHint',
  ],
  ['（令牌无效或已撤销）', 'connectors.probe.notion.tokenSuffix'],
  [
    '（页面没有授权给这个连接：在页面右上角「…」→「添加连接」里选中它）',
    'connectors.probe.notion.noAccessSuffix',
  ],
  ['（域名解析失败，检查服务器地址）', 'connectors.probe.http.dns'],
  ['（连不上服务器，检查地址、端口和网络）', 'connectors.probe.http.connect'],
  ['（连接超时）', 'connectors.probe.http.timeout'],
  ['（TLS 握手失败，检查端口是否对应该加密方式）', 'connectors.probe.http.tls'],
  ['（证书校验失败）', 'connectors.probe.http.certificate'],
  ['（账号或密码 / 授权码不正确）', 'connectors.probe.http.credentials'],
  ['（服务器拒绝了这次请求）', 'connectors.probe.http.rejected'],
]

const WHAT_KEYS: Record<string, MessageKey> = {
  读取令牌信息: 'connectors.probe.what.tokenInfo',
  搜索页面: 'connectors.probe.what.searchPages',
  '获取钉钉 accessToken': 'connectors.probe.what.dingtalkAccessToken',
  '获取钉钉 oapi token': 'connectors.probe.what.dingtalkOapiToken',
  钉钉通讯录用户查询: 'connectors.probe.what.dingtalkContactQuery',
  读取页面: 'connectors.probe.what.readPage',
  读取页面正文: 'connectors.probe.what.readPageBody',
  新建页面: 'connectors.probe.what.createPage',
}

function localizePattern(text: string, t: Translate, language: Language): string | null {
  let match = /^IMAP 登录成功，看到 (\d+) 个文件夹$/.exec(text)
  if (match) return t('connectors.probe.mail.imapFolders', { count: match[1] })
  match = /^IMAP 没有返回邮箱列表：(.*)$/.exec(text)
  if (match) return t('connectors.probe.mail.imapListFailed', { detail: localizeProbeText(match[1], t, language) })
  match = /^IMAP：(.*)$/.exec(text)
  if (match) return t('connectors.probe.mail.imapError', { detail: localizeProbeText(match[1], t, language) })
  match = /^SMTP 没有接受认证：(.*)$/.exec(text)
  if (match) return t('connectors.probe.mail.smtpAuthFailed', { detail: localizeProbeText(match[1], t, language) })
  match = /^SMTP：(.*)$/.exec(text)
  if (match) return t('connectors.probe.mail.smtpError', { detail: localizeProbeText(match[1], t, language) })
  match = /^账号：(.+)（(.+) \/ (.+)）$/.exec(text)
  if (match) {
    return t('connectors.probe.mail.account', {
      email: match[1],
      imap: match[2],
      smtp: match[3],
    })
  }
  match = /^令牌有效：(.+) · (个人访问令牌（以本人权限工作）|集成令牌（需要把页面添加给这个连接）)$/.exec(text)
  if (match) {
    const owner =
      match[2] === '个人访问令牌（以本人权限工作）'
        ? t('connectors.probe.notion.ownerPersonal')
        : t('connectors.probe.notion.ownerIntegration')
    return t('connectors.probe.notion.tokenValid', { name: match[1], owner })
  }
  match = /^可访问的页面 \/ 数据库（前 10 条）中拿到 (\d+) 项$/.exec(text)
  if (match) return t('connectors.probe.notion.searchCount', { count: match[1] })
  match = /^以操作人身份访问知识库成功（看到 (\d+) 个知识库）$/.exec(text)
  if (match) return t('connectors.probe.dingtalk.workspaces', { count: match[1] })
  match = /^以操作人身份访问文档失败：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.docAccessFailed', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^钉钉应用凭据无效或 accessToken 已过期：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.invalidCredentials', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match =
    /^钉钉应用或操作人没有访问权限（请确认应用已开通文档\/知识库权限、操作人在应用可见范围内且本人有该文档权限）：(.*)$/.exec(
      text,
    )
  if (match) {
    return t('connectors.probe.dingtalk.permissionDenied', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^文档不存在或已被删除（可能进了回收站）：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.notFound', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^触发钉钉接口限流，请稍后重试：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.rateLimited', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^钉钉拒绝了请求参数（请检查操作人 unionId\/staffId、文档 ID 与关键词）：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.badRequest', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^获取钉钉 oapi token 失败（errcode (\d+)）：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.oapiTokenFailed', {
      code: match[1],
      detail: localizeProbeText(match[2], t, language),
    })
  }
  match = /^钉钉通讯录用户查询失败（errcode (\d+)）：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.contactQueryFailed', {
      code: match[1],
      detail: localizeProbeText(match[2], t, language),
    })
  }
  match = /^钉钉文档接口返回的不是预期 JSON：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.dingtalk.invalidJson', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^(.+) 返回的不是预期 JSON：(.*)$/.exec(text)
  if (match) {
    const what = WHAT_KEYS[match[1]]
    if (what) return t('connectors.probe.invalidJson', { what: t(what), detail: match[2] })
  }
  match = /^写临时请求体失败：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.http.writeBodyFailed', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^无法运行 curl（(.*)）：(.*)$/.exec(text)
  if (match) return t('connectors.probe.http.runCurlFailed', { curl: match[1], detail: match[2] })
  match = /^无法把请求交给 curl：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.http.sendCurlFailed', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^curl 没有返回：(.*)$/.exec(text)
  if (match) {
    return t('connectors.probe.http.curlNoReturn', {
      detail: localizeProbeText(match[1], t, language),
    })
  }
  match = /^HTTP (\d{3})：(.*)$/s.exec(text)
  if (match) {
    return language === 'en-US' ? `HTTP ${match[1]}: ${match[2]}` : `HTTP ${match[1]}：${match[2]}`
  }
  return null
}

export function localizeProbeText(text: string, t: Translate, language: Language): string {
  const exact = EXACT_MESSAGES[text]
  if (exact) return t(exact)
  let localized = text
  for (const [suffix, key] of SUFFIX_KEYS) {
    if (localized.includes(suffix)) localized = localized.replace(suffix, t(key))
  }
  const pattern = localizePattern(localized, t, language)
  return pattern ?? localized
}

export function localizeProbeOutcome(
  probe: ConnectorProbeOutcome,
  t: Translate,
  language: Language,
): ConnectorProbeOutcome {
  return {
    ok: probe.ok,
    message: localizeProbeText(probe.message, t, language),
    steps: probe.steps.map((step) => localizeProbeText(step, t, language)),
  }
}
