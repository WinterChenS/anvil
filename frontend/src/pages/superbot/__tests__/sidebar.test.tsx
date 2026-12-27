import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  parseSuperbotSnapshot,
  type SuperbotApprovalHistoryEntry,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../client'
import type { ScheduleRecord, ScheduleView } from '../../schedules/client'
import type { MemoryOverview } from '../../settings/memoryClient'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

const NOW = 1_700_000_000_000

function schedule(overrides: Partial<ScheduleRecord> = {}): ScheduleRecord {
  return {
    id: 'sc-1',
    name: '每日站会提醒',
    cron: '0 9 * * 1-5',
    timeZone: 'Asia/Shanghai',
    utcOffsetMinutes: 480,
    agentId: 'agent-1',
    agentName: 'Anvil',
    runtimeId: 'pi',
    model: 'auto/deepseek-v4.1-flash',
    prompt: '提示词',
    permission: 'readonly',
    outputTarget: 'session',
    enabled: true,
    lastRunAt: '',
    lastStatus: '',
    lastDurationMs: 0,
    nextRunAt: new Date(NOW + 3_600_000).toISOString(),
    consecutiveFailures: 0,
    createdAt: new Date(NOW - 86_400_000).toISOString(),
    updatedAt: new Date(NOW - 86_400_000).toISOString(),
    ...overrides,
  }
}

function scheduleView(schedules: ScheduleRecord[]): ScheduleView {
  return {
    schedules,
    runs: [],
    stats: {
      total: schedules.length,
      enabled: schedules.filter((row) => row.enabled).length,
      running: 0,
      todayRuns: 0,
      weekRuns: 0,
      weekFailed: 0,
      successRate: null,
      avgDurationMs: null,
      nextRunAt: null,
    },
    trend: [],
  }
}

function memoryOverview(overrides: Partial<MemoryOverview> = {}): MemoryOverview {
  return {
    settings: { inject: true, recordSessions: false },
    user: [
      {
        id: 'mem-u1',
        scope: 'user',
        sessionId: '',
        sessionTitle: '',
        agentId: '',
        kind: 'preference',
        text: '回答先给结论，再补充理由。',
        source: 'manual',
        pinned: true,
        enabled: true,
        createdAt: '2026-12-20T00:00:00Z',
        updatedAt: '2026-12-20T00:00:00Z',
      },
    ],
    session: [
      {
        id: 'mem-s1',
        scope: 'session',
        sessionId: 's1',
        sessionTitle: '发布检查',
        agentId: 'agent-1',
        kind: 'fact',
        text: '发布窗口定在周四晚八点。',
        source: 'session',
        pinned: false,
        enabled: true,
        createdAt: '2026-12-20T00:00:00Z',
        updatedAt: '2026-12-20T00:00:00Z',
      },
    ],
    counts: { user: 1, session: 1, enabled: 2 },
    database: 'memory.sqlite',
    ...overrides,
  }
}

const PI_STATUS = {
  state: 'bundled',
  version: '1.8.0',
  nodeVersion: '24.16.0',
  installRoot: '/tmp/bundle',
  nodePath: '/tmp/bundle/node',
  cliPath: '/tmp/bundle/pi.js',
  agentDir: '/tmp/data',
  skillRoot: '/tmp/data/skill',
  dataDir: '/tmp/data',
  error: null,
}

const CATALOG = {
  runtimes: [],
  models: [
    {
      runtimeId: 'pi',
      modelId: 'auto/deepseek-v4.1-flash',
      displayName: 'DeepSeek V4.1 Flash',
      origin: 'runtime',
      protocol: null,
      endpoint: null,
      verified: true,
      verifiedAt: null,
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-20T00:00:00Z',
      hasCredential: true,
    },
  ],
  agents: [],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: null,
}

function baseSnapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    idleMinutes: 60,
    busy: false,
    messages: [],
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    context: emptySuperbotContext(),
    capabilities: {
      version: 1,
      actions: [{}, {}],
      capabilities: [{}, {}, {}, {}],
    },
    ...overrides,
  }
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  schedules?: ScheduleView
  schedulesPending?: boolean
  schedulesFail?: () => string | null
  memory?: MemoryOverview
  memoryPending?: boolean
  memoryFail?: () => string | null
  pi?: unknown
  piFail?: () => string | null
  catalog?: unknown
  catalogFail?: () => string | null
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? baseSnapshot())
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let callbackSeq = 0
  const scheduleCalls: Array<Record<string, unknown> | undefined> = []

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (command === 'plugin:event|listen') {
      const callback = callbacks.get(Number(args?.handler))
      if (callback) listeners.set(String(args?.event ?? ''), callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'superbot_snapshot') return clone(current)
    if (command === 'superbot_command') {
      const request = args?.request as SuperbotCommand
      if (request.type === 'configure') {
        current = {
          ...current,
          enabled: request.enabled ?? current.enabled,
          proactive: request.proactive ?? current.proactive,
          idleMinutes: request.idleMinutes ?? current.idleMinutes,
        }
      }
      if (request.type === 'decide') {
        const approval = current.approvals.find((item) => item.id === request.id)
        if (approval) {
          const anchor =
            [...current.messages].reverse().find((message) => message.role === 'assistant')?.id ??
            null
          const history: SuperbotApprovalHistoryEntry = {
            id: approval.id,
            taskId: current.tasks.find((task) => task.status === 'awaiting_approval')?.id ?? 'task-1',
            anchorMessageId: anchor,
            title: approval.title,
            preview: approval.preview,
            decision: request.approve ? 'approved' : 'rejected',
            decidedAt: NOW + 1000,
          }
          current = {
            ...current,
            approvals: current.approvals.filter((item) => item.id !== request.id),
            approvalHistory: [history, ...current.approvalHistory],
            tasks: current.tasks.map((task) =>
              task.status === 'awaiting_approval'
                ? {
                    ...task,
                    status: request.approve ? 'completed' : 'stopped',
                    detail: request.approve ? '已完成' : '用户拒绝',
                  }
                : task,
            ),
          }
        }
      }
      return clone(current)
    }
    if (command === 'schedule_overview') {
      scheduleCalls.push(args)
      if (options.schedulesPending) return new Promise<never>(() => undefined)
      const failure = options.schedulesFail?.()
      if (failure) throw new Error(failure)
      return clone(options.schedules ?? scheduleView([]))
    }
    if (command === 'schedule_calendar') {
      return { month: '2026-12', day: '2026-12-26', days: [], runs: [] }
    }
    if (command === 'memory_overview') {
      if (options.memoryPending) return new Promise<never>(() => undefined)
      const failure = options.memoryFail?.()
      if (failure) throw new Error(failure)
      return clone(options.memory ?? memoryOverview({ user: [], session: [], counts: { user: 0, session: 0, enabled: 0 } }))
    }
    if (command === 'pi_runtime_status') {
      const failure = options.piFail?.()
      if (failure) throw new Error(failure)
      return clone(options.pi === undefined ? PI_STATUS : options.pi)
    }
    if (command === 'catalog_snapshot') {
      const failure = options.catalogFail?.()
      if (failure) throw new Error(failure)
      return clone(options.catalog === undefined ? CATALOG : options.catalog)
    }
    if (command === 'session_list') return { sessions: [], total: 0 }
    if (command === 'session_projects') return []
    if (command === 'get_preferences') return { resolved: 'light', language: 'zh-CN' }
    return null
  })

  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: {
      invoke,
      transformCallback: (callback: (event: unknown) => void) => {
        callbackSeq += 1
        callbacks.set(callbackSeq, callback)
        return callbackSeq
      },
    } as unknown as TauriInternals,
  })

  return {
    invoke,
    calls,
    get state() {
      return current
    },
    setSnapshot(next: SuperbotSnapshot) {
      current = clone(next)
    },
    commands: (name: string) => calls.filter((call) => call.command === name),
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
    scheduleArgs: () => scheduleCalls,
    triggerEvent(event: string, payload: unknown = {}) {
      const listener = listeners.get(event)
      if (!listener) throw new Error(`${event} listener is not registered`)
      listener({ event, id: 0, payload })
    },
    triggerChanged(payload: unknown = { changed: true }) {
      this.triggerEvent('anvil://superbot-changed', payload)
    },
    hasListener: (event: string) => listeners.has(event),
  }
}

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('snapshot approvalHistory parsing', () => {
  it('parses host history and tolerates older snapshots without it', () => {
    const parsed = parseSuperbotSnapshot({
      ...JSON.parse(JSON.stringify(baseSnapshot())),
      approvalHistory: [
        {
          id: 'ap-1',
          taskId: 'task-1',
          anchorMessageId: 'msg-2',
          title: '确认动作：write',
          preview: '写入内容',
          decision: 'approved',
          decidedAt: NOW,
        },
        {
          id: 'ap-2',
          taskId: 'task-2',
          anchorMessageId: null,
          title: '确认动作：send',
          preview: '发送内容',
          decision: 'expired',
          decidedAt: NOW + 1,
        },
      ],
    })
    expect(parsed.approvalHistory).toHaveLength(2)
    expect(parsed.approvalHistory[0]).toMatchObject({
      id: 'ap-1',
      anchorMessageId: 'msg-2',
      decision: 'approved',
    })
    expect(parsed.approvalHistory[1].anchorMessageId).toBeNull()
    const legacy = JSON.parse(JSON.stringify(baseSnapshot()))
    delete legacy.approvalHistory
    expect(parseSuperbotSnapshot(legacy).approvalHistory).toEqual([])
    expect(() =>
      parseSuperbotSnapshot({ ...legacy, approvalHistory: [{ id: 'x', decision: 'maybe' }] }),
    ).toThrow(/approvalHistory/)
  })
})

