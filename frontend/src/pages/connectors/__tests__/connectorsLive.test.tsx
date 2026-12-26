import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { ConnectorOverview, ConnectorProbeOutcome, ConnectorRecord, ConnectorType } from '../client'

const LONG_NAME = '值班群工作邮箱（华东一区主账号，含共享收件箱）'
const LONG_ERROR = 'SMTP 535 认证失败：应用专用密码已于 2026-11-01 过期，请重新生成'

function record(patch: Partial<ConnectorRecord>): ConnectorRecord {
  return {
    id: 'cn-1',
    kind: 'MAIL',
    kindName: '邮箱',
    name: '工作邮箱',
    enabled: true,
    state: 'connected',
    probedAt: '2026-11-21T10:00:00Z',
    lastError: null,
    config: { email: 'me@corp.com', imapHost: 'imap.corp.com' },
    secretsSet: ['password'],
    capabilities: ['read', 'search', 'send'],
    tools: [{ name: 'mail_list', description: '列出最近邮件', write: false, calls: 5, failures: 0 }],
    calls: 7,
    failures: 1,
    lastCallAt: '2026-11-21T10:30:00Z',
    ...patch,
  }
}

const view: ConnectorOverview = {
  types: [
    {
      id: 'MAIL',
      name: '邮箱',
      description: 'IMAP + SMTP',
      capabilities: ['read'],
      fields: [],
      tools: [{ name: 'mail_list', description: '列出最近邮件', write: false, calls: 5, failures: 0 }],
      count: 1,
    },
  ],
  connectors: [
    record({ id: 'cn-bad', name: LONG_NAME, state: 'failed', lastError: LONG_ERROR, calls: 0 }),
    record({ id: 'cn-off', name: '备用邮箱', state: 'connected', enabled: false, calls: 0, lastCallAt: null }),
  ],
  stats: { total: 2, connected: 0, unverified: 0, failed: 1, calls: 0, failures: 0, tools: 1 },
  activity: [],
  updatedAt: '2026-11-15T00:00:00Z',
}

