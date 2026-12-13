import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { WorkbenchOverview } from '../client'

/**
 * W1: the first screen.
 *
 * The page used to open with four statistic cards and a 301px empty heatmap,
 * which pushed 「继续对话」 to y≈578 on a 1182×852 window — the reader could not
 * see a single piece of work without scrolling. These tests pin the order the
 * page now uses (something to approve, work to continue, numbers on request),
 * the one action each state offers, and the 160px budget that keeps that action
 * above the fold.
 */

const srcRoot = resolve(process.cwd(), 'src')
const workbenchCss = readFileSync(join(srcRoot, 'pages', 'workbench', 'workbench.css'), 'utf8')
const shellCss = readFileSync(join(srcRoot, 'shell', 'shell.css'), 'utf8')
const tokensCss = readFileSync(join(srcRoot, 'design', 'tokens.css'), 'utf8')

function token(name: string): number {
  const match = tokensCss.match(new RegExp(`${name}:\\s*(\\d+(?:\\.\\d+)?)px`))
  if (!match) throw new Error(`token ${name} is missing`)
  return Number(match[1])
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

function renderAt(url = '/') {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

interface HostOptions {
  /** The overview row; `undefined` makes the read fail. */
  overview?: Partial<WorkbenchOverview> | 'reject'
  /** Runtime rows the catalog scan found. */
  runtimes?: Array<{ status: string }>
  /** Enabled models; a runtime has to exist for them to be usable. */
  models?: string[]
  /** Ledger rows the shell's history list holds, for the project label. */
  sessions?: Array<{ id: string; projectPath: string }>
}

const cell = (date: string, count: number) => ({ date, count, runs: count, tools: 0, future: false })

const baseOverview: WorkbenchOverview = {
  today: '2026-12-13',
  weeks: 53,
  gridStart: '2025-12-14',
  gridEnd: '2026-12-13',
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
  activity: { cells: [cell('2026-12-12', 5), cell('2026-12-13', 2)], total: 7, activeDays: 2, longestStreak: 2 },
  chats: [
    {
      id: 's-1',
      title: '生成季度审计报告',
      agent: '审计助手',
      model: 'auto/deepseek-v4',
      updatedAt: '2026-12-13T09:00:00Z',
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
      updatedAt: '2026-12-12T18:40:00Z',
      turns: 6,
      messages: 14,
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
      at: '2026-12-13T09:05:00Z',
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
    runtimeTotal: 1,
    runtimeLabel: 'pi 1.5.0',
    mcpConnected: 1,
    mcpTotal: 1,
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

/** No history and nothing waiting: the state a first launch starts from. */
const quietOverview: Partial<WorkbenchOverview> = {
  chats: [],
  artifacts: [],
  schedules: [],
  stats: { ...baseOverview.stats, pendingApprovals: 0 },
}

function snapshot(options: HostOptions) {
  const runtimes = options.runtimes ?? [{ status: 'available' }]
  return {
    agents: [],
    skills: [],
    tools: [],
    mcp: [],
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-12-13T00:00:00Z',
    scanning: false,
    runtimes: runtimes.map((runtime, index) => ({
      id: `pi:${index}`,
      runtimeId: 'pi',
      displayName: 'Pi Agent',
      version: '1.5.0',
      installPath: 'D://tools//pi.cmd',
      installSource: 'path',
      configPath: null,
      status: runtime.status,
      capabilities: { models: 'supported', tools: 'supported', images: 'unsupported', subagents: 'unsupported' },
      health: {},
      lastSeen: '2026-12-13T00:00:00Z',
      firstSeen: '2026-12-13T00:00:00Z',
      snapshotState: 'ok',
      adapterRegistered: true,
    })),
    models: (options.models ?? ['auto/gpt-5']).map((modelId) => ({
      runtimeId: 'pi',
      modelId,
      displayName: modelId,
      origin: 'runtime',
      protocol: 'openai',
      endpoint: null,
      verified: true,
      verifiedAt: '2026-12-13T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-13T00:00:00Z',
      hasCredential: true,
    })),
  }
}

function installHost(options: HostOptions = {}) {
  const overview =
    options.overview === 'reject'
      ? null
      : { ...baseOverview, ...(options.overview ?? {}) }
  const internals = {
    invoke: async (command: string) => {
      if (command === 'workbench_overview') {
        if (!overview) throw new Error('ledger is locked')
        return overview
      }
      if (command === 'catalog_snapshot' || command === 'catalog_sync_inventory') return snapshot(options)
      if (command === 'session_list') {
        const rows = (options.sessions ?? []).map((session) => ({
          id: session.id,
          runtimeId: 'pi',
          title: session.id,
          status: 'idle',
          nativeId: `native-${session.id}`,
          model: 'auto/gpt-5',
          projectPath: session.projectPath,
          parentId: '',
          branchAt: 0,
          pinned: false,
          archived: false,
          messageCount: 1,
          createdAt: '2026-12-13T00:00:00Z',
          updatedAt: '2026-12-13T00:00:00Z',
          preview: '',
        }))
        return { sessions: rows, total: rows.length, nextCursor: null }
      }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

async function waitForState(state: string) {
  const page = screen.getByTestId('workbench-page')
  await waitFor(() => expect(page.getAttribute('data-workbench-state')).toBe(state))
  return page
}

/**
 * The first screen's contract, in one assertion: the primary action is the first
 * thing in the content area that a pointer or the Tab key can reach. Nothing a
 * page adds above it (a card, a chart, a notice with a link) can pass silently.
 */
function expectFirstActionIsFirstControl(page: HTMLElement) {
  const action = page.querySelector('[data-first-action]')
  expect(action, 'a [data-first-action] element').not.toBeNull()
  const controls = page.querySelectorAll('button, a[href], summary, input, select, textarea')
  expect(controls[0]).toBe(action)
  return action as HTMLElement
}

describe('the first screen shows work before numbers', () => {
  it('starts with the approval that needs a person, then the recent work', async () => {
    installHost({
      sessions: [{ id: 's-1', projectPath: 'D:/work/anvil-audit' }],
    })
    renderAt()
    const page = await waitForState('readyHistory')

    const attention = within(page).getByTestId('workbench-attention')
    expect(attention).toHaveAttribute('data-pending', '2')
    expect(attention).toHaveTextContent('需要你处理')
    expect(within(attention).getByTestId('workbench-attention-item')).toHaveTextContent('生成季度审计报告')
    // The real state of the row is kept: one approval in this session, the
    // ledger says two in total, and the turn is still running.
    expect(within(attention).getByText('1 项待确认')).toBeInTheDocument()
    expect(within(attention).getByText('进行中')).toBeInTheDocument()
    expect(within(attention).getByTestId('workbench-attention-count')).toHaveTextContent('另有 1 项待处理')

    expectFirstActionIsFirstControl(page)

    // The first slot in the page is the attention block, not a statistic card.
    const slots = Array.from(page.querySelectorAll('[data-wb-slot]')).map((node) => node.getAttribute('data-wb-slot'))
    expect(slots).toEqual(['attention', 'next', 'activity'])
  })

  it('jumps straight into the conversation that holds the approval', async () => {
    installHost()
    const user = userEvent.setup()
    renderAt()
    const page = await waitForState('readyHistory')
    const open = within(page).getByTestId('workbench-attention-open')
    await user.click(open)
    expect(window.localStorage.getItem('anvil.chat.session')).toBe('s-1')
  })

  it('offers 继续上次对话 and the recent conversations with project and time', async () => {
    installHost({ sessions: [{ id: 's-1', projectPath: 'D:/work/anvil-audit' }] })
    const user = userEvent.setup()
    renderAt()
    const page = await waitForState('readyHistory')

    const list = within(page).getByTestId('workbench-recent-chats')
    const rows = within(list).getAllByRole('listitem')
    expect(rows.length).toBeGreaterThanOrEqual(2)
    expect(rows.length).toBeLessThanOrEqual(5)
    expect(rows[0]).toHaveTextContent('生成季度审计报告')
    // Project comes from the session row the shell already holds; the time from
    // the overview. Neither is invented for a row that has none.
    expect(rows[0]).toHaveTextContent('anvil-audit')

    await user.click(within(page).getByTestId('workbench-resume-last'))
    expect(window.localStorage.getItem('anvil.chat.session')).toBe('s-1')

    cleanup()
    renderAt()
    const again = await waitForState('readyHistory')
    await user.click(within(again).getAllByRole('button', { name: '继续 整理竞品定价页' })[0])
    expect(window.localStorage.getItem('anvil.chat.session')).toBe('s-2')
  })

  it('lists the recent artifacts under the conversations', async () => {
    installHost()
    renderAt()
    const page = await waitForState('readyHistory')
    const artifacts = within(page).getByTestId('workbench-recent-artifacts')
    expect(within(artifacts).getByText('audit-report.md')).toBeInTheDocument()
    expect(artifacts).toHaveTextContent('生成季度审计报告')
    expect(artifacts).toHaveTextContent('18 KB')
  })
})

describe('the not-ready first screen reuses C1', () => {
  it('shows the runtime reason and its one action, then turns into 新建对话', async () => {
    installHost({ runtimes: [], overview: quietOverview })
    renderAt()
    const page = await waitForState('noRuntime')
    const next = within(page).getByTestId('workbench-next')
    expect(within(next).getByRole('heading', { level: 2 })).toHaveTextContent('未检测到可用运行时')
    const action = expectFirstActionIsFirstControl(page)
    expect(action).toHaveAttribute('href', '/settings#runtime')
    expect(action).toHaveTextContent('设置运行时')

    cleanup()
    installHost({ overview: quietOverview })
    renderAt()
    const ready = await waitForState('readyEmpty')
    const primary = expectFirstActionIsFirstControl(ready)
    expect(primary).toHaveTextContent('新建对话')
  })

  it('asks for a model when a runtime is installed but nothing is enabled', async () => {
    installHost({ models: [], overview: quietOverview })
    renderAt()
    const page = await waitForState('noModel')
    const next = within(page).getByTestId('workbench-next')
    expect(within(next).getByRole('heading', { level: 2 })).toHaveTextContent('还没有启用任何模型')
    const action = expectFirstActionIsFirstControl(page)
    expect(action).toHaveAttribute('href', '/settings#models')
    expect(action).toHaveTextContent('选择模型')
  })

  it('reports a failed read with 重新检查 and the real reason', async () => {
    installHost({ overview: 'reject' })
    renderAt()
    const page = await waitForState('failed')
    const next = within(page).getByTestId('workbench-next')
    expect(within(next).getByRole('heading', { level: 2 })).toHaveTextContent('没能检查运行环境')
    const action = expectFirstActionIsFirstControl(page)
    expect(action).toHaveTextContent('重新检查')
    const details = within(page).getByTestId('workbench-failed')
    expect(details).toHaveTextContent('ledger is locked')
  })

  it('keeps C1’s no-host conclusion instead of inventing a scan', async () => {
    renderAt()
    const page = await waitForState('failed')
    const action = expectFirstActionIsFirstControl(page)
    expect(action).toHaveTextContent('重新检查')
    expect(within(page).getByTestId('workbench-failed')).toHaveTextContent('没有连上桌面宿主')
  })
})

describe('the ready first screen with no history', () => {
  it('offers 新建对话, the bots that exist, and one merged hint', async () => {
    installHost({
      overview: {
        chats: [],
        artifacts: [],
        schedules: [],
        stats: { ...baseOverview.stats, sessionsThisWeek: 0, toolCalls: 0, pendingApprovals: 0 },
      },
      models: ['auto/gpt-5', 'auto/deepseek-v4'],
    })
    const user = userEvent.setup()
    renderAt()
    const page = await waitForState('readyEmpty')

    const action = expectFirstActionIsFirstControl(page)
    expect(action).toHaveTextContent('新建对话')
    expect(within(page).getByTestId('workbench-next-available')).toHaveTextContent('审计助手')
    expect(within(page).getByTestId('workbench-next-available')).toHaveTextContent('2 个可用模型')
    // Artifacts and schedules are one sentence here, not two empty cards.
    expect(within(page).getByTestId('workbench-next-hint')).toHaveTextContent('还没有产出和定时任务')
    expect(within(page).queryByRole('heading', { name: '最近产出' })).toBeNull()

    await user.click(action)
    await waitFor(() => expect(screen.getByTestId('chat-page')).toBeInTheDocument())
  })
})

describe('the activity block stays out of the way', () => {
  it('renders no statistics and no heatmap until 查看活跃度 is pressed', async () => {
    installHost()
    const user = userEvent.setup()
    renderAt()
    await waitForState('readyHistory')
    const activity = screen.getByTestId('workbench-activity')
    const toggle = within(activity).getByRole('button', { name: '查看活跃度' })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(screen.queryByRole('gridcell')).toBeNull()
    expect(screen.queryByTestId('workbench-activity-panel')).toBeNull()
    expect(document.querySelector('[data-stat]')).toBeNull()
    // The collapsed block holds exactly one control: nothing inside it can
    // take a Tab stop while it is closed.
    expect(within(activity).getAllByRole('button')).toHaveLength(1)

    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
    expect(screen.getByTestId('workbench-activity-panel')).toBeInTheDocument()
    expect(screen.getAllByRole('gridcell').length).toBeGreaterThan(0)
    expect(document.querySelectorAll('[data-stat]')).toHaveLength(4)
    expect(within(activity).getByRole('button', { name: '收起活跃度' })).toBe(toggle)
  })

  it('tabs into the heatmap only after it is expanded', async () => {
    installHost()
    const user = userEvent.setup()
    renderAt()
    await waitForState('readyHistory')
    const toggle = screen.getByTestId('workbench-activity-toggle')

    // While collapsed, no Tab stop lands inside the activity block except the
    // toggle itself: the content is not rendered, so it cannot be reached.
    toggle.focus()
    for (let index = 0; index < 6; index += 1) {
      await user.tab()
      const active = document.activeElement as HTMLElement | null
      expect(active?.closest('[data-wb-slot="activity"]')).toBeNull()
    }

    await user.click(toggle)
    const range = screen.getByRole('combobox', { name: 'Bot 工作活跃度' })
    range.focus()
    await user.tab()
    const active = document.activeElement as HTMLElement
    expect(active.getAttribute('role')).toBe('gridcell')
  })
})

describe('zero, missing and failed numbers are different', () => {
  it('prints a measured zero as zero', async () => {
    installHost({
      overview: {
        stats: {
          ...baseOverview.stats,
          sessionsThisWeek: 0,
          sessionsDelta: 0,
          toolCalls: 0,
          tokens: 0,
          tokensInput: 0,
          tokensOutput: 0,
          pendingApprovals: 0,
        },
      },
    })
    const user = userEvent.setup()
    renderAt()
    const page = await waitForState('readyHistory')
    await user.click(within(page).getByTestId('workbench-activity-toggle'))
    const sessions = document.querySelector('[data-stat="sessions"]') as HTMLElement
    expect(sessions).toHaveAttribute('data-state', 'zero')
    expect(sessions).toHaveTextContent('0')
    expect(sessions).toHaveTextContent('本周还没有会话')
    expect(document.querySelector('[data-stat="toolCalls"]')).toHaveAttribute('data-state', 'zero')
    expect(document.querySelector('[data-stat="toolCalls"]')).toHaveTextContent('本周还没有工具调用')
  })

  it('says a source is missing instead of printing its zero', async () => {
    installHost({
      overview: {
        stats: { ...baseOverview.stats, tokens: 0, tokensInput: 0, tokensOutput: 0, tokensReported: false },
        sources: { ...baseOverview.sources, quota: false },
      },
    })
    const user = userEvent.setup()
    renderAt()
    const page = await waitForState('readyHistory')
    await user.click(within(page).getByTestId('workbench-activity-toggle'))
    const tokens = document.querySelector('[data-stat="tokens"]') as HTMLElement
    expect(tokens).toHaveAttribute('data-state', 'missing')
    expect(tokens).toHaveTextContent('—')
    expect(tokens).toHaveTextContent('运行时未回报 Token 用量')
    expect(screen.getByText('未配置')).toBeInTheDocument()
  })

  it('marks every number as unreadable when the read failed', async () => {
    installHost({ overview: 'reject' })
    const user = userEvent.setup()
    renderAt()
    const page = await waitForState('failed')
    await user.click(within(page).getByTestId('workbench-activity-toggle'))
    for (const key of ['sessions', 'toolCalls', 'tokens', 'pending']) {
      const stat = document.querySelector(`[data-stat="${key}"]`) as HTMLElement
      expect(stat, key).toHaveAttribute('data-state', 'failed')
      expect(stat).toHaveTextContent('无法读取本机会话账本')
      expect(stat).not.toHaveTextContent('本周还没有会话')
    }
  })
})

describe('the page and the sidebar do not say the same thing twice', () => {
  it('leaves the runtime line to the sidebar footer', async () => {
    installHost()
    const user = userEvent.setup()
    renderAt()
    const page = await waitForState('readyHistory')
    // Expanded too: the activity panel is where a copy of the footer line could
    // come back, and a contradiction (「未检测」 next to 「1/2 可用」) is worse
    // than a duplicate.
    await user.click(within(page).getByTestId('workbench-activity-toggle'))
    const sidebar = document.getElementById('sidebar') as HTMLElement
    expect(within(sidebar).getByText('本地运行时')).toBeInTheDocument()
    expect(within(sidebar).getByText('未检测')).toBeInTheDocument()
    expect(within(page).queryByText('本地运行时')).toBeNull()
    expect(within(page).queryByText('未检测')).toBeNull()
    expect(within(page).queryByText('未检测到已就绪的运行时')).toBeNull()
    expect(within(page).queryByText('pi 1.5.0 · 1/1 可用')).toBeNull()
  })
})

describe('the 160px first-screen budget', () => {
  /**
   * jsdom has no layout engine, so the budget is arithmetic over the boxes that
   * actually stack before the action: the page's own top padding, the one-line
   * heading block, the gap between blocks, and the block's top padding. The
   * declarations are pinned here so a change to any of them has to face the
   * 160px number instead of quietly pushing the action below the fold.
   */
  it('puts the first action under 160px of chrome', () => {
    const pageInner = shellCss.match(/\.page-inner\s*\{[^}]*padding:\s*var\(--space-12\)/)
    expect(pageInner, '.page-inner top padding is --space-12').not.toBeNull()
    expect(workbenchCss).toMatch(/\.wb-page\s*\{[^}]*gap:\s*var\(--space-9\)/s)
    expect(workbenchCss).toMatch(/\.wb-attention,\s*\.wb-next\s*\{[^}]*padding:\s*var\(--space-8\)/s)
    expect(workbenchCss).toMatch(/\.wb-attention-head,\s*\.wb-next-head\s*\{[^}]*align-items:\s*flex-start/s)
    expect(workbenchCss).not.toMatch(/\.wb-page-head\s*\{[^}]*margin-bottom/s)

    const pageTop = token('--space-12') // .page-inner padding-top
    const title = 26 * 1.35 // base.css h1: --text-3xl at line-height 1.35
    const titleGap = token('--space-2') // .wb-page-head h1 margin-bottom
    const description = 13 * 1.65 // .wb-page-desc: --text-md at line-height 1.65
    const blockGap = token('--space-9') // .wb-page gap between the header and the block
    const blockTop = token('--space-8') // .wb-attention / .wb-next padding
    const offset = pageTop + title + titleGap + description + blockGap + blockTop

    expect(offset).toBeLessThanOrEqual(160)
  })
})
