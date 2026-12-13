import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { ConnectorOverview, ConnectorRecord } from '../client'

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

function installHost(run: () => Promise<unknown> = async () => view) {
  const internals = {
    invoke: async (command: string) => {
      if (command === 'connectors_overview') return run()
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