describe('functional right sidebar', () => {
  it('renders four pill tabs, loads real schedules with viewer offset and navigates to /schedules', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([
        schedule({ id: 'sc-2', name: '周报汇总', cron: '0 18 * * 5', nextRunAt: new Date(NOW + 7_200_000).toISOString() }),
        schedule({ id: 'sc-1', name: '每日站会提醒', cron: '0 9 * * 1-5', nextRunAt: new Date(NOW + 3_600_000).toISOString() }),
        schedule({ id: 'sc-off', name: '已停用任务', enabled: false }),
      ]),
    })
    const user = userEvent.setup()
    renderAt()

    const sidebar = await screen.findByTestId('superbot-sidebar')
    expect(sidebar).toHaveTextContent('预定任务')
    expect(screen.getByTestId('superbot-side-tab-schedules')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveTextContent('批准记录')
    expect(screen.getByTestId('superbot-side-tab-persona')).toHaveTextContent('人设')
    expect(screen.getByTestId('superbot-side-tab-memory')).toHaveTextContent('记忆')
    expect(screen.queryByText('收件箱')).toBeNull()
    expect(screen.getByTestId('superbot-layout')).toHaveClass('has-side')
    expect(screen.getByTestId('superbot-layout')).toHaveAttribute('data-sidebar', 'open')

    await screen.findByTestId('superbot-side-schedules')
    expect(host.scheduleArgs()[0]).toEqual({ utcOffsetMinutes: -new Date().getTimezoneOffset() })
    expect(screen.getByTestId('superbot-side-schedules-count')).toHaveTextContent('已启用 2 项')
    expect(screen.queryByTestId('superbot-schedule-sc-off')).toBeNull()
    const rows = within(screen.getByTestId('superbot-side-schedules')).getAllByRole('listitem')
    expect(rows.map((row) => row.getAttribute('data-testid'))).toEqual([
      'superbot-schedule-sc-1',
      'superbot-schedule-sc-2',
    ])
    expect(screen.getByTestId('superbot-schedule-sc-1')).toHaveTextContent('每日站会提醒')
    expect(screen.getByTestId('superbot-schedule-sc-1')).toHaveTextContent('0 9 * * 1-5')

    await user.click(screen.getByTestId('superbot-side-schedules-all'))
    expect(await screen.findByTestId('schedules-page')).toBeInTheDocument()
  })

  it('bounds the schedule list and refreshes on superbot-changed and task completion', async () => {
    const many = Array.from({ length: 7 }, (_, index) =>
      schedule({
        id: `sc-${index + 1}`,
        name: `任务 ${index + 1}`,
        nextRunAt: new Date(NOW + (index + 1) * 60_000).toISOString(),
      }),
    )
    const host = installHost({ snapshot: baseSnapshot(), schedules: scheduleView(many) })
    renderAt()
    await screen.findByTestId('superbot-side-schedules')
    expect(within(screen.getByTestId('superbot-side-schedules')).getAllByRole('listitem')).toHaveLength(5)
    expect(screen.getByTestId('superbot-side-schedules-more')).toHaveTextContent('还有 2 项')
    const before = host.scheduleArgs().length

    host.setSnapshot(
      baseSnapshot({
        tasks: [{ id: 't1', kind: 'action', title: '写日程', status: 'completed', detail: '已完成' }],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() => expect(host.scheduleArgs().length).toBeGreaterThan(before))

    // schedule event while the tab is active also reloads the overview.
    const afterChanged = host.scheduleArgs().length
    await waitFor(() => expect(host.hasListener('anvil://schedules-changed')).toBe(true))
    await act(async () => {
      host.triggerEvent('anvil://schedules-changed', { changed: true })
    })
    await waitFor(() => expect(host.scheduleArgs().length).toBeGreaterThan(afterChanged))
  })

  it('shows schedule loading/error/empty states, retries on demand and calls no superbot command while disabled', async () => {
    let fail: string | null = 'schedules unavailable'
    const host = installHost({
      snapshot: baseSnapshot({ enabled: false }),
      schedules: scheduleView([]),
      schedulesFail: () => fail,
    })
    const user = userEvent.setup()
    renderAt()
    const error = await screen.findByTestId('superbot-side-error')
    expect(error).toHaveTextContent('读取预定任务失败：schedules unavailable')
    expect(host.commandCalls()).toEqual([])
    fail = null
    await user.click(within(error).getByRole('button', { name: '重试' }))
    expect(await screen.findByTestId('superbot-side-schedules-empty')).toHaveTextContent('还没有启用的预定任务')
    expect(host.commandCalls()).toEqual([])
    const scheduleCount = host.scheduleArgs().length
    await act(async () => {
      await new Promise((resolve) => window.setTimeout(resolve, 60))
    })
    expect(host.scheduleArgs().length).toBe(scheduleCount)
    expect(host.commands('pi_runtime_status')).toHaveLength(0)
  })

  it('shows schedule loading while the real read is pending', async () => {
    installHost({ snapshot: baseSnapshot(), schedulesPending: true })
    renderAt()
    expect(await screen.findByTestId('superbot-side-schedules-loading')).toHaveTextContent('正在读取预定任务')
  })

  it('renders approval history decisions from the snapshot and bounds older entries', async () => {
    const history: SuperbotApprovalHistoryEntry[] = Array.from({ length: 10 }, (_, index) => ({
      id: `ap-${index + 1}`,
      taskId: `task-${index + 1}`,
      anchorMessageId: `msg-${index + 1}`,
      title: `确认动作 ${index + 1}`,
      preview: `预览内容 ${index + 1}`,
      decision: index === 0 ? 'approved' : index === 1 ? 'rejected' : 'expired',
      decidedAt: NOW + index * 1000,
    }))
    installHost({ snapshot: baseSnapshot({ approvalHistory: history }), schedules: scheduleView([]) })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-sidebar')
    await user.click(screen.getByTestId('superbot-side-tab-approvals'))

    const panel = await screen.findByTestId('superbot-side-approvals')
    expect(screen.getByTestId('superbot-history-ap-1')).toHaveAttribute('data-decision', 'approved')
    expect(screen.getByTestId('superbot-history-ap-1')).toHaveTextContent('已批准')
    expect(screen.getByTestId('superbot-history-ap-1')).toHaveTextContent('预览内容 1')
    expect(screen.getByTestId('superbot-history-ap-2')).toHaveTextContent('已拒绝')
    expect(screen.getByTestId('superbot-history-ap-3')).toHaveTextContent('已过期')
    expect(screen.queryByTestId('superbot-history-ap-9')).toBeNull()
    expect(within(panel).getAllByRole('listitem')).toHaveLength(8)
    expect(screen.getByTestId('superbot-side-approvals-more')).toHaveTextContent('还有 2 条')
  })

  it('shows persona from real snapshot, Pi runtime and default model, and links to real settings', async () => {
    const host = installHost({
      snapshot: baseSnapshot({ proactive: true, busy: true, idleMinutes: 45 }),
      schedules: scheduleView([]),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-sidebar')
    await user.click(screen.getByTestId('superbot-side-tab-persona'))
    const panel = await screen.findByTestId('superbot-side-persona')
    expect(await within(panel).findByText('内置 Pi 1.8.0')).toBeInTheDocument()
    expect(within(panel).getByTestId('superbot-side-persona-model')).toHaveTextContent(
      'DeepSeek V4.1 Flash · pi/auto/deepseek-v4.1-flash',
    )
    expect(within(panel).getByTestId('superbot-side-persona-status')).toHaveTextContent('工作中')
    expect(within(panel).getByTestId('superbot-side-persona-proactive')).toHaveTextContent('开')
    expect(within(panel).getByTestId('superbot-side-persona-capabilities')).toHaveTextContent(
      '2 个动作 · 4 个能力域',
    )
    expect(host.commands('pi_runtime_status')).toHaveLength(1)
    expect(host.commands('catalog_snapshot')).toHaveLength(1)
    // No fake edit/persona write buttons: only real settings links.
    expect(within(panel).queryByRole('textbox')).toBeNull()
    expect(within(panel).queryByRole('button', { name: /保存|编辑/ })).toBeNull()
    await user.click(within(panel).getByTestId('superbot-side-persona-models'))
    expect(await screen.findByTestId('settings-page')).toBeInTheDocument()
  })

  it('shows memory overview with switches/counts/rows and navigates to memory management', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-sidebar')
    await user.click(screen.getByTestId('superbot-side-tab-memory'))
    const panel = await screen.findByTestId('superbot-side-memory')
    expect(within(panel).getByTestId('superbot-side-memory-switches')).toHaveTextContent('注入记忆：开')
    expect(within(panel).getByTestId('superbot-side-memory-switches')).toHaveTextContent('记录会话：关')
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 1 · 会话 1 · 启用 2',
    )
    expect(within(panel).getByTestId('superbot-memory-mem-u1')).toHaveTextContent('回答先给结论')
    expect(within(panel).getByTestId('superbot-memory-mem-s1')).toHaveTextContent('发布窗口定在周四晚八点')
    expect(host.commands('memory_overview')[0]?.args).toEqual({ query: undefined })
    expect(host.commandCalls().filter((call) => call.type !== 'visible')).toEqual([])
    await user.click(within(panel).getByTestId('superbot-side-memory-manage'))
    expect(await screen.findByTestId('settings-page')).toBeInTheDocument()
    expect(await screen.findByTestId('memory-panel')).toBeInTheDocument()
  })

  it('surfaces memory loading/error/empty states and retries', async () => {
    let fail: string | null = 'memory db locked'
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview({ user: [], session: [], counts: { user: 0, session: 0, enabled: 0 } }),
      memoryFail: () => fail,
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-sidebar')
    await user.click(screen.getByTestId('superbot-side-tab-memory'))
    const error = await screen.findByTestId('superbot-side-error')
    expect(error).toHaveTextContent('读取记忆失败：memory db locked')
    fail = null
    await user.click(within(error).getByRole('button', { name: '重试' }))
    expect(await screen.findByTestId('superbot-side-memory-empty')).toHaveTextContent('还没有记忆条目')
    expect(host.commandCalls().filter((call) => call.type !== 'visible')).toEqual([])
  })
})

