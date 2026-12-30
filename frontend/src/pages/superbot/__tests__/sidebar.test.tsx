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
  type SuperbotGoal,
  type SuperbotGoalStep,
  type SuperbotSnapshot,
} from '../client'
import type { ScheduleRecord, ScheduleView } from '../../schedules/client'
import type { MemoryOverview, MemoryRow } from '../../settings/memoryClient'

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

function memoryRow(overrides: Partial<MemoryRow> = {}): MemoryRow {
  return {
    id: 'mem-x',
    scope: 'user',
    sessionId: '',
    sessionTitle: '',
    agentId: '',
    kind: 'fact',
    text: '记忆内容',
    source: 'manual',
    pinned: false,
    enabled: true,
    createdAt: '2026-12-20T00:00:00Z',
    updatedAt: '2026-12-20T00:00:00Z',
    ...overrides,
  }
}

function memoryOverview(overrides: Partial<MemoryOverview> = {}): MemoryOverview {
  return {
    settings: { inject: true, recordSessions: false },
    user: [
      memoryRow({
        id: 'mem-u1',
        kind: 'preference',
        text: '回答先给结论，再补充理由。',
        pinned: true,
      }),
    ],
    session: [
      memoryRow({
        id: 'mem-s1',
        scope: 'session',
        sessionId: 's1',
        sessionTitle: '发布检查',
        agentId: 'agent-1',
        text: '发布窗口定在周四晚八点。',
        source: 'session',
      }),
    ],
    counts: { user: 1, session: 1, enabled: 2 },
    database: 'memory.sqlite',
    ...overrides,
  }
}

