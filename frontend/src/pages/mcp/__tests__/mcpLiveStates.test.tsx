import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'

const runtime = {
  id: 'pi:1',
  runtimeId: 'pi',
  displayName: 'Pi Agent',
  version: '1.5.0',
  installPath: 'C:/bin/pi.cmd',
  installSource: 'path',
  configPath: null,
  status: 'available',
  capabilities: {
    models: 'supported',
    customModels: 'supported',
    skills: 'supported',
    tools: 'supported',
    mcp: 'supported',
    sessions: 'supported',
  },
  health: { checkedAt: '2026-11-21T00:00:00Z', latencyMs: 1, detail: null },
  lastSeen: '2026-11-21T00:00:00Z',
  firstSeen: '2026-11-21T00:00:00Z',
  snapshotState: 'fresh',
  adapterRegistered: true,
}

function server(name: string, state: string) {
  return {
    runtimeId: 'pi',
    name,
    transport: 'stdio',
    command: `npx -y ${name}`,
    args: [],
    url: null,
    envKeys: [],
    headerKeys: [],
    source: `D:/cfg/${name}.json`,
    state,
    probedAt: null,
  }
}

function installHost(options: {
  mcp: ReturnType<typeof server>[]
  probe?: (name: string) => Promise<unknown>
}) {
  const calls: string[] = []
  const snapshot = {
    runtimes: [runtime],
    agents: [],
    models: [],
    skills: [],
    tools: [],
    mcp: options.mcp,
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-11-21T00:00:00Z',
  }
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (command === 'catalog_snapshot' || command === 'catalog_sync_inventory') return snapshot
      if (command === 'catalog_probe_mcp') {
        const name = String(args?.name ?? '')
        return options.probe ? options.probe(name) : { ok: true, tools: ['read_file'], detail: null }
      }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

function renderMcp() {
  return render(
    <MemoryRouter initialEntries={['/mcp']}>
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

describe('mcp live states', () => {
  it('shows the host state in the app vocabulary and filters on it', async () => {
    installHost({
      mcp: [server('filesystem', 'connected'), server('notion', 'needs_auth'), server('legacy', 'declared')],
    })
    renderMcp()
    await waitFor(() => expect(screen.getAllByTestId('mcp-card')).toHaveLength(3))
    const cards = screen.getAllByTestId('mcp-card')
    expect(cards[0]).toHaveTextContent('已连接')
    expect(cards[1]).toHaveTextContent('需授权')
    expect(cards[2]).toHaveTextContent('未连接')
    // Wire states never reach the screen.
    expect(screen.queryByText('needs_auth')).toBeNull()
    expect(screen.queryByText('declared')).toBeNull()
    // The raw value stays on the node for diagnosis.
    expect(cards[1].querySelector('.mcp-status')).toHaveAttribute('data-state', 'needs_auth')

    await userEvent.selectOptions(screen.getByLabelText('状态'), 'needsAuth')
    expect(screen.getAllByTestId('mcp-card')).toHaveLength(1)
    expect(screen.getByTestId('mcp-card')).toHaveTextContent('notion')

    await userEvent.selectOptions(screen.getByLabelText('状态'), 'disconnected')
    expect(screen.getAllByTestId('mcp-card')).toHaveLength(1)
    expect(screen.getByTestId('mcp-card')).toHaveTextContent('legacy')
  })

  it('puts a failed probe beside its action and keeps the buttons in place', async () => {
    const user = userEvent.setup()
    let fail: (detail: string) => void = () => undefined
    installHost({
      mcp: [server('filesystem', 'declared')],
      probe: () =>
        new Promise((resolve) => {
          fail = (detail: string) => resolve({ ok: false, tools: [], detail })
        }),
    })
    renderMcp()
    await screen.findByTestId('mcp-card')
    const card = screen.getByTestId('mcp-card')
    const actions = card.querySelector('.mcp-card-actions') as HTMLElement
    const probe = within(actions).getByTestId('mcp-probe')
    const remove = within(actions).getByTestId('mcp-remove')
    expect(probe).toHaveTextContent('测试连接')
    expect(remove).toHaveTextContent('删除')

    await user.click(probe)
    // While the probe runs, the label does not collapse to an ellipsis: the
    // row keeps its width and the status stays where it was.
    expect(probe).toHaveTextContent('测试连接')
    expect(probe).toHaveAttribute('aria-busy', 'true')
    expect(within(actions).getByText('未连接')).toBeInTheDocument()

    fail('connect ECONNREFUSED 127.0.0.1:3333')
    const error = await screen.findByTestId('mcp-probe-error')
    expect(error).toHaveTextContent('connect ECONNREFUSED 127.0.0.1:3333')
    // Adjacent to the action that failed, not under the tool list.
    expect(error.previousElementSibling).toBe(card.querySelector('.mcp-card-head'))
    expect(card.querySelector('.mcp-card-config')?.nextElementSibling).toBeNull()
    expect(probe).toHaveTextContent('测试连接')
    expect(probe).toHaveAttribute('aria-busy', 'false')
  })

  it('reports the state the probe found, not just ok/failed', async () => {
    installHost({
      mcp: [server('notion', 'declared')],
      probe: async () => ({ ok: false, state: 'needs_auth', tools: [], detail: '401 Unauthorized' }),
    })
    renderMcp()
    await screen.findByTestId('mcp-card')
    const card = screen.getByTestId('mcp-card')
    expect(card.querySelector('.mcp-status')).toHaveTextContent('未连接')
    await userEvent.click(within(card).getByTestId('mcp-probe'))
    await waitFor(() => expect(card.querySelector('.mcp-status')).toHaveTextContent('需授权'))
    expect(card.querySelector('.mcp-status')).toHaveAttribute('data-state', 'needs_auth')
  })
})

describe('mcp action slot contract', () => {
  it('reserves one width for the delete label and its confirmation', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/mcp/mcp.css'), 'utf8')
    const remove = css.slice(css.indexOf(".mcp-card-actions [data-testid='mcp-remove'] {"))
    expect(remove.slice(0, remove.indexOf('}'))).toContain('min-width: 88px')
    const busy = css.slice(css.indexOf(".mcp-card-actions .mcp-btn[aria-busy='true'] {"))
    expect(busy.slice(0, busy.indexOf('}'))).toContain('opacity')
  })
})