describe('persisted approval selection and browser replacement', () => {
  it('restores a resolved approval card and its user echo from host history after remount', async () => {
    const snapshot = baseSnapshot({
      messages: [
        { id: 'm1', role: 'user', text: '发送通知', at: NOW - 2000 },
        { id: 'm2', role: 'assistant', text: '请确认发送。', at: NOW - 1000 },
      ],
      approvalHistory: [
        {
          id: 'ap-host',
          taskId: 'task-host',
          anchorMessageId: 'm2',
          title: '确认动作：send_channel',
          preview: '向值班群发送「今晚发布」',
          decision: 'approved',
          decidedAt: NOW,
        },
        {
          id: 'ap-orphan',
          taskId: 'task-old',
          anchorMessageId: null,
          title: '确认动作：旧记录',
          preview: '没有锚点的旧记录',
          decision: 'rejected',
          decidedAt: NOW - 5000,
        },
        {
          id: 'ap-expired',
          taskId: 'task-exp',
          anchorMessageId: 'm2',
          title: '确认动作：过期记录',
          preview: '已过期的记录',
          decision: 'expired',
          decidedAt: NOW - 10000,
        },
      ],
    })
    installHost({ snapshot, schedules: scheduleView([]) })
    const view = renderAt()

    const bubble = await screen.findByTestId('superbot-message-m2')
    const card = within(bubble).getByTestId('superbot-approval-ap-host')
    expect(card).toHaveAttribute('data-selected', 'approve')
    expect(card).toHaveAttribute('data-resolved', 'true')
    const approve = within(card).getByTestId('superbot-approve-ap-host')
    const reject = within(card).getByTestId('superbot-reject-ap-host')
    expect(approve).toBeDisabled()
    expect(approve).toHaveClass('is-selected')
    expect(approve.querySelector('.sb-approval-check')).not.toBeNull()
    expect(reject).toBeDisabled()
    expect(reject).toHaveClass('is-dimmed')
    const echo = screen.getByTestId('superbot-choice-echo-ap-host')
    expect(echo).toHaveTextContent('批准执行')
    expect(echo).toHaveAttribute('data-source', 'host')
    expect(echo.previousElementSibling).toBe(bubble)
    expect(screen.getAllByTestId('superbot-choice-echo-ap-host')).toHaveLength(1)

    // Expired history stays resolved/disabled with no choice echo; orphan stays off bubbles.
    const expired = within(bubble).getByTestId('superbot-approval-ap-expired')
    expect(expired).toHaveAttribute('data-selected', 'none')
    expect(expired).toHaveAttribute('data-expired', 'true')
    expect(screen.queryByTestId('superbot-choice-echo-ap-expired')).toBeNull()
    expect(screen.queryByTestId('superbot-approval-ap-orphan')).toBeNull()
    expect(screen.queryByTestId('superbot-choice-echo-ap-orphan')).toBeNull()
    // Orphan is still listed in the approval-history tab.
    const user = userEvent.setup()
    await user.click(screen.getByTestId('superbot-side-tab-approvals'))
    expect(await screen.findByTestId('superbot-history-ap-orphan')).toHaveTextContent('已拒绝')

    // Remount reads the same host snapshot: no duplicate echo, same selected card.
    view.unmount()
    renderAt()
    const restored = await screen.findByTestId('superbot-message-m2')
    expect(within(restored).getByTestId('superbot-approval-ap-host')).toHaveAttribute(
      'data-selected',
      'approve',
    )
    expect(screen.getAllByTestId('superbot-choice-echo-ap-host')).toHaveLength(1)
  })

  it('keeps optimistic selection, then host history restores it after remount without duplicates', async () => {
    const host = installHost({
      snapshot: baseSnapshot({
        messages: [
          { id: 'm1', role: 'user', text: '发送通知', at: NOW - 2000 },
          { id: 'm2', role: 'assistant', text: '请确认发送。', at: NOW - 1000 },
        ],
        approvals: [
          {
            id: 'ap-live',
            title: '确认动作：send_channel',
            preview: '向值班群发送「今晚发布」',
            expiresAt: Date.now() + 300_000,
          },
        ],
        tasks: [
          { id: 't-await', kind: 'action', title: '动作 send_channel', status: 'awaiting_approval', detail: '等待用户确认' },
        ],
      }),
      schedules: scheduleView([]),
    })
    const user = userEvent.setup()
    const view = renderAt()
    await screen.findByTestId('superbot-approval-ap-live')
    await user.click(screen.getByTestId('superbot-reject-ap-live'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-approval-ap-live')).toHaveAttribute('data-selected', 'reject'),
    )
    expect(screen.getByTestId('superbot-approval-ap-live')).toHaveAttribute('data-resolved', 'true')
    expect(screen.getByTestId('superbot-choice-echo-ap-live')).toHaveTextContent('拒绝')
    expect(host.commandCalls().filter((call) => call.type === 'decide')).toHaveLength(1)
    expect(host.state.approvalHistory[0]).toMatchObject({
      id: 'ap-live',
      anchorMessageId: 'm2',
      decision: 'rejected',
    })
    expect(screen.getAllByTestId('superbot-choice-echo-ap-live')).toHaveLength(1)
    fireEvent.click(screen.getByTestId('superbot-reject-ap-live'))
    expect(host.commandCalls().filter((call) => call.type === 'decide')).toHaveLength(1)

    view.unmount()
    renderAt()
    const restored = await screen.findByTestId('superbot-message-m2')
    const card = within(restored).getByTestId('superbot-approval-ap-live')
    expect(card).toHaveAttribute('data-selected', 'reject')
    const echo = screen.getByTestId('superbot-choice-echo-ap-live')
    expect(echo).toHaveTextContent('拒绝')
    expect(echo).toHaveAttribute('data-source', 'host')
    expect(screen.getAllByTestId('superbot-choice-echo-ap-live')).toHaveLength(1)
  })

  it('replaces the sidebar with the browser pane and restores the same tab when it closes', async () => {
    const host = installHost({
      snapshot: baseSnapshot({
        messages: [{ id: 'm1', role: 'assistant', text: '可以开始', at: NOW }],
      }),
      schedules: scheduleView([schedule()]),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-sidebar')
    await user.click(screen.getByTestId('superbot-side-tab-approvals'))
    expect(await screen.findByTestId('superbot-side-approvals-empty')).toBeInTheDocument()
    await waitFor(() => expect(host.hasListener('anvil://browser-show')).toBe(true))

    await act(async () => {
      host.triggerEvent('anvil://browser-show', {
        url: 'https://example.test/page',
        tabId: 'tab-9',
      })
    })
    const pane = await screen.findByTestId('superbot-browser-pane')
    expect(pane).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    expect(screen.getByTestId('superbot-layout')).toHaveClass('has-browser')
    expect(screen.getByTestId('superbot-layout')).not.toHaveClass('has-side')
    expect(screen.getByTestId('superbot-sidebar-toggle')).toBeDisabled()

    await user.click(screen.getByTestId('superbot-browser-close'))
    await waitFor(() => expect(screen.queryByTestId('superbot-browser-pane')).toBeNull())
    const restored = await screen.findByTestId('superbot-sidebar')
    expect(restored).toBeInTheDocument()
    expect(screen.getByTestId('superbot-layout')).toHaveClass('has-side')
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-sidebar-toggle')).not.toBeDisabled()
  })

  it('hides the sidebar while a browser task is live and restores it on completion', async () => {
    const host = installHost({
      snapshot: baseSnapshot({
        tasks: [{ id: 't1', kind: 'browser', title: '查价', status: 'running', detail: '读取页面', tabId: 'tab-1' }],
      }),
      schedules: scheduleView([]),
    })
    renderAt()
    await screen.findByTestId('superbot-browser-pane')
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    host.setSnapshot(
      baseSnapshot({
        tasks: [{ id: 't1', kind: 'browser', title: '查价', status: 'completed', detail: '已完成' }],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    expect(await screen.findByTestId('superbot-sidebar')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-side-tab-schedules')).toHaveAttribute('aria-selected', 'true')
  })

  it('toggles manually, collapses with Escape and moves tabs with arrow keys', async () => {
    installHost({ snapshot: baseSnapshot(), schedules: scheduleView([]) })
    const user = userEvent.setup()
    renderAt()
    const sidebar = await screen.findByTestId('superbot-sidebar')
    const toggle = screen.getByTestId('superbot-sidebar-toggle')
    expect(toggle).toHaveAttribute('aria-expanded', 'true')

    await user.click(toggle)
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(screen.getByTestId('superbot-layout')).not.toHaveClass('has-side')

    await user.click(toggle)
    expect(await screen.findByTestId('superbot-sidebar')).toBeInTheDocument()
    expect(toggle).toHaveAttribute('aria-expanded', 'true')

    const schedulesTab = screen.getByTestId('superbot-side-tab-schedules')
    schedulesTab.focus()
    await user.keyboard('{ArrowRight}')
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveFocus()
    await user.keyboard('{End}')
    expect(screen.getByTestId('superbot-side-tab-memory')).toHaveAttribute('aria-selected', 'true')
    await user.keyboard('{Home}')
    expect(schedulesTab).toHaveAttribute('aria-selected', 'true')

    // Escape inside the sidebar collapses it and returns focus to the toggle.
    await user.keyboard('{ArrowRight}')
    const approvals = screen.getByTestId('superbot-side-tab-approvals')
    approvals.focus()
    await user.keyboard('{Escape}')
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    expect(toggle).toHaveFocus()
    expect(sidebar).not.toBeInTheDocument()
  })

  it('renders the sidebar in English without Chinese before switching tabs', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    window.localStorage.setItem('anvil.language.chosen', '1')
    const host = installHost({
      snapshot: baseSnapshot({ proactive: true }),
      schedules: scheduleView([
        schedule({ id: 'sc-en', name: 'Standup reminder', cron: '0 9 * * 1-5' }),
      ]),
      memory: memoryOverview({
        settings: { inject: false, recordSessions: true },
        user: [
          {
            id: 'mem-en',
            scope: 'user',
            sessionId: '',
            sessionTitle: '',
            agentId: '',
            kind: 'preference',
            text: 'Lead with the conclusion.',
            source: 'manual',
            pinned: false,
            enabled: true,
            createdAt: '2026-12-20T00:00:00Z',
            updatedAt: '2026-12-20T00:00:00Z',
          },
        ],
        session: [],
        counts: { user: 1, session: 0, enabled: 1 },
      }),
      catalog: { ...CATALOG, models: [] },
      pi: { ...PI_STATUS, state: 'damaged', error: 'bundle missing' },
    })
    const user = userEvent.setup()
    renderAt()
    const sidebar = await screen.findByTestId('superbot-sidebar')
    expect(sidebar).toHaveTextContent('Schedules')
    expect(sidebar).toHaveTextContent('Approvals')
    expect(sidebar).toHaveTextContent('Persona')
    expect(sidebar).toHaveTextContent('Memory')
    expect(sidebar.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(await screen.findByTestId('superbot-schedule-sc-en')).toHaveTextContent('Standup reminder')
    host.setSnapshot(baseSnapshot({ proactive: true, approvalHistory: [] }))
    await user.click(screen.getByTestId('superbot-side-tab-approvals'))
    expect(await screen.findByTestId('superbot-side-approvals-empty')).toHaveTextContent(
      'No approval decisions yet.',
    )
    await user.click(screen.getByTestId('superbot-side-tab-persona'))
    const persona = await screen.findByTestId('superbot-side-persona')
    expect(await within(persona).findByText('No default model configured')).toBeInTheDocument()
    expect(within(persona).getByText('Bundled Pi unavailable: bundle missing')).toBeInTheDocument()
    expect(persona.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    await user.click(screen.getByTestId('superbot-side-tab-memory'))
    const memory = await screen.findByTestId('superbot-side-memory')
    expect(within(memory).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      'Long-term 1 · session 0 · enabled 1',
    )
    expect(memory.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(screen.getByTestId('superbot-sidebar-toggle')).toHaveTextContent('Hide sidebar')
  })
})