function goal(overrides: Partial<SuperbotGoal> = {}): SuperbotGoal {
  const steps: SuperbotGoalStep[] = overrides.steps ?? [
    { text: '梳理需求', status: 'completed' },
    { text: '实现界面', status: 'pending' },
  ]
  const completed = steps.filter((step) => step.status === 'completed').length
  const total = steps.length
  return {
    id: 'goal-1',
    title: '上线 Superbot 目标面板',
    description: '在侧栏展示长期目标与进度。',
    status: 'active',
    steps,
    createdAt: NOW - 60_000,
    updatedAt: NOW - 30_000,
    anchorMessageId: 'msg-2',
    progress: {
      completed,
      total,
      percent: total === 0 ? 0 : Math.floor((completed * 100) / total),
    },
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
    proactiveAutoReply: false,
    idleMinutes: 60,
    busy: false,
    messages: [],
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    goals: [],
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
  memorySavePending?: boolean
  memorySaveFail?: () => string | null
  memoryUpdatePending?: boolean
  memoryUpdateFail?: () => string | null
  memoryDeletePending?: boolean
  memoryDeleteFail?: () => string | null
  goalPending?: boolean
  goalFail?: (request: SuperbotCommand) => string | null
  pi?: unknown
  piFail?: () => string | null
  catalog?: unknown
  catalogFail?: () => string | null
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? baseSnapshot())
  let memoryState = clone(
    options.memory ??
      memoryOverview({ user: [], session: [], counts: { user: 0, session: 0, enabled: 0 } }),
  )
  const recountMemory = () => {
    const all = [...memoryState.user, ...memoryState.session]
    memoryState.counts = {
      user: memoryState.user.length,
      session: memoryState.session.length,
      enabled: all.filter((row) => row.enabled).length,
    }
  }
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
          proactiveAutoReply: request.proactiveAutoReply ?? current.proactiveAutoReply,
          idleMinutes: request.idleMinutes ?? current.idleMinutes,
        }
      }
      if (request.type === 'goal_update') {
        if (options.goalPending) return new Promise<never>(() => undefined)
        const failure = options.goalFail?.(request)
        if (failure) throw new Error(failure)
        const existing = current.goals.find((entry) => entry.id === request.id)
        if (!existing) throw new Error(`superbot: 目标 ${request.id} 不存在`)
        const steps = request.steps ?? existing.steps
        const status = request.status ?? existing.status
        const completed = steps.filter((step) => step.status === 'completed').length
        const total = steps.length
        const next: SuperbotGoal = {
          ...existing,
          title: request.title ?? existing.title,
          description: request.description ?? existing.description,
          status,
          steps,
          updatedAt: NOW + 1000,
          progress: {
            completed,
            total,
            percent: total === 0 ? 0 : Math.floor((completed * 100) / total),
          },
        }
        current = {
          ...current,
          goals: current.goals.map((entry) => (entry.id === request.id ? next : entry)),
        }
      }
      if (request.type === 'goal_delete') {
        if (options.goalPending) return new Promise<never>(() => undefined)
        const failure = options.goalFail?.(request)
        if (failure) throw new Error(failure)
        if (!current.goals.some((entry) => entry.id === request.id)) {
          throw new Error(`superbot: 目标 ${request.id} 不存在`)
        }
        current = {
          ...current,
          goals: current.goals.filter((entry) => entry.id !== request.id),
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
      return clone(memoryState)
    }
    if (command === 'memory_update') {
      if (options.memoryUpdatePending) return new Promise<never>(() => undefined)
      const failure = options.memoryUpdateFail?.()
      if (failure) throw new Error(failure)
      const id = String(args?.id ?? '')
      const patch = (args?.patch ?? {}) as Partial<MemoryRow>
      const apply = (row: MemoryRow) => (row.id === id ? { ...row, ...patch } : row)
      memoryState.user = memoryState.user.map(apply)
      memoryState.session = memoryState.session.map(apply)
      recountMemory()
      return clone(memoryState)
    }
    if (command === 'memory_delete') {
      if (options.memoryDeletePending) return new Promise<never>(() => undefined)
      const failure = options.memoryDeleteFail?.()
      if (failure) throw new Error(failure)
      const id = String(args?.id ?? '')
      memoryState.user = memoryState.user.filter((row) => row.id !== id)
      memoryState.session = memoryState.session.filter((row) => row.id !== id)
      recountMemory()
      return clone(memoryState)
    }
    if (command === 'memory_save') {
      if (options.memorySavePending) return new Promise<never>(() => undefined)
      const failure = options.memorySaveFail?.()
      if (failure) throw new Error(failure)
      const draft = (args?.memory ?? {}) as {
        scope?: string
        kind?: MemoryRow['kind']
        text?: string
        pinned?: boolean
      }
      const text = (draft.text ?? '').trim()
      if (!text) {
        throw new Error(JSON.stringify({ code: 'rejected', message: 'a memory needs some text' }))
      }
      if (draft.scope === 'session') {
        memoryState.session = [
          memoryRow({
            id: 'mem-s-new',
            scope: 'session',
            sessionId: 's1',
            kind: draft.kind ?? 'fact',
            text,
            source: 'session',
          }),
          ...memoryState.session,
        ]
      } else {
        memoryState.user = [
          memoryRow({
            id: `mem-${memoryState.user.length + 1}`,
            kind: draft.kind ?? 'fact',
            text,
            pinned: draft.pinned ?? false,
          }),
          ...memoryState.user,
        ]
      }
      recountMemory()
      return clone(memoryState)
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

/** The utility sidebar is hidden by default; open it from the topbar toggle. */
async function openSidebar() {
  const toggle = await screen.findByTestId('superbot-sidebar-toggle')
  fireEvent.click(toggle)
  return screen.findByTestId('superbot-sidebar')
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

describe('snapshot goals parsing', () => {
  it('tolerates older snapshots without goals and validates present goals strictly', () => {
    const legacy = JSON.parse(JSON.stringify(baseSnapshot())) as Record<string, unknown>
    delete legacy.goals
    expect(parseSuperbotSnapshot(legacy).goals).toEqual([])

    const parsed = parseSuperbotSnapshot({ ...legacy, goals: [goal()] })
    expect(parsed.goals).toHaveLength(1)
    expect(parsed.goals[0]).toMatchObject({
      id: 'goal-1',
      title: '上线 Superbot 目标面板',
      status: 'active',
      steps: [
        { text: '梳理需求', status: 'completed' },
        { text: '实现界面', status: 'pending' },
      ],
      anchorMessageId: 'msg-2',
      progress: { completed: 1, total: 2, percent: 50 },
    })
    expect(parseSuperbotSnapshot({ ...legacy, goals: [goal({ anchorMessageId: null })] }).goals[0].anchorMessageId).toBeNull()

    expect(() => parseSuperbotSnapshot({ ...legacy, goals: 'x' })).toThrow(/goals/)
    expect(() => parseSuperbotSnapshot({ ...legacy, goals: [{ ...goal(), status: 'blocked' }] })).toThrow(
      /goals\[0\]\.status/,
    )
    expect(() =>
      parseSuperbotSnapshot({
        ...legacy,
        goals: [goal({ steps: [{ text: '坏步骤', status: 'blocked' as never }] })],
      }),
    ).toThrow(/goals\[0\]\.steps\[0\]\.status/)
    expect(() =>
      parseSuperbotSnapshot({ ...legacy, goals: [{ ...goal(), progress: { completed: 1, total: 2 } }] }),
    ).toThrow(/goals\[0\]\.progress\.percent/)
    expect(() =>
      parseSuperbotSnapshot({ ...legacy, goals: [{ ...goal(), id: '  ' }] }),
    ).toThrow(/goals\[0\]\.id/)
  })
})

describe('functional right sidebar', () => {
  it('renders eight pill tabs, loads real schedules with viewer offset and navigates to /schedules', async () => {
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

    const sidebar = await openSidebar()
    expect(sidebar).toHaveTextContent('预定任务')
    const tabs = screen.getAllByRole('tab')
    expect(tabs.map((tab) => tab.getAttribute('data-sidebar-tab'))).toEqual([
      'goals',
      'schedules',
      'approvals',
      'persona',
      'memory',
      'workspace',
      'agents',
      'audit',
    ])
    expect(screen.getByTestId('superbot-side-tab-goals')).toHaveTextContent('目标')
    expect(screen.getByTestId('superbot-side-tab-goals')).toHaveAttribute('aria-selected', 'false')
    expect(screen.getByTestId('superbot-side-tab-schedules')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveTextContent('批准记录')
    expect(screen.getByTestId('superbot-side-tab-persona')).toHaveTextContent('人设')
    expect(screen.getByTestId('superbot-side-tab-memory')).toHaveTextContent('记忆')
    expect(screen.getByTestId('superbot-side-tab-workspace')).toHaveTextContent('工作区')
    expect(screen.getByTestId('superbot-side-tab-agents')).toHaveTextContent('子代理')
    expect(screen.getByTestId('superbot-side-tab-audit')).toHaveTextContent('协作记录')
    expect(screen.queryByTestId('superbot-side-tab-agents-count')).toBeNull()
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
    await openSidebar()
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
    await openSidebar()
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
    await openSidebar()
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
    await openSidebar()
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
    await openSidebar()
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
    await openSidebar()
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
    await openSidebar()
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
    await openSidebar()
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
    await openSidebar()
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
    expect(pane).not.toHaveTextContent('浏览器面板')
    expect(screen.queryByTestId('superbot-browser-hint')).toBeNull()
    expect(pane.querySelector('.sb-browser-toolbar')).toBeNull()
    const close = screen.getByTestId('superbot-browser-close')
    expect(close).toHaveAttribute('aria-label', '收起面板')
    expect(close).toHaveAttribute('title', '收起面板')
    expect(close).toHaveAttribute('type', 'button')
    expect(close).toHaveClass('sb-browser-close')
    expect(close.textContent).toBe('')
    expect(close.querySelector('svg')).not.toBeNull()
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
    const host = installHost({ snapshot: baseSnapshot(), schedules: scheduleView([]) })
    renderAt()
    await openSidebar()
    host.setSnapshot(
      baseSnapshot({
        tasks: [{ id: 't1', kind: 'browser', title: '查价', status: 'running', detail: '读取页面', tabId: 'tab-1' }],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    const pane = await screen.findByTestId('superbot-browser-pane')
    expect(pane).not.toHaveTextContent('浏览器面板')
    expect(screen.queryByTestId('superbot-browser-hint')).toBeNull()
    expect(screen.queryByTestId('superbot-browser-close')).toBeNull()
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

  it('defaults hidden, toggles manually, collapses with Escape and moves tabs with arrow keys', async () => {
    installHost({ snapshot: baseSnapshot(), schedules: scheduleView([]) })
    const user = userEvent.setup()
    renderAt()
    const toggle = await screen.findByTestId('superbot-sidebar-toggle')
    const layout = screen.getByTestId('superbot-layout')
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(toggle).toHaveAttribute('aria-label', '显示侧栏')
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    expect(layout).not.toHaveClass('has-side')
    expect(layout).toHaveAttribute('data-sidebar', 'collapsed')

    await user.click(toggle)
    const sidebar = await screen.findByTestId('superbot-sidebar')
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
    expect(layout).toHaveClass('has-side')
    expect(layout).toHaveAttribute('data-sidebar', 'open')

    await user.click(toggle)
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(layout).not.toHaveClass('has-side')

    await user.click(toggle)
    expect(await screen.findByTestId('superbot-sidebar')).toBeInTheDocument()
    expect(toggle).toHaveAttribute('aria-expanded', 'true')

    const goalsTab = screen.getByTestId('superbot-side-tab-goals')
    const schedulesTab = screen.getByTestId('superbot-side-tab-schedules')
    const memoryTab = screen.getByTestId('superbot-side-tab-memory')
    const auditTab = screen.getByTestId('superbot-side-tab-audit')
    expect(memoryTab).toBeInTheDocument()
    schedulesTab.focus()
    await user.keyboard('{ArrowRight}')
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveFocus()
    await user.keyboard('{End}')
    expect(auditTab).toHaveAttribute('aria-selected', 'true')
    expect(auditTab).toHaveFocus()
    await user.keyboard('{Home}')
    expect(goalsTab).toHaveAttribute('aria-selected', 'true')
    expect(goalsTab).toHaveFocus()
    expect(await screen.findByTestId('superbot-side-goals-empty')).toBeInTheDocument()
    await user.keyboard('{ArrowLeft}')
    expect(auditTab).toHaveAttribute('aria-selected', 'true')
    await user.keyboard('{ArrowRight}')
    expect(goalsTab).toHaveAttribute('aria-selected', 'true')

    // Escape inside the sidebar collapses it and returns focus to the toggle.
    await user.keyboard('{ArrowRight}')
    const approvals = screen.getByTestId('superbot-side-tab-approvals')
    approvals.focus()
    await user.keyboard('{Escape}')
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    expect(toggle).toHaveFocus()
    expect(sidebar).not.toBeInTheDocument()
  })

  it('resizes the right pane from its left edge with keyboard, drag, clamps and remembers the width', async () => {
    const host = installHost({ snapshot: baseSnapshot(), schedules: scheduleView([]) })
    const user = userEvent.setup()
    const view = renderAt()
    await openSidebar()
    const layout = screen.getByTestId('superbot-layout')
    expect(layout.style.getPropertyValue('--sb-rail-w')).toBe('400px')
    const grip = screen.getByTestId('superbot-rail-resizer')
    expect(grip).toHaveAttribute('role', 'separator')
    expect(grip).toHaveAttribute('aria-orientation', 'vertical')
    expect(grip).toHaveAccessibleName('拖动调整右侧栏宽度')
    expect(grip).toHaveAttribute('tabindex', '0')

    grip.focus()
    await user.keyboard('{ArrowLeft}')
    expect(layout.style.getPropertyValue('--sb-rail-w')).toBe('424px')
    await user.keyboard('{ArrowRight}{ArrowRight}')
    expect(layout.style.getPropertyValue('--sb-rail-w')).toBe('376px')
    expect(window.localStorage.getItem('anvil.superbot.railWidth')).toBe('376')

    fireEvent.pointerDown(grip, { button: 0, pointerId: 1, clientX: 500 })
    fireEvent.pointerMove(grip, { pointerId: 1, clientX: 450 })
    fireEvent.pointerUp(grip, { pointerId: 1, clientX: 450 })
    expect(layout.style.getPropertyValue('--sb-rail-w')).toBe('426px')
    expect(window.localStorage.getItem('anvil.superbot.railWidth')).toBe('426')

    grip.focus()
    for (let step = 0; step < 10; step += 1) await user.keyboard('{ArrowRight}')
    expect(layout.style.getPropertyValue('--sb-rail-w')).toBe('300px')
    expect(window.localStorage.getItem('anvil.superbot.railWidth')).toBe('300')

    const conversationMin = Math.max(360, Math.round(window.innerWidth * 0.18))
    const expectedMax = Math.max(300, window.innerWidth - conversationMin)
    for (let step = 0; step < 40; step += 1) await user.keyboard('{ArrowLeft}')
    expect(layout.style.getPropertyValue('--sb-rail-w')).toBe(`${expectedMax}px`)
    expect(window.localStorage.getItem('anvil.superbot.railWidth')).toBe(String(expectedMax))

    // Width is a preference: it survives unmount and remount.
    view.unmount()
    renderAt()
    await openSidebar()
    const restoredLayout = screen.getByTestId('superbot-layout')
    expect(restoredLayout.style.getPropertyValue('--sb-rail-w')).toBe(`${expectedMax}px`)

    // The same shared separator works for the host-owned browser pane.
    await waitFor(() => expect(host.hasListener('anvil://browser-show')).toBe(true))
    await act(async () => {
      host.triggerEvent('anvil://browser-show', { url: 'https://example.test/page', tabId: 'tab-9' })
    })
    await screen.findByTestId('superbot-browser-pane')
    expect(restoredLayout).toHaveClass('has-browser')
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    const browserGrip = screen.getByTestId('superbot-rail-resizer')
    fireEvent.keyDown(browserGrip, { key: 'ArrowRight' })
    expect(restoredLayout.style.getPropertyValue('--sb-rail-w')).toBe(`${expectedMax - 24}px`)
    expect(window.localStorage.getItem('anvil.superbot.railWidth')).toBe(String(expectedMax - 24))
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
    const sidebar = await openSidebar()
    expect(sidebar).toHaveTextContent('Goals')
    expect(sidebar).toHaveTextContent('Schedules')
    expect(sidebar).toHaveTextContent('Approvals')
    expect(sidebar).toHaveTextContent('Persona')
    expect(sidebar).toHaveTextContent('Memory')
    expect(sidebar).toHaveTextContent('Subagents')
    expect(sidebar.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(await screen.findByTestId('superbot-schedule-sc-en')).toHaveTextContent('Standup reminder')
    await user.click(screen.getByTestId('superbot-side-tab-goals'))
    const goalsPanel = await screen.findByTestId('superbot-side-goals')
    expect(within(goalsPanel).getByTestId('superbot-side-goals-empty')).toHaveTextContent(
      'No long-term goals yet.',
    )
    expect(goalsPanel.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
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
    expect(within(memory).getByTestId('superbot-memory-edit-mem-en')).toHaveTextContent('Edit')
    expect(within(memory).getByTestId('superbot-memory-delete-mem-en')).toHaveTextContent('Delete')
    expect(memory.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    await user.click(screen.getByTestId('superbot-side-tab-agents'))
    expect(await screen.findByTestId('superbot-agents-unavailable')).toHaveTextContent(
      'This host version does not report subagent process data yet.',
    )
    expect(screen.getByTestId('superbot-side-agents').textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(screen.getByTestId('superbot-sidebar-toggle')).toHaveTextContent('Hide sidebar')
  })
})

async function openMemoryTab() {
  const user = userEvent.setup()
  renderAt()
  await openSidebar()
  await user.click(screen.getByTestId('superbot-side-tab-memory'))
  const panel = await screen.findByTestId('superbot-side-memory')
  return { user, panel }
}

describe('sidebar memory edit, delete and promote', () => {
  it('edits a memory row inline and applies the host overview', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
    })
    const { user, panel } = await openMemoryTab()
    const row = within(panel).getByTestId('superbot-memory-mem-u1')
    expect(within(row).queryByTestId('superbot-memory-promote-mem-u1')).toBeNull()
    await user.click(within(row).getByTestId('superbot-memory-edit-mem-u1'))

    const text = within(panel).getByTestId('superbot-memory-edit-text')
    expect(text).toHaveValue('回答先给结论，再补充理由。')
    expect(text).toHaveAttribute('maxlength', '500')
    const kind = within(panel).getByTestId('superbot-memory-edit-kind')
    expect(kind).toHaveValue('preference')

    await user.clear(text)
    await user.type(text, '回答先给结论，再列步骤。')
    await user.selectOptions(kind, 'workflow')
    await user.click(within(panel).getByTestId('superbot-memory-edit-save'))

    await waitFor(() => expect(host.commands('memory_update')).toHaveLength(1))
    expect(host.commands('memory_update')[0]?.args).toMatchObject({
      id: 'mem-u1',
      patch: { text: '回答先给结论，再列步骤。', kind: 'workflow' },
    })
    await waitFor(() => expect(within(panel).queryByTestId('superbot-memory-edit-text')).toBeNull())
    const updated = within(panel).getByTestId('superbot-memory-mem-u1')
    expect(updated).toHaveTextContent('回答先给结论，再列步骤。')
    expect(updated).toHaveAttribute('data-kind', 'workflow')
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 1 · 会话 1 · 启用 2',
    )
    expect(within(panel).queryByTestId('superbot-side-error')).toBeNull()
  })

  it('cancels inline editing without calling the host', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-edit-mem-u1'))
    const text = within(panel).getByTestId('superbot-memory-edit-text')
    await user.clear(text)
    await user.type(text, '不要保存')
    await user.click(within(panel).getByTestId('superbot-memory-edit-cancel'))

    expect(within(panel).queryByTestId('superbot-memory-edit-text')).toBeNull()
    expect(within(panel).getByTestId('superbot-memory-mem-u1')).toHaveTextContent(
      '回答先给结论，再补充理由。',
    )
    expect(host.commands('memory_update')).toHaveLength(0)
  })

  it('keeps save disabled when the edit text is empty or blank', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-edit-mem-u1'))
    const text = within(panel).getByTestId('superbot-memory-edit-text')
    const save = within(panel).getByTestId('superbot-memory-edit-save')
    expect(save).not.toBeDisabled()

    await user.clear(text)
    expect(save).toBeDisabled()
    fireEvent.change(text, { target: { value: '   ' } })
    expect(save).toBeDisabled()
    fireEvent.click(save)
    expect(host.commands('memory_update')).toHaveLength(0)
  })

  it('shows a safe error and keeps real state when an edit fails', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
      memoryUpdateFail: () =>
        JSON.stringify({ code: 'rejected', message: 'a memory needs some text' }),
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-edit-mem-u1'))
    const text = within(panel).getByTestId('superbot-memory-edit-text')
    await user.clear(text)
    await user.type(text, '保存失败')
    await user.click(within(panel).getByTestId('superbot-memory-edit-save'))

    const error = await within(panel).findByTestId('superbot-side-error')
    expect(error).toHaveTextContent('操作失败：rejected: a memory needs some text')
    expect(within(panel).getByTestId('superbot-memory-edit-text')).toHaveValue('保存失败')
    await user.click(within(panel).getByTestId('superbot-memory-edit-cancel'))
    expect(within(panel).getByTestId('superbot-memory-mem-u1')).toHaveTextContent(
      '回答先给结论，再补充理由。',
    )
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 1 · 会话 1 · 启用 2',
    )
    expect(host.commands('memory_update')).toHaveLength(1)
  })

  it('disables the editor while a save is in flight', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
      memoryUpdatePending: true,
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-edit-mem-u1'))
    const text = within(panel).getByTestId('superbot-memory-edit-text')
    await user.clear(text)
    await user.type(text, '保存中')
    await user.click(within(panel).getByTestId('superbot-memory-edit-save'))

    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-memory-edit-save')).toBeDisabled(),
    )
    expect(within(panel).getByTestId('superbot-memory-edit-cancel')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-memory-edit-text')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-memory-edit-kind')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-memory-edit-text')).toHaveValue('保存中')
    expect(panel).toHaveAttribute('aria-busy', 'true')
    expect(host.commands('memory_update')).toHaveLength(1)
  })

  it('deletes a memory row through the host and updates counts from the overview', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-delete-mem-u1'))

    await waitFor(() => expect(host.commands('memory_delete')).toHaveLength(1))
    expect(host.commands('memory_delete')[0]?.args).toMatchObject({ id: 'mem-u1' })
    await waitFor(() => expect(within(panel).queryByTestId('superbot-memory-mem-u1')).toBeNull())
    expect(within(panel).getByTestId('superbot-memory-mem-s1')).toBeInTheDocument()
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 0 · 会话 1 · 启用 1',
    )
    expect(host.commands('memory_update')).toHaveLength(0)
  })

  it('keeps the row and shows a safe error when delete fails', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
      memoryDeleteFail: () =>
        JSON.stringify({ code: 'not_found', message: 'memory "mem-u1" not found' }),
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-delete-mem-u1'))

    const error = await within(panel).findByTestId('superbot-side-error')
    expect(error).toHaveTextContent('操作失败：not_found: memory "mem-u1" not found')
    expect(within(panel).getByTestId('superbot-memory-mem-u1')).toBeInTheDocument()
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 1 · 会话 1 · 启用 2',
    )
    expect(host.commands('memory_delete')).toHaveLength(1)
  })

  it('disables memory actions while a request is in flight and keeps rows until the host answers', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
      memoryDeletePending: true,
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-delete-mem-u1'))

    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-memory-delete-mem-u1')).toBeDisabled(),
    )
    expect(within(panel).getByTestId('superbot-memory-edit-mem-u1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-memory-delete-mem-s1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-memory-promote-mem-s1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-memory-mem-u1')).toBeInTheDocument()
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 1 · 会话 1 · 启用 2',
    )
    expect(panel).toHaveAttribute('aria-busy', 'true')
    expect(host.commands('memory_delete')).toHaveLength(1)
  })

  it('promotes a session row to long-term memory and drops the session record', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
    })
    const { user, panel } = await openMemoryTab()
    const sessionRow = within(panel).getByTestId('superbot-memory-mem-s1')
    expect(within(sessionRow).getByTestId('superbot-memory-promote-mem-s1')).toBeInTheDocument()
    await user.click(within(sessionRow).getByTestId('superbot-memory-promote-mem-s1'))

    await waitFor(() => expect(host.commands('memory_save')).toHaveLength(1))
    await waitFor(() => expect(host.commands('memory_delete')).toHaveLength(1))
    expect(host.commands('memory_save')[0]?.args).toMatchObject({
      memory: { scope: 'user', kind: 'fact', text: '发布窗口定在周四晚八点。' },
    })
    expect(host.commands('memory_delete')[0]?.args).toMatchObject({ id: 'mem-s1' })
    const mutations = host.calls
      .filter((call) => call.command === 'memory_save' || call.command === 'memory_delete')
      .map((call) => call.command)
    expect(mutations).toEqual(['memory_save', 'memory_delete'])

    await waitFor(() => expect(within(panel).queryByTestId('superbot-memory-mem-s1')).toBeNull())
    const promoted = within(panel).getByTestId('superbot-memory-mem-2')
    expect(promoted).toHaveTextContent('发布窗口定在周四晚八点。')
    expect(promoted).toHaveAttribute('data-scope', 'user')
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 2 · 会话 0 · 启用 2',
    )
    expect(host.commands('memory_update')).toHaveLength(0)
  })

  it('keeps the session row and shows a safe error when promote save fails', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
      memorySaveFail: () =>
        JSON.stringify({ code: 'rejected', message: 'store is read-only' }),
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-promote-mem-s1'))

    const error = await within(panel).findByTestId('superbot-side-error')
    expect(error).toHaveTextContent('操作失败：rejected: store is read-only')
    expect(host.commands('memory_delete')).toHaveLength(0)
    expect(within(panel).getByTestId('superbot-memory-mem-s1')).toBeInTheDocument()
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 1 · 会话 1 · 启用 2',
    )
  })

  it('reconciles to the saved overview and reports failure when promote delete fails', async () => {
    const host = installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview(),
      memoryDeleteFail: () =>
        JSON.stringify({ code: 'not_found', message: 'memory "mem-s1" not found' }),
    })
    const { user, panel } = await openMemoryTab()
    await user.click(within(panel).getByTestId('superbot-memory-promote-mem-s1'))

    const error = await within(panel).findByTestId('superbot-side-error')
    expect(error).toHaveTextContent('操作失败：not_found: memory "mem-s1" not found')
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
        '长期 2 · 会话 1 · 启用 3',
      ),
    )
    // The saved row is real host state; the session row stays until delete succeeds.
    expect(within(panel).getByTestId('superbot-memory-mem-2')).toHaveTextContent(
      '发布窗口定在周四晚八点。',
    )
    expect(within(panel).getByTestId('superbot-memory-mem-s1')).toBeInTheDocument()
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-memory-promote-mem-s1')).not.toBeDisabled(),
    )
    expect(host.commands('memory_save')).toHaveLength(1)
    expect(host.commands('memory_delete')).toHaveLength(1)
  })

  it('keeps the six-row memory cap and recomputes the truncated count from host state', async () => {
    const userRows = Array.from({ length: 5 }, (_, index) =>
      memoryRow({ id: `mem-u${index + 1}`, text: `长期记忆 ${index + 1}` }),
    )
    const sessionRows = Array.from({ length: 3 }, (_, index) =>
      memoryRow({
        id: `mem-s${index + 1}`,
        scope: 'session',
        sessionId: 's1',
        kind: 'conclusion' as unknown as MemoryRow['kind'],
        text: `会话结论 ${index + 1}`,
        source: 'session',
      }),
    )
    installHost({
      snapshot: baseSnapshot(),
      schedules: scheduleView([]),
      memory: memoryOverview({
        user: userRows,
        session: sessionRows,
        counts: { user: 5, session: 3, enabled: 8 },
      }),
    })
    const { user, panel } = await openMemoryTab()
    expect(within(panel).getAllByRole('listitem')).toHaveLength(6)
    expect(within(panel).getByTestId('superbot-side-memory-more')).toHaveTextContent('还有 2 条')

    await user.click(within(panel).getByTestId('superbot-memory-delete-mem-u1'))
    await waitFor(() => expect(within(panel).queryByTestId('superbot-memory-mem-u1')).toBeNull())
    expect(within(panel).getAllByRole('listitem')).toHaveLength(6)
    expect(within(panel).getByTestId('superbot-side-memory-counts')).toHaveTextContent(
      '长期 4 · 会话 3 · 启用 7',
    )
    expect(within(panel).getByTestId('superbot-side-memory-more')).toHaveTextContent('还有 1 条')
  })
})