function installHost(
  run: () => Promise<unknown> = async () => view,
  probe?: ConnectorProbeOutcome,
) {
  const internals = {
    invoke: async (command: string) => {
      if (command === 'connectors_overview') return run()
      if (command === 'connector_probe') return probe ?? { ok: true, message: '连接正常', steps: [] }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

function renderPage(url = '/connectors') {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('live connector cards', () => {
  it('keeps a long account name on one line with its authorization state', async () => {
    installHost()
    renderPage()
    await waitFor(() => expect(screen.getAllByTestId('connector-card')).toHaveLength(2))
    const card = screen.getAllByTestId('connector-card')[0]
    const name = within(card).getByRole('heading', { name: LONG_NAME })
    expect(name).toHaveClass('cx-card-name')
    expect(name).toHaveAttribute('title', LONG_NAME)
    // Name and state share one row, so the badge never lands under the name.
    const row = name.parentElement as HTMLElement
    expect(row).toHaveClass('cx-card-name-row')
    expect(within(row).getByText('校验失败')).toBeInTheDocument()
  })

  it('shows the failure reason next to the action and reads it in full', async () => {
    installHost()
    renderPage()
    await waitFor(() => expect(screen.getAllByTestId('connector-card')).toHaveLength(2))
    const bad = screen.getAllByTestId('connector-card')[0]
    const foot = bad.querySelector('.cx-card-foot') as HTMLElement
    const reason = within(foot).getByTitle(LONG_ERROR)
    expect(reason).toHaveClass('cx-foot-copy')
    expect(reason).toHaveClass('is-warn')
    // The action sits in the same row, to the right of the reason.
    const action = within(foot).getByTestId('connector-action-cn-bad')
    expect(action).toHaveTextContent('校验')
    expect(bad.querySelector('.cx-status')).toHaveTextContent('校验失败')
  })

  it('offers the state-appropriate action: verify a failure, configure a stopped one', async () => {
    installHost()
    renderPage()
    await waitFor(() => expect(screen.getAllByTestId('connector-card')).toHaveLength(2))
    const [bad, off] = screen.getAllByTestId('connector-card')
    expect(within(bad).getByTestId('connector-action-cn-bad')).toHaveTextContent('校验')
    expect(within(off).getByTestId('connector-action-cn-off')).toHaveTextContent('配置')
    expect(within(off).getByText('已停用')).toBeInTheDocument()
  })

  it('says it is still reading while the host has not answered', async () => {
    let finish: (value: unknown) => void = () => undefined
    const pending = new Promise((resolve) => {
      finish = resolve
    })
    installHost(() => pending)
    renderPage()
    expect(await screen.findByText('正在读取…')).toBeInTheDocument()
    finish(view)
    await waitFor(() => expect(screen.getAllByTestId('connector-card')).toHaveLength(2))
  })

  it('refreshes the open detail after toggling so the next press re-enables it', async () => {
    const user = userEvent.setup()
    let enabled = true
    const toggles: Array<{ id?: string; enabled?: boolean }> = []
    const row = () => ({ ...view, connectors: [record({ id: 'cn-toggle', name: '可切换连接器', enabled, state: 'declared', probedAt: null, calls: 0, lastCallAt: null })] })
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        if (command === 'connectors_overview') return row()
        if (command === 'connector_toggle') {
          toggles.push(args as { id?: string; enabled?: boolean })
          enabled = Boolean(args?.enabled)
          return row()
        }
        if (command === 'session_list') return { sessions: [], total: 0 }
        if (command === 'session_projects') return []
        return null
      },
    } as unknown as TauriInternals
    renderPage()
    await waitFor(() => expect(screen.getAllByTestId('connector-card')).toHaveLength(1))
    await user.click(screen.getByTestId('connector-action-cn-toggle'))
    let dialog = await screen.findByTestId('connector-dialog')
    expect(dialog).toHaveTextContent('未校验')
    expect(within(dialog).getByTestId('connector-toggle')).toHaveTextContent('停用')

    await user.click(within(dialog).getByTestId('connector-toggle'))
    await waitFor(() => expect(within(dialog).getByTestId('connector-toggle')).toHaveTextContent('启用'))
    expect(dialog).toHaveTextContent('已停用')
    expect(toggles[0]).toMatchObject({ id: 'cn-toggle', enabled: false })

    await user.click(within(dialog).getByTestId('connector-toggle'))
    await waitFor(() => expect(within(dialog).getByTestId('connector-toggle')).toHaveTextContent('停用'))
    expect(dialog).toHaveTextContent('未校验')
    expect(toggles[1]).toMatchObject({ id: 'cn-toggle', enabled: true })
  })
})

describe('the sample connector page keeps its own layout', () => {
  it('renders the sample cards without the live name/status contract', () => {
    renderPage('/?sample=connectors')
    expect(screen.getByTestId('sample-banner')).toBeInTheDocument()
    const card = screen.getAllByTestId('connector-card')[0]
    const name = card.querySelector('h3') as HTMLElement
    expect(name).not.toHaveClass('cx-card-name')
    expect(name).not.toHaveAttribute('title')
  })

  it('scopes the live card rules so the sample sheet does not change', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/connectors/connectors.css'), 'utf8')
    const live = css.slice(css.indexOf(".cx-page[data-sample='false'] .cx-card-name {"))
    const body = live.slice(0, live.indexOf('}'))
    expect(body).toContain('text-overflow: ellipsis')
    expect(body).toContain('white-space: nowrap')
    // The shared rule stays as it was: the sample page still wraps its names.
    const base = css.slice(css.indexOf('.cx-card-name-row {'))
    expect(base.slice(0, base.indexOf('}'))).toContain('flex-wrap: wrap')
  })
})

describe('live connector localization', () => {
  const docsType: ConnectorType = {
    id: 'DINGTALK_DOC',
    name: '钉钉文档',
    description:
      '让 Agent 只读搜索、读取你的钉钉文档 / 知识库（复用已启用的钉钉机器人渠道凭据，以最近直聊或手动指定的钉钉身份操作）',
    capabilities: ['read', 'search'],
    fields: [
      {
        key: 'operatorId',
        label: '操作人 unionId / staffId（可选）',
        hint: '留空 = 自动使用已启用钉钉机器人渠道最近直聊用户（staffId 会自动换算 unionId）；手动填写优先',
        placeholder: '',
        kind: 'text',
        secret: false,
        required: false,
        options: [],
      },
      {
        key: 'allowWrite',
        label: '允许写入',
        hint: '关闭后只能读',
        placeholder: '',
        kind: 'select',
        secret: false,
        required: false,
        options: [
          { value: 'true', label: '允许' },
          { value: 'false', label: '禁止（只能读）' },
        ],
      },
    ],
    tools: [
      {
        name: 'dingtalk_search_docs',
        description: '按关键词搜索可访问的文档（返回 docKey、标题、知识库与链接）',
        write: false,
        calls: 2,
        failures: 0,
      },
    ],
    count: 1,
  }
  const mailType: ConnectorType = {
    ...docsType,
    id: 'MAIL',
    name: '邮件',
    description: '让 Agent 读取、搜索你的邮箱并代你发信（IMAP 收信 + SMTP 发信）',
    capabilities: ['read', 'search', 'send', 'attachment'],
    fields: [],
    tools: [{ name: 'mail_list', description: '列出最近收到的邮件（发件人、主题、时间、uid）', write: false, calls: 0, failures: 0 }],
  }
  const notionType: ConnectorType = {
    ...docsType,
    id: 'NOTION',
    name: 'Notion',
    description: '让 Agent 搜索、读取、新建你的 Notion 页面（按你的权限访问）',
    capabilities: ['read', 'search', 'write'],
    fields: [],
    tools: [{ name: 'notion_search', description: '搜索可访问的页面与数据库', write: false, calls: 0, failures: 0 }],
  }

  function overview(types: ConnectorType[], connectors: ConnectorRecord[]): ConnectorOverview {
    return {
      types,
      connectors,
      stats: {
        total: connectors.length,
        connected: 0,
        unverified: connectors.length,
        failed: 0,
        calls: 0,
        failures: 0,
        tools: types.length,
      },
      activity: [],
      updatedAt: '2026-11-15T00:00:00Z',
    }
  }

  it('translates type names and descriptions on the empty type strip', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    installHost(async () => overview([mailType, notionType, docsType], []))
    renderPage()
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    const strip = await screen.findByTestId('connector-types')
    expect(within(strip).getByRole('heading', { name: 'Mail' })).toBeInTheDocument()
    expect(within(strip).getByRole('heading', { name: 'Notion' })).toBeInTheDocument()
    expect(within(strip).getByRole('heading', { name: 'DingTalk Docs' })).toBeInTheDocument()
    expect(strip).toHaveTextContent('Let an agent read and search your mailbox')
    expect(strip).toHaveTextContent('Let an agent search and read your DingTalk docs')
    expect(strip.textContent).not.toMatch(/[\u4e00-\u9fff]/)
  })

  it('translates cards, detail fields, tools and probe sentences into English', async () => {
    const user = userEvent.setup()
    window.localStorage.setItem('anvil.language', 'en-US')
    const docs = record({
      id: 'cn-doc',
      kind: 'DINGTALK_DOC',
      kindName: '钉钉文档',
      name: 'Team docs',
      state: 'declared',
      probedAt: null,
      config: {},
      capabilities: ['read', 'search'],
      tools: docsType.tools,
      calls: 0,
      failures: 0,
      lastCallAt: null,
    })
    const probe: ConnectorProbeOutcome = {
      ok: true,
      message: '连接正常',
      steps: [
        'AppKey / AppSecret 有效，已换取 accessToken',
        '以操作人身份访问知识库成功（看到 2 个知识库）',
      ],
    }
    installHost(async () => overview([docsType], [docs]), probe)
    renderPage()
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    await waitFor(() => expect(screen.getAllByTestId('connector-card')).toHaveLength(1))
    const card = screen.getAllByTestId('connector-card')[0]
    expect(card).toHaveTextContent('DingTalk Docs')
    expect(card).not.toHaveTextContent('钉钉文档')
    expect(card.textContent).not.toMatch(/[\u4e00-\u9fff]/)

    await user.click(within(card).getByTestId('connector-action-cn-doc'))
    const dialog = await screen.findByTestId('connector-dialog')
    expect(dialog).toHaveTextContent('DingTalk Docs')
    expect(dialog).toHaveTextContent('Search accessible documents by keyword')
    expect(dialog.textContent).not.toMatch(/[\u4e00-\u9fff]/)

    await user.click(within(dialog).getByTestId('connector-probe'))
    const result = await screen.findByTestId('connector-probe-result')
    expect(result).toHaveTextContent('Connection OK')
    expect(result).toHaveTextContent('AppKey / AppSecret valid; accessToken acquired')
    expect(result).toHaveTextContent('Knowledge bases accessible as the operator (2 found)')
    expect(result.textContent).not.toMatch(/[\u4e00-\u9fff]/)

    await user.click(within(dialog).getByTestId('connector-edit'))
    const form = await screen.findByTestId('connector-dialog')
    expect(within(form).getByText('Operator unionId / staffId (optional)')).toBeInTheDocument()
    expect(
      within(form).getByText(
        'Leave blank to use the latest direct-chat user from an enabled DingTalk bot channel',
        { exact: false },
      ),
    ).toBeInTheDocument()
    const select = within(form).getByTestId('connector-field-allowWrite') as HTMLSelectElement
    expect(within(select).getByRole('option', { name: 'Allow' })).toBeInTheDocument()
    expect(within(select).getByRole('option', { name: 'Block (read only)' })).toBeInTheDocument()
    expect(form.textContent).not.toMatch(/[\u4e00-\u9fff]/)
  })
})
