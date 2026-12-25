import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { WorkbenchOverview } from '../client'

const workbenchCss = readFileSync(resolve(process.cwd(), 'src/pages/workbench/workbench.css'), 'utf8')

function renderAt(url = '/') {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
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
  activity: {
    cells: Array.from({ length: 21 }, (_, index) => {
      const date = new Date(Date.UTC(2026, 10, 1 + index)).toISOString().slice(0, 10)
      return { date, count: 0, runs: 0, tools: 0, future: false }
    }),
    total: 0,
    activeDays: 0,
    longestStreak: 0,
  },
  chats: [
    {
      id: 's-1',
      title: '生成季度审计报告',
      agent: '审计助手',
      model: 'auto/deepseek-v4',
      updatedAt: '2026-11-21T10:00:00Z',
      turns: 9,
      messages: 22,
      pending: 0,
      status: 'idle',
      preview: '',
    },
  ],
  artifacts: [],
  agents: [],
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
    schedules: false,
    connectors: false,
    quota: false,
  },
}

type Deferred<T> = {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (reason: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (reason: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function installHost(workbench: () => Promise<WorkbenchOverview>) {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      if (command === 'workbench_overview') return workbench()
      if (command === 'session_list') return { sessions: [], total: 0, nextCursor: null }
      if (command === 'session_projects') return []
      if (command === 'catalog_snapshot') {
        return { runtimes: [], models: [], agents: [], skills: [], tools: [], mcp: [], syncs: [], adapterFailures: [], scannedAt: null }
      }
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the workbench first-load skeleton', () => {
  it('shows the full page skeleton while loading, then swaps to real data', async () => {
    const pending = deferred<WorkbenchOverview>()
    installHost(() => pending.promise)
    renderAt()

    const skeleton = await screen.findByTestId('workbench-skeleton')
    expect(skeleton).toHaveAttribute('aria-busy', 'true')
    expect(screen.getByTestId('workbench-loading')).toHaveTextContent('正在读取本机会话账本')
    // The skeleton mirrors the real page: 4 stats, activity, and 5 split cards.
    expect(skeleton.querySelectorAll('.wb-skeleton-stat')).toHaveLength(4)
    expect(skeleton.querySelectorAll('[data-skeleton-card]')).toHaveLength(5)
    expect(skeleton.querySelector('[data-skeleton-card="chats"]')).not.toBeNull()
    expect(skeleton.querySelector('[data-skeleton-card="artifacts"]')).not.toBeNull()
    expect(skeleton.querySelector('[data-skeleton-card="agents"]')).not.toBeNull()
    expect(skeleton.querySelector('[data-skeleton-card="schedules"]')).not.toBeNull()
    expect(skeleton.querySelector('[data-skeleton-card="status"]')).not.toBeNull()
    expect(skeleton.querySelector('.wb-skeleton-heatmap')).not.toBeNull()
    expect(skeleton.querySelector('.wb-skeleton-legend')).not.toBeNull()
    // No empty live cards or failure banner leaks into the first-load state.
    expect(skeleton.querySelector('.wb-empty')).toBeNull()
    expect(screen.queryByTestId('workbench-failed')).toBeNull()
    expect(document.querySelector('[data-stat]')).toBeNull()

    pending.resolve(overview)
    await waitFor(() => expect(screen.getByTestId('workbench-page')).toHaveAttribute('data-workbench-mode', 'live'))
    expect(screen.queryByTestId('workbench-skeleton')).toBeNull()
    expect(document.querySelector('[data-stat="sessions"]')?.textContent).toContain('3')
    expect(screen.getByText('生成季度审计报告')).toBeInTheDocument()
  })

  it('removes the skeleton and reports the failure when the read rejects', async () => {
    const pending = deferred<WorkbenchOverview>()
    installHost(() => pending.promise)
    renderAt()

    expect(await screen.findByTestId('workbench-skeleton')).toBeInTheDocument()
    pending.reject(new Error('ledger is locked'))
    await waitFor(() => expect(screen.getByTestId('workbench-failed')).toBeInTheDocument())
    expect(screen.getByTestId('workbench-failed').textContent).toContain('ledger is locked')
    expect(screen.queryByTestId('workbench-skeleton')).toBeNull()
    expect(screen.getByTestId('workbench-page')).toHaveAttribute('data-workbench-mode', 'empty')
  })

  it('keeps the sample entry free of the host skeleton', async () => {
    const calls = installHost(() => new Promise<WorkbenchOverview>(() => {}))
    renderAt('/?sample=workbench')
    expect(screen.getByTestId('sample-banner')).toBeInTheDocument()
    expect(screen.getByTestId('workbench-page')).toHaveAttribute('data-workbench-mode', 'sample')
    expect(screen.queryByTestId('workbench-skeleton')).toBeNull()
    expect(calls.some((call) => call.command === 'workbench_overview')).toBe(false)
  })

  it('keeps existing content and shows a refreshing hint instead of a skeleton on range change', async () => {
    const user = userEvent.setup()
    const second = deferred<WorkbenchOverview>()
    let calls = 0
    installHost(() => {
      calls += 1
      return calls === 1 ? Promise.resolve(overview) : second.promise
    })
    renderAt()

    await waitFor(() => expect(screen.getByTestId('workbench-page')).toHaveAttribute('data-workbench-mode', 'live'))
    await user.selectOptions(screen.getByRole('combobox', { name: 'Bot 工作活跃度' }), '12')

    expect(await screen.findByText('正在更新统计范围…')).toBeInTheDocument()
    expect(screen.queryByTestId('workbench-skeleton')).toBeNull()
    expect(document.querySelector('[data-stat="sessions"]')?.textContent).toContain('3')

    second.resolve({ ...overview, weeks: 12 })
    await waitFor(() => expect(screen.queryByText('正在更新统计范围…')).toBeNull())
    expect(screen.queryByTestId('workbench-skeleton')).toBeNull()
  })
})

describe('the workbench skeleton styles', () => {
  it('shimmers from theme tokens and stops for reduced motion', () => {
    expect(workbenchCss).toMatch(/\.wb-skeleton\s*\{[^}]*display:\s*flex/s)
    expect(workbenchCss).toMatch(/\.wb-skel\s*\{[^}]*var\(--surface-3\)[\s\S]*?var\(--surface-2\)[\s\S]*?animation:\s*wb-shimmer/s)
    expect(workbenchCss).toMatch(/@media \(prefers-reduced-motion: reduce\)\s*\{[\s\S]*?\.wb-skel\s*\{[^}]*animation:\s*none/)
    expect(workbenchCss).toMatch(/@keyframes wb-shimmer/)
  })
})