async function openGoalsTab(goals: SuperbotGoal[], options: Partial<HostOptions> = {}) {
  const host = installHost({
    snapshot: baseSnapshot({ goals }),
    schedules: scheduleView([]),
    ...options,
  })
  const user = userEvent.setup()
  renderAt()
  await openSidebar()
  await user.click(screen.getByTestId('superbot-side-tab-goals'))
  const panel = await screen.findByTestId('superbot-side-goals')
  return { host, user, panel }
}

describe('sidebar goals panel', () => {
  it('renders goal status, progress, description and steps from the snapshot', async () => {
    const { panel } = await openGoalsTab([
      goal({
        id: 'goal-1',
        title: '上线目标面板',
        description: '展示目标与步骤。',
        status: 'active',
        steps: [
          { text: '梳理需求', status: 'completed' },
          { text: '实现界面', status: 'active' },
          { text: '跳过旧方案', status: 'skipped' },
          { text: '补充测试', status: 'pending' },
        ],
      }),
      goal({
        id: 'goal-2',
        title: '已结束目标',
        description: '',
        status: 'completed',
        steps: [{ text: '全部完成', status: 'completed' }],
        progress: { completed: 1, total: 1, percent: 100 },
      }),
    ])

    expect(within(panel).queryByTestId('superbot-side-goals-empty')).toBeNull()
    const first = within(panel).getByTestId('superbot-goal-goal-1')
    expect(first).toHaveAttribute('data-status', 'active')
    expect(within(first).getByTestId('superbot-goal-status-goal-1')).toHaveTextContent('进行中')
    expect(first).toHaveTextContent('上线目标面板')
    expect(first).toHaveTextContent('展示目标与步骤。')
    expect(within(first).getByTestId('superbot-goal-progress-goal-1')).toHaveTextContent(
      '1/4 步 · 25%',
    )
    const bar = within(first).getByTestId('superbot-goal-progress-bar-goal-1')
    expect(bar).toHaveAttribute('role', 'progressbar')
    expect(bar).toHaveAttribute('aria-valuenow', '25')
    expect(bar).toHaveAttribute('aria-valuemax', '100')

    const steps = within(first).getByTestId('superbot-goal-steps-goal-1')
    const step0 = within(steps).getByTestId('superbot-goal-step-goal-1-0')
    expect(step0).toHaveAttribute('data-status', 'completed')
    expect(step0).toHaveAttribute('aria-pressed', 'true')
    expect(step0).toHaveTextContent('梳理需求')
    expect(step0).toHaveTextContent('已完成')
    const step1 = within(steps).getByTestId('superbot-goal-step-goal-1-1')
    expect(step1).toHaveAttribute('data-status', 'active')
    expect(step1).toHaveAttribute('aria-pressed', 'false')
    expect(step1).toHaveTextContent('实现界面')
    expect(step1).toHaveTextContent('进行中')
    const step2 = within(steps).getByTestId('superbot-goal-step-goal-1-2')
    expect(step2).toHaveAttribute('data-status', 'skipped')
    expect(step2).toHaveTextContent('已跳过')
    const step3 = within(steps).getByTestId('superbot-goal-step-goal-1-3')
    expect(step3).toHaveAttribute('data-status', 'pending')
    expect(step3).toHaveTextContent('待办')

    const second = within(panel).getByTestId('superbot-goal-goal-2')
    expect(second).toHaveAttribute('data-status', 'completed')
    expect(within(second).getByTestId('superbot-goal-status-goal-2')).toHaveTextContent('已完成')
    expect(within(second).getByTestId('superbot-goal-progress-goal-2')).toHaveTextContent(
      '1/1 步 · 100%',
    )
    expect(within(second).queryByTestId('superbot-goal-toggle-goal-2')).toBeNull()
    expect(within(second).queryByTestId('superbot-goal-complete-goal-2')).toBeNull()
    expect(within(second).getByTestId('superbot-goal-delete-goal-2')).toBeInTheDocument()
    expect(within(second).getByTestId('superbot-goal-step-goal-2-0')).toBeDisabled()
  })

  it('shows an empty state when the snapshot has no goals', async () => {
    const { panel } = await openGoalsTab([])
    expect(within(panel).getByTestId('superbot-side-goals-empty')).toHaveTextContent(
      '还没有长期目标。',
    )
    expect(within(panel).queryByRole('listitem')).toBeNull()
  })

  it('sends exact pause, resume, complete and delete commands and applies host snapshots', async () => {
    const { host, user, panel } = await openGoalsTab([goal({ id: 'goal-1', status: 'active' })])
    const updates = () => host.commandCalls().filter((call) => call.type === 'goal_update')
    const deletes = () => host.commandCalls().filter((call) => call.type === 'goal_delete')

    await user.click(within(panel).getByTestId('superbot-goal-toggle-goal-1'))
    await waitFor(() => expect(updates()).toHaveLength(1))
    expect(updates()[0]).toEqual({ type: 'goal_update', id: 'goal-1', status: 'paused' })
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-goal-status-goal-1')).toHaveTextContent('已暂停'),
    )
    expect(within(panel).getByTestId('superbot-goal-toggle-goal-1')).toHaveTextContent('继续')

    await user.click(within(panel).getByTestId('superbot-goal-toggle-goal-1'))
    await waitFor(() => expect(updates()).toHaveLength(2))
    expect(updates()[1]).toEqual({ type: 'goal_update', id: 'goal-1', status: 'active' })
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-goal-status-goal-1')).toHaveTextContent('进行中'),
    )
    expect(within(panel).getByTestId('superbot-goal-toggle-goal-1')).toHaveTextContent('暂停')

    await user.click(within(panel).getByTestId('superbot-goal-complete-goal-1'))
    await waitFor(() => expect(updates()).toHaveLength(3))
    expect(updates()[2]).toEqual({ type: 'goal_update', id: 'goal-1', status: 'completed' })
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-goal-status-goal-1')).toHaveTextContent('已完成'),
    )
    expect(within(panel).queryByTestId('superbot-goal-toggle-goal-1')).toBeNull()
    expect(within(panel).queryByTestId('superbot-goal-complete-goal-1')).toBeNull()

    await user.click(within(panel).getByTestId('superbot-goal-delete-goal-1'))
    await waitFor(() => expect(deletes()).toHaveLength(1))
    expect(deletes()[0]).toEqual({ type: 'goal_delete', id: 'goal-1' })
    await waitFor(() => expect(within(panel).queryByTestId('superbot-goal-goal-1')).toBeNull())
    expect(within(panel).getByTestId('superbot-side-goals-empty')).toBeInTheDocument()
  })

  it('toggles one step and sends the complete steps array preserving other statuses', async () => {
    const { host, user, panel } = await openGoalsTab([
      goal({
        id: 'goal-1',
        steps: [
          { text: '步骤 A', status: 'completed' },
          { text: '步骤 B', status: 'active' },
          { text: '步骤 C', status: 'skipped' },
          { text: '步骤 D', status: 'pending' },
        ],
      }),
    ])
    const updates = () => host.commandCalls().filter((call) => call.type === 'goal_update')

    await user.click(within(panel).getByTestId('superbot-goal-step-goal-1-0'))
    await waitFor(() => expect(updates()).toHaveLength(1))
    expect(updates()[0]).toEqual({
      type: 'goal_update',
      id: 'goal-1',
      steps: [
        { text: '步骤 A', status: 'pending' },
        { text: '步骤 B', status: 'active' },
        { text: '步骤 C', status: 'skipped' },
        { text: '步骤 D', status: 'pending' },
      ],
    })
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-goal-step-goal-1-0')).toHaveAttribute(
        'data-status',
        'pending',
      ),
    )
    expect(within(panel).getByTestId('superbot-goal-progress-goal-1')).toHaveTextContent(
      '0/4 步 · 0%',
    )
    expect(within(panel).getByTestId('superbot-goal-progress-bar-goal-1')).toHaveAttribute(
      'aria-valuenow',
      '0',
    )

    await user.click(within(panel).getByTestId('superbot-goal-step-goal-1-1'))
    await waitFor(() => expect(updates()).toHaveLength(2))
    expect(updates()[1]).toEqual({
      type: 'goal_update',
      id: 'goal-1',
      steps: [
        { text: '步骤 A', status: 'pending' },
        { text: '步骤 B', status: 'completed' },
        { text: '步骤 C', status: 'skipped' },
        { text: '步骤 D', status: 'pending' },
      ],
    })
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-goal-step-goal-1-1')).toHaveAttribute(
        'data-status',
        'completed',
      ),
    )
    expect(within(panel).getByTestId('superbot-goal-progress-goal-1')).toHaveTextContent(
      '1/4 步 · 25%',
    )
  })

  it('shows a safe error inside the goals panel and keeps the host snapshot when an action fails', async () => {
    const { host, user, panel } = await openGoalsTab(
      [
        goal({
          id: 'goal-1',
          title: '保密标题',
          description: '内部说明不应出现在错误里',
        }),
      ],
      { goalFail: () => 'superbot: 目标不存在' },
    )

    await user.click(within(panel).getByTestId('superbot-goal-complete-goal-1'))
    const error = await within(panel).findByTestId('superbot-side-goals-error')
    expect(error).toHaveTextContent('操作失败：superbot: 目标不存在')
    expect(error.textContent ?? '').not.toContain('内部说明')
    expect(error.textContent ?? '').not.toContain('保密标题')
    expect(within(panel).getByTestId('superbot-goal-status-goal-1')).toHaveTextContent('进行中')
    expect(within(panel).getByTestId('superbot-goal-complete-goal-1')).not.toBeDisabled()
    expect(host.commandCalls().filter((call) => call.type === 'goal_update')).toHaveLength(1)
  })

  it('disables the goal controls while its request is pending without optimistic status', async () => {
    const host = installHost({
      snapshot: baseSnapshot({
        goals: [goal({ id: 'goal-1' }), goal({ id: 'goal-2', title: '另一个目标' })],
      }),
      schedules: scheduleView([]),
      goalPending: true,
    })
    renderAt()
    const user = userEvent.setup()
    await openSidebar()
    await user.click(screen.getByTestId('superbot-side-tab-goals'))
    const panel = await screen.findByTestId('superbot-side-goals')

    const toggle = within(panel).getByTestId('superbot-goal-toggle-goal-1')
    fireEvent.click(toggle)
    fireEvent.click(toggle)
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-goal-toggle-goal-1')).toBeDisabled(),
    )
    expect(within(panel).getByTestId('superbot-goal-complete-goal-1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-goal-delete-goal-1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-goal-step-goal-1-0')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-goal-step-goal-1-1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-goal-delete-goal-2')).not.toBeDisabled()
    expect(panel).toHaveAttribute('aria-busy', 'true')
    // No optimistic status flip: the host snapshot is still active.
    expect(within(panel).getByTestId('superbot-goal-status-goal-1')).toHaveTextContent('进行中')
    expect(host.commandCalls().filter((call) => call.type === 'goal_update')).toHaveLength(1)
  })
})
