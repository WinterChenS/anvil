import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { ActivityCell, WorkbenchOverview } from '../client'

function renderAt(url = '/') {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const cells: ActivityCell[] = []
for (let index = 0; index < 21; index += 1) {
  const date = new Date(Date.UTC(2026, 10, 1 + index))
  const key = date.toISOString().slice(0, 10)
  cells.push({
    date: key,
    count: key === '2026-11-21' ? 5 : index % 3,
    runs: key === '2026-11-21' ? 2 : 0,
    tools: key === '2026-11-21' ? 3 : index % 3,
    future: false,
  })
}

const overview: WorkbenchOverview = {
  today: '2026-11-21',
  weeks: 53,
  gridStart: '2025-11-22',
  gridEnd: '2026-11-21',
  stats: {
    sessionsThisWeek: 3,
    sessionsDelta: 2,
    activeSessions: 1,
    toolCalls: 128,
    toolResults: 120,
    toolFailures: 5,
    toolSuccessRate: 96,
    tokens: 4_000_000,
    tokensInput: 3_000_000,
    tokensOutput: 1_000_000,
    tokensReported: true,
    pendingApprovals: 2,
  },
  activity: { cells, total: 2086, activeDays: 39, longestStreak: 11 },
  chats: [
    {
      id: 's-1',
      title: '生成季度审计报告',
      agent: '审计助手',
      model: 'auto/deepseek-v4',
      updatedAt: '2026-11-21T10:00:00Z',
      turns: 9,
      messages: 22,
      pending: 1,
      status: 'running',
      preview: '',
    },
    {
      id: 's-2',
      title: '整理竞品定价页',
      agent: '研究员',
      model: 'auto/gpt-5',
      updatedAt: '2026-11-20T18:00:00Z',
      turns: 4,
      messages: 9,
      pending: 1,
      status: 'idle',
      preview: '',
    },
  ],
  artifacts: [
    {
      name: 'audit-report.md',
      relative: 'outputs/audit-report.md',
      path: 'D:/anvil/workspace/outputs/audit-report.md',
      ext: 'md',
      bytes: 18_432,
      session: '生成季度审计报告',
      sessionId: 's-1',
      at: '2026-11-21T10:05:00Z',
    },
  ],
  agents: [
    {
      id: 'agent-1',
      name: '审计助手',
      initial: '审',
      model: 'auto/deepseek-v4',
      runtimeId: 'pi',
      skills: 4,
      runs: 12,
      enabled: true,
      isDefault: true,
    },
  ],
  schedules: [],
  status: {
    runtimeReady: 1,
    runtimeTotal: 2,
    runtimeLabel: 'pi 1.5.0',
    mcpConnected: 3,
    mcpTotal: 4,
    connectorTotal: 0,
    connectorConnected: 0,
    connectorsAvailable: false,
    quotaAvailable: false,
    schedulesEnabled: 0,
    schedulesToday: 0,
  },
  sources: {
    ledger: true,
    catalog: true,
    filesystem: true,
    schedules: true,
    connectors: false,
    quota: false,
  },
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

interface HostOptions {
  /** `undefined` keeps the default row; `Error` makes the read fail. */
  value?: WorkbenchOverview | Error
  /** Runtimes and models the catalog scan reports. */
  runtimes?: string[]
  models?: string[]
}

function installHost(options: HostOptions | WorkbenchOverview | Error = {}) {
  const settings: HostOptions =
    options instanceof Error || ('today' in options)
      ? { value: options as WorkbenchOverview | Error }
      : (options as HostOptions)
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      if (command === 'workbench_overview') {
        if (settings.value instanceof Error) throw settings.value
        return settings.value ?? overview
      }
      if (command === 'catalog_snapshot' || command === 'catalog_sync_inventory') {
        const runtimes = settings.runtimes ?? []
        return {
          runtimes: runtimes.map((status, index) => ({
            id: `pi:${index}`,
            runtimeId: 'pi',
            displayName: 'Pi Agent',
            version: '1.5.0',
            installPath: 'D://tools//pi.cmd',
            installSource: 'path',
            configPath: null,
            status,
            capabilities: {
              models: 'supported',
              tools: 'supported',
              images: 'unsupported',
              subagents: 'unsupported',
            },
            health: {},
            lastSeen: '2026-11-21T00:00:00Z',
            firstSeen: '2026-11-21T00:00:00Z',
            snapshotState: 'ok',
            adapterRegistered: true,
          })),
          models: (settings.models ?? []).map((modelId) => ({
            runtimeId: 'pi',
            modelId,
            displayName: modelId,
            origin: 'runtime',
            protocol: 'openai',
            endpoint: null,
            verified: true,
            verifiedAt: '2026-11-21T00:00:00Z',
            isDefault: true,
            enabled: true,
            updatedAt: '2026-11-21T00:00:00Z',
            hasCredential: true,
          })),
          agents: [],
          skills: [],
          tools: [],
          mcp: [],
          syncs: [],
          adapterFailures: [],
          scannedAt: '2026-11-21T00:00:00Z',
          scanning: false,
        }
      }
      if (command === 'session_list') return { sessions: [], total: 0, nextCursor: null }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

async function openActivity() {
  const page = screen.getByTestId('workbench-page')
  await waitFor(() => expect(page.getAttribute('data-workbench-mode')).toBe('live'))
  await userEvent.setup().click(within(page).getByTestId('workbench-activity-toggle'))
  return page
}

const statText = (key: string) =>
  (screen.getByTestId('workbench-page').querySelector(`[data-stat="${key}"]`) as HTMLElement).textContent ?? ''

describe('the workbench renders real ledger data', () => {
  it('replaces the empty state with the host numbers and no fixture values', async () => {
    const calls = installHost()
    renderAt()
    await openActivity()
    expect(calls.some((call) => call.command === 'workbench_overview')).toBe(true)
    expect(statText('sessions')).toContain('3')
    expect(statText('sessions')).toContain('+2')
    expect(statText('toolCalls')).toContain('128')
    expect(statText('toolCalls')).toContain('96.0%')
    expect(statText('tokens')).toContain('4M')
    expect(statText('pending')).toContain('2')
    expect(screen.queryByText('34')).toBeNull()
    expect(screen.queryByText('陈羽')).toBeNull()
    expect(screen.getByTestId('workbench-sources')).toBeInTheDocument()
  })

  it('summarises the week next to the collapsed toggle', async () => {
    installHost()
    renderAt()
    const page = screen.getByTestId('workbench-page')
    await waitFor(() => expect(page.getAttribute('data-workbench-mode')).toBe('live'))
    expect(within(page).getByTestId('workbench-activity-summary')).toHaveTextContent(
      '本周 3 个会话 · 128 次工具调用',
    )
  })

  it('draws the heatmap from the backend cells and explains one day on hover', async () => {
    installHost()
    renderAt()
    await openActivity()
    const user = userEvent.setup()
    const cell = document.querySelector('[data-date="2026-11-21"]') as HTMLElement
    expect(cell).toHaveAttribute('data-count', '5')
    expect(cell).toHaveAttribute('data-level', '2')
    await user.hover(cell)
    const tooltip = screen.getByRole('tooltip')
    expect(tooltip.textContent).toContain('完成 5 次 Bot 工作')
    expect(tooltip.textContent).toContain('完成回合 2 · 工具执行 3')
    await user.unhover(cell)
    expect(screen.queryByRole('tooltip')).toBeNull()
  })

  it('reads a different real range when the range select changes', async () => {
    const calls = installHost()
    renderAt()
    await openActivity()
    await waitFor(() => expect(calls.some((call) => call.command === 'workbench_overview')).toBe(true))
    await userEvent.setup().selectOptions(screen.getByRole('combobox', { name: 'Bot 工作活跃度' }), '12')
    await waitFor(() =>
      expect(calls.some((call) => call.command === 'workbench_overview' && call.args?.weeks === 12)).toBe(true),
    )
    expect(
      calls.find((call) => call.command === 'workbench_overview')?.args?.utcOffsetMinutes,
    ).toBeTypeOf('number')
  })

  it('lists real chats, artifacts and bots, and resumes the exact session', async () => {
    installHost()
    const user = userEvent.setup()
    renderAt()
    const page = screen.getByTestId('workbench-page')
    await waitFor(() => expect(page.getAttribute('data-workbench-state')).toBe('readyHistory'))
    const chats = within(page).getByTestId('workbench-recent-chats')
    expect(within(chats).getByText('生成季度审计报告')).toBeInTheDocument()
    expect(within(chats).getByText('整理竞品定价页')).toBeInTheDocument()
    expect(within(page).getByTestId('workbench-recent-artifacts')).toHaveTextContent('audit-report.md')
    expect(within(page).getByTestId('workbench-recent-artifacts')).toHaveTextContent('18 KB')
    expect(within(page).getByTestId('workbench-next-available')).toHaveTextContent('审计助手')
    expect(within(chats).getAllByText('待确认')).toHaveLength(2)
    expect(within(chats).getByText('进行中')).toBeInTheDocument()
    await user.click(within(page).getAllByRole('button', { name: '继续 生成季度审计报告' })[0])
    expect(window.localStorage.getItem('anvil.chat.session')).toBe('s-1')
  })

  it('says plainly what has no source instead of showing a convincing zero', async () => {
    installHost()
    renderAt()
    await openActivity()
    expect(screen.getByText('还没有定时任务；也可以直接让 Bot 用一句话创建')).toBeInTheDocument()
    expect(screen.getByText('未接入')).toBeInTheDocument()
    expect(screen.getByText('未配置')).toBeInTheDocument()
    expect(screen.getByText('3/4 已连接')).toBeInTheDocument()
  })

  it('leaves the runtime sentence to the sidebar', async () => {
    installHost()
    renderAt()
    const page = screen.getByTestId('workbench-page')
    await waitFor(() => expect(page.getAttribute('data-workbench-mode')).toBe('live'))
    await userEvent.setup().click(within(page).getByTestId('workbench-activity-toggle'))
    expect(within(page).queryByText('pi 1.5.0 · 1/2 可用')).toBeNull()
    expect(within(page).queryByText('本地运行时')).toBeNull()
  })

  it('does not print a measured zero when the runtime reported no tokens', async () => {
    installHost({
      ...overview,
      stats: { ...overview.stats, tokens: 0, tokensInput: 0, tokensOutput: 0, tokensReported: false, toolSuccessRate: null },
    })
    renderAt()
    await openActivity()
    expect(statText('tokens')).toContain('—')
    expect(statText('tokens')).toContain('运行时未回报 Token 用量')
    expect(statText('toolCalls')).toContain('工具未回报执行结果')
    expect(document.querySelector('[data-stat="tokens"]')).toHaveAttribute('data-state', 'missing')
  })

  it('shows an honest empty first screen for an empty ledger', async () => {
    installHost({
      value: {
        ...overview,
        stats: {
          ...overview.stats,
          sessionsThisWeek: 0,
          sessionsDelta: 0,
          activeSessions: 0,
          toolCalls: 0,
          toolSuccessRate: null,
          pendingApprovals: 0,
          tokensReported: false,
        },
        activity: { ...overview.activity, cells: cells.map((cell) => ({ ...cell, count: 0 })), total: 0, activeDays: 0, longestStreak: 0 },
        chats: [],
        artifacts: [],
        agents: [],
      },
      runtimes: ['available'],
      models: ['auto/gpt-5'],
    })
    renderAt()
    const page = screen.getByTestId('workbench-page')
    await waitFor(() => expect(page.getAttribute('data-workbench-state')).toBe('readyEmpty'))
    expect(screen.queryByTestId('workbench-attention')).toBeNull()
    expect(within(page).getByTestId('workbench-new-chat')).toHaveTextContent('新建对话')
    expect(within(page).getByTestId('workbench-next-hint')).toHaveTextContent('还没有产出和定时任务')
    expect(within(page).getByTestId('workbench-next-available')).toHaveTextContent('还没有配置 Bot')
    expect(screen.queryByText('迁移工程师')).toBeNull()

    await userEvent.setup().click(within(page).getByTestId('workbench-activity-toggle'))
    expect(document.querySelector('[data-stat="sessions"]')).toHaveAttribute('data-state', 'zero')
    expect(screen.getByText('还没有定时任务；也可以直接让 Bot 用一句话创建')).toBeInTheDocument()
  })

  it('reports a read failure instead of silently falling back to fixtures', async () => {
    installHost(new Error('ledger is locked'))
    renderAt()
    await waitFor(() => expect(screen.getByTestId('workbench-failed')).toBeInTheDocument())
    expect(screen.getByTestId('workbench-failed').textContent).toContain('ledger is locked')
    expect(screen.getByTestId('workbench-page').getAttribute('data-workbench-mode')).toBe('empty')
    expect(screen.getByTestId('workbench-page').getAttribute('data-workbench-state')).toBe('failed')
    expect(screen.getByTestId('workbench-recheck')).toBeInTheDocument()
  })

  it('keeps the isolated sample entry independent of the host', async () => {
    installHost()
    renderAt('/?sample=workbench')
    expect(screen.getByTestId('sample-banner')).toBeInTheDocument()
    await userEvent.setup().click(screen.getByTestId('workbench-activity-toggle'))
    expect(screen.getByText('34')).toBeInTheDocument()
    expect(screen.getByTestId('workbench-page').getAttribute('data-workbench-mode')).toBe('sample')
  })
})
