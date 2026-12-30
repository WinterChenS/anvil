import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { emptySuperbotContext, parseSuperbotSnapshot, type SuperbotCommand, type SuperbotSnapshot } from '../client'
import { PREF_SUPERBOT_TASK_DEBUG, writeBoolPreference } from '../../../preferences/flags'
import { ACTIVITY_THROTTLE_MS } from '../SuperbotPage'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function disabledSnapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: false,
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
    capabilities: { version: 1, actions: [], capabilities: [] },
    ...overrides,
  }
}

function liveTask(overrides: Partial<SuperbotSnapshot['tasks'][number]> = {}) {
  return {
    id: 'task-1',
    kind: 'browser' as const,
    title: '查价',
    status: 'running',
    detail: '正在读取页面',
    ...overrides,
  }
}

function applyHostCommand(state: SuperbotSnapshot, request: SuperbotCommand): SuperbotSnapshot {
  switch (request.type) {
    case 'configure': {
      const enabled = request.enabled ?? state.enabled
      const proactive = request.proactive ?? state.proactive
      const proactiveAutoReply = request.proactiveAutoReply ?? state.proactiveAutoReply
      const idleMinutes = request.idleMinutes ?? state.idleMinutes
      if (!enabled) {
        return {
          ...state,
          enabled,
          proactive,
          proactiveAutoReply,
          idleMinutes,
          busy: false,
          approvals: [],
          tasks: state.tasks.map((task) =>
            ['queued', 'running', 'awaiting_approval'].includes(task.status)
              ? { ...task, status: 'stopped', detail: '已停止' }
              : task,
          ),
        }
      }
      return { ...state, enabled, proactive, proactiveAutoReply, idleMinutes }
    }
    case 'send':
      return {
        ...state,
        messages: [
          ...state.messages,
          { id: `msg-${state.messages.length + 1}`, role: 'user', text: request.text, at: Date.now() },
        ],
      }
    case 'stop': {
      const live = ['queued', 'running', 'awaiting_approval']
      return {
        ...state,
        tasks: state.tasks.map((task) =>
          (request.taskId === undefined || task.id === request.taskId) && live.includes(task.status)
            ? { ...task, status: 'stopped', detail: '已停止' }
            : task,
        ),
      }
    }
    case 'handoff':
      return {
        ...state,
        tasks: state.tasks.map((task) =>
          task.id === request.taskId ? { ...task, status: 'handoff', detail: '等待接管' } : task,
        ),
      }
    case 'decide': {
      const remaining = state.approvals.filter((approval) => approval.id !== request.id)
      return {
        ...state,
        approvals: remaining,
        tasks: state.tasks.map((task) => {
          if (task.status !== 'awaiting_approval') return task
          return {
            ...task,
            status: request.approve ? 'completed' : 'stopped',
            detail: request.approve ? '已完成' : '用户拒绝',
          }
        }),
      }
    }
    case 'choose_pending':
    case 'steer':
    case 'activity':
    case 'goal_update':
    case 'goal_delete':
    case 'visible':
      return state
  }
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  snapshotPending?: boolean
  failSnapshot?: () => string | null
  failCommand?: (request: SuperbotCommand) => string | null
  onCommand?: (request: SuperbotCommand, current: SuperbotSnapshot) => SuperbotSnapshot
  browserTabsState?: { tabs: unknown[]; activeId: string | null; open: boolean; port: number }
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? disabledSnapshot())
  let snapshotCalls = 0
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let callbackSeq = 0

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (command === 'plugin:event|listen') {
      const id = Number(args?.handler)
      const event = String(args?.event ?? '')
      const callback = callbacks.get(id)
      if (callback) listeners.set(event, callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'superbot_snapshot') {
      snapshotCalls += 1
      if (options.snapshotPending) return new Promise<never>(() => undefined)
      const failure = options.failSnapshot?.()
      if (failure) throw new Error(failure)
      return clone(current)
    }
    if (command === 'superbot_command') {
      const request = args?.request as SuperbotCommand
      const failure = options.failCommand?.(request)
      if (failure) throw new Error(failure)
      current = clone(options.onCommand?.(request, clone(current)) ?? applyHostCommand(current, request))
      return clone(current)
    }
    if (command === 'browser_tabs') {
      return options.browserTabsState ? clone(options.browserTabsState) : null
    }
    return null
  })

  const internals = {
    invoke,
    transformCallback: (callback: (event: unknown) => void) => {
      callbackSeq += 1
      callbacks.set(callbackSeq, callback)
      return callbackSeq
    },
  } as unknown as TauriInternals

  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals,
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
    snapshotCalls: () => snapshotCalls,
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
    triggerChanged(payload: unknown = { changed: true }) {
      this.triggerEvent('anvil://superbot-changed', payload)
    },
    triggerEvent(event: string, payload: unknown = {}) {
      const listener = listeners.get(event)
      if (!listener) throw new Error(`${event} listener is not registered`)
      listener({ event, id: 0, payload })
    },
    listenerCount: (event = 'anvil://superbot-changed') => (listeners.has(event) ? 1 : 0),
  }
}

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

async function flushLazy() {
  for (let index = 0; index < 40; index += 1) {
    await act(async () => {
      await Promise.resolve()
    })
    if (screen.queryByTestId('superbot-page')) return
  }
  await screen.findByTestId('superbot-page')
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

describe('super bot disabled and error states', () => {
  it('shows a disabled welcome state for an explicitly disabled host without polling or writing', async () => {
    const host = installHost()
    renderAt()

    const page = await screen.findByTestId('superbot-page')
    const disabled = await screen.findByTestId('superbot-disabled')
    expect(page).toHaveAttribute('data-enabled', 'false')
    expect(page).toHaveAttribute('data-state', 'disabled')
    expect(screen.getByTestId('page-marker')).toHaveTextContent('SUPERBOT timeline · /superbot')
    expect(screen.getByRole('heading', { level: 1, name: 'Anvi' })).toBeInTheDocument()
    expect(disabled).toHaveTextContent('Anvi 未启用')
    expect(disabled).toHaveTextContent('启用后才会启动本机 Pi')
    expect(disabled).not.toHaveTextContent('默认')
    expect(screen.getByTestId('superbot-welcome')).toHaveAttribute('data-mode', 'disabled')
    expect(screen.getByTestId('superbot-enable-cta')).toHaveTextContent('启用并开始对话')
    expect(screen.getByRole('region', { name: '时间线' })).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-timeline-empty')).toBeNull()

    // Run settings moved to 设置 → Anvi; the page keeps only live controls.
    const topbar = screen.getByTestId('superbot-topbar')
    expect(within(topbar).getByTestId('superbot-sidebar-toggle')).toBeInTheDocument()
    expect(within(topbar).queryByTestId('superbot-enable-toggle')).toBeNull()
    expect(within(topbar).queryByTestId('superbot-settings-toggle')).toBeNull()
    expect(within(topbar).queryByTestId('superbot-presence')).toBeNull()
    expect(screen.queryByTestId('superbot-settings-popover')).toBeNull()
    expect(screen.queryByTestId('superbot-context-bar')).toBeNull()
    expect(screen.queryByTestId('superbot-compact')).toBeNull()

    expect(screen.getByTestId('superbot-send')).toBeDisabled()
    expect(screen.getByTestId('superbot-send-hint')).toHaveTextContent('启用后才能发送')
    expect(page.textContent ?? '').not.toMatch(/superbot\.[a-z]/)
    expect(host.snapshotCalls()).toBe(1)
    expect(host.commandCalls()).toEqual([])
    expect(host.listenerCount()).toBe(1)

    await act(async () => {
      await new Promise((resolve) => window.setTimeout(resolve, 60))
    })
    expect(host.snapshotCalls()).toBe(1)
    expect(host.commandCalls()).toEqual([])
  })

  it('explains the loading state while the first read is in flight', async () => {
    const host = installHost({ snapshotPending: true })
    const view = renderAt()
    const loading = await screen.findByTestId('superbot-loading')
    expect(loading).toHaveTextContent('正在读取 Anvi 状态…')
    expect(screen.getByTestId('superbot-page')).toHaveAttribute('data-state', 'loading')
    expect(screen.queryByTestId('superbot-disabled')).toBeNull()
    expect(screen.queryByTestId('superbot-error')).toBeNull()
    expect(host.snapshotCalls()).toBe(1)
    view.unmount()
  })

  it('reports a missing desktop host instead of a false empty state', async () => {
    renderAt()
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('未连接桌面宿主')
    expect(screen.getByTestId('superbot-page')).toHaveAttribute('data-state', 'error')
    expect(screen.queryByTestId('superbot-disabled')).toBeNull()
    expect(screen.queryByTestId('superbot-timeline-empty')).toBeNull()
  })

  it('surfaces a failed snapshot read and recovers only on explicit retry', async () => {
    let fail = true
    const host = installHost({
      snapshot: disabledSnapshot(),
      failSnapshot: () => (fail ? 'ledger unavailable' : null),
    })
    renderAt()
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('读取 Anvi 状态失败：ledger unavailable')
    expect(screen.queryByTestId('superbot-timeline-empty')).toBeNull()
    expect(screen.queryByTestId('superbot-disabled')).toBeNull()
    expect(host.snapshotCalls()).toBe(1)

    fail = false
    await userEvent.click(screen.getByRole('button', { name: '重试' }))
    await waitFor(() => expect(screen.getByTestId('superbot-disabled')).toBeInTheDocument())
    expect(screen.queryByRole('alert')).toBeNull()
    expect(host.snapshotCalls()).toBe(2)
  })

  it('treats a malformed snapshot as a visible read failure', async () => {
    installHost({
      snapshot: { ...disabledSnapshot(), enabled: 'yes' as unknown as boolean },
    })
    renderAt()
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('读取 Anvi 状态失败')
  })
})

describe('enable and configuration', () => {
  it('enables from the disabled welcome CTA and keeps existing records', async () => {
    const host = installHost({
      snapshot: disabledSnapshot({
        messages: [{ id: 'm1', role: 'assistant', text: '旧的记录', at: 1000 }],
        tasks: [
          liveTask({
            id: 'task-old',
            status: 'completed',
            detail: '完成',
            attachments: [
              {
                kind: 'file',
                name: 'old-report.pdf',
                path: '/tmp/anvil-project/old-report.pdf',
                typeLabel: 'PDF',
                bytes: 1024,
              },
            ],
          }),
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-disabled')

    expect(screen.queryByTestId('superbot-settings-toggle')).toBeNull()
    expect(screen.queryByTestId('superbot-enable-toggle')).toBeNull()
    expect(screen.queryByRole('button', { name: '停用 Anvi' })).toBeNull()

    await user.click(screen.getByTestId('superbot-enable-cta'))
    await waitFor(() => expect(host.commandCalls()[0]).toEqual({ type: 'configure', enabled: true }))
    await waitFor(() => expect(screen.queryByTestId('superbot-disabled')).toBeNull())
    expect(screen.getByTestId('superbot-message-m1')).toHaveTextContent('旧的记录')
    expect(screen.queryByTestId('superbot-task-task-old')).toBeNull()
    expect(screen.getByTestId('superbot-attachment-file-task-old-0')).toHaveTextContent(
      'old-report.pdf',
    )
    // Disabling runs from 设置 → Anvi; no page-topbar toggle remains.
    expect(screen.queryByRole('button', { name: '停用 Anvi' })).toBeNull()
  })

  it('parses legacy snapshots without proactiveAutoReply as off', () => {
    const legacy = { ...disabledSnapshot() } as Record<string, unknown>
    delete legacy.proactiveAutoReply
    expect(parseSuperbotSnapshot(legacy).proactiveAutoReply).toBe(false)
    expect(parseSuperbotSnapshot({ ...legacy, proactiveAutoReply: true }).proactiveAutoReply).toBe(true)
    expect(() => parseSuperbotSnapshot({ ...legacy, proactiveAutoReply: 'yes' })).toThrow(
      /proactiveAutoReply/,
    )
  })

  it('refetches the snapshot on invalidation and ignores the event payload', async () => {
    const host = installHost({ snapshot: disabledSnapshot() })
    renderAt()
    await screen.findByTestId('superbot-disabled')

    host.setSnapshot(
      disabledSnapshot({
        enabled: true,
        messages: [{ id: 'm2', role: 'assistant', text: '宿主状态已变化', at: 2000 }],
      }),
    )
    await act(async () => {
      host.triggerChanged({ text: '伪造的业务结果', messages: [{ text: '不应显示' }] })
    })
    await waitFor(() => expect(screen.getByTestId('superbot-message-m2')).toHaveTextContent('宿主状态已变化'))
    expect(screen.queryByText('不应显示')).toBeNull()
    expect(screen.queryByText('伪造的业务结果')).toBeNull()
    expect(host.snapshotCalls()).toBe(2)
  })
})

describe('timeline and task interaction', () => {
  it('renders one chronological timeline for all four roles without internal fields', async () => {
    const raw = disabledSnapshot({
      enabled: true,
      messages: [
        { id: 'm1', role: 'user', text: '查两个站点的报价', at: 1_000 },
        { id: 'm2', role: 'assistant', text: '已拆分任务', at: 2_000 },
        { id: 'm3', role: 'followup', text: '待决策：是否含税', at: 3_000 },
        { id: 'm4', role: 'system', text: 'superbot: 模型推理失败', at: 4_000 },
      ],
    })
    ;(raw.messages[1] as unknown as Record<string, unknown>).thinking = 'SECRET_THINKING'
    ;(raw.messages[1] as unknown as Record<string, unknown>).instructions = 'SECRET_INSTRUCTION'
    installHost({ snapshot: raw })
    renderAt()

    const timeline = await screen.findByTestId('superbot-timeline')
    const rows = within(timeline).getAllByRole('listitem')
    expect(rows.map((row) => row.getAttribute('data-role'))).toEqual([
      'user',
      'assistant',
      'followup',
      'system',
    ])
    expect(rows[0]).toHaveTextContent('你')
    expect(rows[1]).toHaveTextContent('Anvi')
    expect(rows[2]).toHaveClass('sb-message-assistant')
    expect(within(rows[2]).getByText('主动跟进')).toHaveClass('sb-sr-only')
    expect(rows[3]).toHaveTextContent('系统')
    expect(timeline).toHaveTextContent('待决策：是否含税')
    expect(timeline.textContent).not.toContain('SECRET_THINKING')
    expect(timeline.textContent).not.toContain('SECRET_INSTRUCTION')
  })

  it('renders a proactive follow-up with the ordinary assistant reply layout and no badge', async () => {
    installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        messages: [
          { id: 'm1', role: 'user', text: '查两个站点的报价', at: 1_000 },
          { id: 'm2', role: 'assistant', text: '已拆分任务', at: 2_000 },
          { id: 'm3', role: 'followup', text: '待决策：是否含税', at: 3_000 },
        ],
      }),
    })
    renderAt()

    const assistantRow = await screen.findByTestId('superbot-message-m2')
    const followupRow = screen.getByTestId('superbot-message-m3')
    expect(followupRow).toHaveAttribute('data-role', 'followup')
    expect(followupRow).toHaveClass('sb-message-assistant')
    expect(followupRow).not.toHaveClass('sb-message-followup')
    expect(followupRow.querySelector('.sb-role')).toHaveClass('sb-sr-only')
    expect(followupRow.querySelector('time')).toHaveClass('sb-sr-only')
    const followupBubble = followupRow.querySelector('.sb-bubble-assistant') as HTMLElement
    expect(followupBubble).not.toBeNull()
    expect(followupRow.querySelector('.sb-bubble-followup')).toBeNull()
    expect(followupRow.querySelector('.sb-followup-badge')).toBeNull()
    expect(followupBubble).toHaveTextContent('待决策：是否含税')
    expect(within(followupBubble).queryByText('主动跟进')).toBeNull()
    const assistantBubble = assistantRow.querySelector('.sb-bubble-assistant') as HTMLElement
    expect(followupBubble.className).toBe(assistantBubble.className)
    expect(followupRow.querySelector('.sb-message-more')).not.toBeNull()
  })

  it('keeps the composer available while busy, sends text and reports send failures without retry', async () => {
    let failSend = true
    const host = installHost({
      snapshot: disabledSnapshot({ enabled: true, busy: true }),
      failCommand: (request) => (request.type === 'send' && failSend ? 'send refused' : null),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-page')

    const composer = screen.getByRole('textbox', { name: '给 Anvi 的消息' })
    expect(composer).toBeEnabled()
    await user.type(composer, '继续查价')
    await user.click(screen.getByTestId('superbot-send'))

    const alert = await screen.findByTestId('superbot-action-error')
    expect(alert).toHaveTextContent('send refused')
    expect(composer).toHaveValue('继续查价')
    expect(host.commandCalls().filter((call) => call.type === 'send')).toHaveLength(1)

    failSend = false
    await user.click(screen.getByTestId('superbot-send'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-message-msg-1')).toHaveTextContent('继续查价'),
    )
    expect(composer).toHaveValue('')
    expect(host.commandCalls().filter((call) => call.type === 'send')).toHaveLength(2)
  })

  it('shows plan, progress, status and tabId in debug mode; folds the plan; steers, hands off, stops and stops all', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        tasks: [
          liveTask({
            id: 't1',
            title: '查价',
            status: 'running',
            detail: '读取第二个站点',
            plan: ['打开站点 A', '读取含税价'],
            step: 2,
            tabId: 'tab-7',
          }),
          {
            id: 't2',
            kind: 'browser',
            title: '备用任务',
            status: 'queued',
            detail: '等待开始',
          },
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-task-t1')

    const card = screen.getByTestId('superbot-task-t1')
    expect(within(card).getByText('查价')).toBeInTheDocument()
    expect(within(card).getByText('运行中')).toBeInTheDocument()
    expect(within(card).getByText('浏览器')).toBeInTheDocument()
    expect(within(card).getByText('步骤 2 / 2')).toBeInTheDocument()
    expect(within(card).getByText('标签 tab-7')).toBeInTheDocument()
    expect(within(card).getByText('读取第二个站点')).toBeInTheDocument()

    const planToggle = within(card).getByRole('button', { name: '查看计划（2 步）' })
    expect(planToggle).toHaveAttribute('aria-expanded', 'false')
    expect(within(card).queryByText('打开站点 A')).toBeNull()
    await user.click(planToggle)
    expect(planToggle).toHaveAttribute('aria-expanded', 'true')
    expect(within(card).getByText('打开站点 A')).toBeInTheDocument()
    expect(within(card).getByText('读取含税价')).toBeInTheDocument()
    await user.click(planToggle)
    expect(within(card).queryByText('打开站点 A')).toBeNull()

    await user.type(within(card).getByTestId('superbot-steer-input-t1'), '只看含税价')
    await user.click(within(card).getByTestId('superbot-steer-t1'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'steer',
        taskId: 't1',
        text: '只看含税价',
      }),
    )
    expect(within(card).getByTestId('superbot-steer-input-t1')).toHaveValue('')

    await user.click(within(card).getByTestId('superbot-handoff-t1'))
    await waitFor(() => expect(host.commandCalls()).toContainEqual({ type: 'handoff', taskId: 't1' }))
    // Stop-all was removed from the topbar; the live debug card keeps its own stop.
    expect(screen.queryByTestId('superbot-stop-all')).toBeNull()
    const second = screen.getByTestId('superbot-task-t2')
    await user.click(within(second).getByTestId('superbot-stop-t2'))
    await waitFor(() => expect(host.commandCalls()).toContainEqual({ type: 'stop', taskId: 't2' }))
    await waitFor(() => expect(screen.getByTestId('superbot-task-t2')).toHaveTextContent('已停止'))
  })

  it('hides all task cards by default while rich attachments stay visible, and restores full debug cards', async () => {
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        tasks: [
          liveTask({
            id: 't1',
            title: '查价任务',
            status: 'running',
            detail: '读取第二个站点',
            plan: ['打开站点 A', '读取含税价'],
            step: 2,
            tabId: 'tab-7',
            attachments: [
              {
                kind: 'file',
                name: 'report.pdf',
                path: '/tmp/anvil-project/out/report.pdf',
                typeLabel: 'PDF',
                bytes: 2048,
              },
              { kind: 'schedule', scheduleId: 'sc-1', name: '每日站会提醒' },
              {
                kind: 'credential_request',
                requestId: 'req-1',
                site: 'https://accounts.google.com',
                displaySite: 'accounts.google.com',
                fields: [
                  { key: 'email', type: 'email', label: '邮箱', required: true, secret: false },
                ],
                createdAt: 1_767_578_400_000,
                resolvedAt: null,
              },
            ],
            createdAt: 1000,
          }),
          {
            id: 't2',
            kind: 'action',
            title: '动作 read_session',
            status: 'failed',
            detail: 'interrupted by restart',
          },
        ],
      }),
    })
    renderAt()
    const cards = await screen.findByTestId('superbot-task-attachments-t1')
    expect(window.localStorage.getItem(PREF_SUPERBOT_TASK_DEBUG)).toBeNull()
    // Debug OFF: no task card shell, header, status, detail, plan, steer or buttons.
    expect(screen.queryByTestId('superbot-task-t1')).toBeNull()
    expect(screen.queryByTestId('superbot-task-t2')).toBeNull()
    expect(screen.queryByText('查价任务')).toBeNull()
    expect(screen.queryByText('运行中')).toBeNull()
    expect(screen.queryByText('读取第二个站点')).toBeNull()
    expect(screen.queryByText('interrupted by restart')).toBeNull()
    expect(screen.queryByTestId('superbot-task-progress-t1')).toBeNull()
    expect(screen.queryByTestId('superbot-task-tab-t1')).toBeNull()
    expect(screen.queryByTestId('superbot-plan-toggle-t1')).toBeNull()
    expect(screen.queryByTestId('superbot-steer-input-t1')).toBeNull()
    expect(screen.queryByTestId('superbot-handoff-t1')).toBeNull()
    expect(screen.queryByTestId('superbot-stop-t1')).toBeNull()
    // Rich attachment cards stay visible without the task debug shell.
    expect(within(cards).getByTestId('superbot-attachment-file-t1-0')).toHaveTextContent('report.pdf')
    expect(within(cards).getByTestId('superbot-attachment-schedule-sc-1')).toHaveTextContent(
      '每日站会提醒',
    )
    expect(within(cards).getByTestId('superbot-attachment-credential-t1-2')).toHaveTextContent(
      'accounts.google.com',
    )

    // Turning the Settings preference on restores the full debug card and the
    // generic failed task, including the restart-interrupted explanation.
    act(() => {
      writeBoolPreference(PREF_SUPERBOT_TASK_DEBUG, true)
    })
    expect(window.localStorage.getItem(PREF_SUPERBOT_TASK_DEBUG)).toBe('1')
    const card = await screen.findByTestId('superbot-task-t1')
    expect(card).toHaveAttribute('data-debug', 'true')
    expect(within(card).getByText('查价任务')).toBeInTheDocument()
    expect(within(card).getByText('运行中')).toBeInTheDocument()
    expect(within(card).getByText('读取第二个站点')).toBeInTheDocument()
    expect(within(card).getByTestId('superbot-task-progress-t1')).toHaveTextContent('步骤 2 / 2')
    expect(within(card).getByTestId('superbot-task-tab-t1')).toHaveTextContent('标签 tab-7')
    expect(within(card).getByTestId('superbot-plan-toggle-t1')).toHaveTextContent('查看计划（2 步）')
    expect(within(card).getByTestId('superbot-steer-input-t1')).toBeInTheDocument()
    expect(within(card).getByTestId('superbot-attachment-credential-t1-2')).toBeInTheDocument()
    expect(within(card).getByTestId('superbot-handoff-t1')).toBeInTheDocument()
    expect(within(card).getByTestId('superbot-stop-t1')).toBeInTheDocument()
    const failed = screen.getByTestId('superbot-task-t2')
    expect(failed).toHaveTextContent('失败')
    expect(within(failed).getByTestId('superbot-task-interrupted-t2')).toHaveTextContent(
      '上次运行在重启时中断',
    )
    expect(host.commandCalls().filter((call) => call.type !== 'visible')).toEqual([])
  })

  it('steers a live delegated action session in debug mode but not an action without sessionId', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        tasks: [
          {
            id: 'delegated',
            kind: 'action',
            title: '委派会话任务',
            status: 'running',
            detail: '委派会话运行中',
            sessionId: 'sess-live-1',
          },
          {
            id: 'plain',
            kind: 'action',
            title: '动作 list_models',
            status: 'running',
            detail: '查询模型',
          },
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    const delegated = await screen.findByTestId('superbot-task-delegated')
    const plain = screen.getByTestId('superbot-task-plain')
    expect(within(plain).queryByTestId('superbot-steer-input-plain')).toBeNull()
    const input = within(delegated).getByTestId('superbot-steer-input-delegated')
    await user.type(input, '改为只读')
    await user.click(within(delegated).getByTestId('superbot-steer-delegated'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'steer',
        taskId: 'delegated',
        text: '改为只读',
      }),
    )
    expect(input).toHaveValue('')
  })

  it('stops one task and explains restart-interrupted failures in debug mode', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        tasks: [
          liveTask({ id: 't1', status: 'running' }),
          {
            id: 't2',
            kind: 'action',
            title: '动作 read_session',
            status: 'failed',
            detail: 'interrupted by restart',
          },
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-task-t1')

    const interrupted = screen.getByTestId('superbot-task-t2')
    expect(interrupted).toHaveTextContent('失败')
    expect(within(interrupted).getByTestId('superbot-task-interrupted-t2')).toHaveTextContent(
      '上次运行在重启时中断',
    )

    await user.click(within(screen.getByTestId('superbot-task-t1')).getByTestId('superbot-stop-t1'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'stop', taskId: 't1' }),
    )
    await waitFor(() => expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('已停止'))
    expect(within(screen.getByTestId('superbot-task-t1')).queryByTestId('superbot-stop-t1')).toBeNull()
  })

  it('does not steer or hand off non-browser or finished tasks', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        tasks: [
          {
            id: 'a1',
            kind: 'action',
            title: '动作 create_bot',
            status: 'awaiting_approval',
            detail: '等待用户确认',
          },
        ],
      }),
    })
    renderAt()
    const card = await screen.findByTestId('superbot-task-a1')
    expect(within(card).getByText('等待确认')).toBeInTheDocument()
    expect(within(card).getByTestId('superbot-stop-a1')).toBeInTheDocument()
    expect(within(card).queryByTestId('superbot-steer-a1')).toBeNull()
    expect(within(card).queryByTestId('superbot-handoff-a1')).toBeNull()
  })

  it('shows generic subagent tasks honestly with only an explicit stop control', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        tasks: [
          {
            id: 's1',
            kind: 'subagent',
            title: '子代理：fixture-label（scout/async）',
            status: 'running',
            detail: '子代理运行中（scout fixture/family/model-a low，runId=run-1）',
            runId: 'run-1',
          },
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-task-s1')
    expect(within(card).getByText('子代理')).toBeInTheDocument()
    expect(within(card).getByText('运行中')).toBeInTheDocument()
    expect(within(card).queryByTestId('superbot-steer-s1')).toBeNull()
    expect(within(card).queryByTestId('superbot-handoff-s1')).toBeNull()
    await user.click(within(card).getByTestId('superbot-stop-s1'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'stop', taskId: 's1' }),
    )
    await waitFor(() => expect(screen.getByTestId('superbot-task-s1')).toHaveTextContent('已停止'))
  })
})

describe('approvals', () => {
  const approval = {
    id: 'ap-1',
    title: '确认动作：send_channel',
    preview: '向 值班群 发送「今晚发布」',
    expiresAt: Date.now() + 125_000,
  }

  it('shows title, preview and host-derived countdown; approves and rejects from local UI only', async () => {
    const host = installHost({
      snapshot: disabledSnapshot({ enabled: true, approvals: [clone(approval)] }),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-approval-ap-1')
    expect(card).toHaveTextContent('确认动作：send_channel')
    expect(card).toHaveTextContent('向 值班群 发送「今晚发布」')
    expect(screen.getByTestId('superbot-approval-remaining-ap-1')).toHaveTextContent(/^剩余 2:0[45]$/)
    expect(within(card).queryByRole('textbox')).toBeNull()
    expect(screen.getByText('确认只来自本机界面', { exact: false })).toBeInTheDocument()

    await user.click(screen.getByTestId('superbot-approve-ap-1'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'decide', id: 'ap-1', approve: true }),
    )
    // The chosen card stays visible, marks approve selected/dimmed reject and
    // echoes the chosen label as a local user bubble.
    await waitFor(() =>
      expect(screen.getByTestId('superbot-approval-ap-1')).toHaveAttribute(
        'data-selected',
        'approve',
      ),
    )
    expect(screen.getByTestId('superbot-approve-ap-1')).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByTestId('superbot-approve-ap-1')).toBeDisabled()
    expect(screen.getByTestId('superbot-reject-ap-1')).toHaveClass('is-dimmed')
    expect(screen.getByTestId('superbot-reject-ap-1')).toBeDisabled()
    expect(screen.getByTestId('superbot-choice-echo-ap-1')).toHaveTextContent('批准执行')

    const second = { ...approval, id: 'ap-2' }
    host.setSnapshot(disabledSnapshot({ enabled: true, approvals: [clone(second)] }))
    await act(async () => host.triggerChanged())
    await screen.findByTestId('superbot-approval-ap-2')
    expect(screen.getByTestId('superbot-approval-ap-1')).toHaveAttribute('data-selected', 'approve')
    await user.click(screen.getByTestId('superbot-reject-ap-2'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'decide', id: 'ap-2', approve: false }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('superbot-approval-ap-2')).toHaveAttribute(
        'data-selected',
        'reject',
      ),
    )
    expect(screen.getByTestId('superbot-choice-echo-ap-2')).toHaveTextContent('拒绝')
  })

  it('ticks the countdown and disables expired approvals without calling decide', async () => {
    const base = new Date('2026-12-26T12:00:00Z').getTime()
    vi.useFakeTimers()
    vi.setSystemTime(base)
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        approvals: [{ ...approval, expiresAt: base + 125_000 }],
      }),
    })
    renderAt()
    await flushLazy()
    expect(screen.getByTestId('superbot-approval-remaining-ap-1')).toHaveTextContent('剩余 2:05')
    await act(async () => {
      vi.advanceTimersByTime(2_000)
    })
    expect(screen.getByTestId('superbot-approval-remaining-ap-1')).toHaveTextContent('剩余 2:03')

    vi.setSystemTime(base + 126_000)
    await act(async () => {
      vi.advanceTimersByTime(1_000)
    })
    expect(screen.getByTestId('superbot-approval-ap-1')).toHaveAttribute('data-expired', 'true')
    expect(screen.getByTestId('superbot-approval-remaining-ap-1')).toHaveTextContent('已过期')
    const approve = screen.getByTestId('superbot-approve-ap-1')
    const reject = screen.getByTestId('superbot-reject-ap-1')
    expect(approve).toBeDisabled()
    expect(reject).toBeDisabled()
    fireEvent.click(approve)
    expect(host.commandCalls().some((call) => call.type === 'decide')).toBe(false)
  })

  it('surfaces a rejected decide without silently retrying or inventing approval controls', async () => {
    const host = installHost({
      snapshot: disabledSnapshot({ enabled: true, approvals: [clone(approval)] }),
      failCommand: (request) => (request.type === 'decide' ? '审批已过期' : null),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-approval-ap-1')
    await user.click(screen.getByTestId('superbot-approve-ap-1'))
    const alert = await screen.findByTestId('superbot-action-error')
    expect(alert).toHaveTextContent('审批已过期')
    expect(host.commandCalls().filter((call) => call.type === 'decide')).toHaveLength(1)
    expect(screen.getByTestId('superbot-approval-ap-1')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-approval-ap-1')).toHaveAttribute('data-selected', 'none')
    expect(screen.getByTestId('superbot-approve-ap-1')).toBeEnabled()
    expect(screen.queryByTestId('superbot-choice-echo-ap-1')).toBeNull()
    expect(screen.queryByRole('textbox', { name: /审批|批准令牌|token/i })).toBeNull()
  })
})

describe('visibility and proactive activity', () => {
  it('releases browser control on blur, hidden page and unmount, and returns visible on focus', async () => {
    const host = installHost({ snapshot: disabledSnapshot({ enabled: true }) })
    const view = renderAt()
    await screen.findByTestId('superbot-page')
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'visible', visible: true }),
    )
    const visibleCalls = () => host.commandCalls().filter((call) => call.type === 'visible')

    await act(async () => {
      window.dispatchEvent(new Event('blur'))
    })
    await waitFor(() =>
      expect(visibleCalls().at(-1)).toEqual({ type: 'visible', visible: false }),
    )

    await act(async () => {
      window.dispatchEvent(new Event('focus'))
    })
    await waitFor(() => expect(visibleCalls().at(-1)).toEqual({ type: 'visible', visible: true }))

    const original = Object.getOwnPropertyDescriptor(document, 'visibilityState')
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => 'hidden',
    })
    await act(async () => {
      document.dispatchEvent(new Event('visibilitychange'))
    })
    await waitFor(() => expect(visibleCalls().at(-1)).toEqual({ type: 'visible', visible: false }))

    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => 'visible',
    })
    await act(async () => {
      document.dispatchEvent(new Event('visibilitychange'))
    })
    await waitFor(() => expect(visibleCalls().at(-1)).toEqual({ type: 'visible', visible: true }))
    if (original) Object.defineProperty(document, 'visibilityState', original)
    else delete (document as unknown as { visibilityState?: string }).visibilityState

    // Unmounting the page hands browser control back.
    view.unmount()
    await waitFor(() => expect(visibleCalls().at(-1)).toEqual({ type: 'visible', visible: false }))
    expect(
      visibleCalls().filter((call) => call.type === 'visible' && call.visible === false).length,
    ).toBeGreaterThanOrEqual(2)
  })

  it('throttles activity only when enabled and proactive, without collecting text', async () => {
    const host = installHost({ snapshot: disabledSnapshot({ enabled: true, proactive: true }) })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-page')
    const composer = screen.getByRole('textbox', { name: '给 Anvi 的消息' })
    await user.type(composer, 'PRIVATE_TEXT')
    await waitFor(() => expect(host.commandCalls().some((call) => call.type === 'activity')).toBe(true))
    const activity = host.commandCalls().filter((call) => call.type === 'activity')
    expect(activity.length).toBe(1)
    expect(activity[0]).toEqual({ type: 'activity' })
    expect('text' in activity[0]).toBe(false)

    vi.useFakeTimers()
    await act(async () => {
      fireEvent.keyDown(window, { key: 'x' })
      await Promise.resolve()
    })
    expect(host.commandCalls().filter((call) => call.type === 'activity')).toHaveLength(1)
    await act(async () => {
      vi.advanceTimersByTime(ACTIVITY_THROTTLE_MS)
      await Promise.resolve()
    })
    await act(async () => {
      fireEvent.keyDown(window, { key: 'z' })
      await Promise.resolve()
    })
    expect(host.commandCalls().filter((call) => call.type === 'activity')).toHaveLength(2)
    vi.useRealTimers()

    cleanup()
    const countAfterUnmount = host.commandCalls().filter((call) => call.type === 'activity').length
    fireEvent.keyDown(window, { key: 'y' })
    expect(host.commandCalls().filter((call) => call.type === 'activity')).toHaveLength(countAfterUnmount)
  })

  it('sends no activity or state writes while disabled or with proactive off', async () => {
    const off = installHost({ snapshot: disabledSnapshot({ enabled: true, proactive: false }) })
    renderAt()
    await screen.findByTestId('superbot-page')
    fireEvent.keyDown(window, { key: 'a' })
    fireEvent.pointerDown(window)
    await act(async () => {
      await Promise.resolve()
    })
    expect(off.commandCalls().filter((call) => call.type === 'activity')).toEqual([])
    cleanup()
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__

    const disabled = installHost({ snapshot: disabledSnapshot({ enabled: false, proactive: true }) })
    renderAt()
    await screen.findByTestId('superbot-page')
    fireEvent.keyDown(window, { key: 'b' })
    fireEvent.pointerDown(window)
    await act(async () => {
      await Promise.resolve()
    })
    expect(disabled.commandCalls()).toEqual([])
  })
})

describe('localization', () => {
  it('renders the English catalogue without Chinese UI copy', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        proactive: true,
        idleMinutes: 60,
        messages: [
          { id: 'm1', role: 'user', text: 'Compare quotes', at: 1000 },
          { id: 'm2', role: 'assistant', text: 'Working on it', at: 2000 },
          { id: 'm3', role: 'followup', text: 'Decision needed', at: 3000 },
        ],
        tasks: [liveTask({ id: 't1', title: 'Quote check', detail: 'Reading page', plan: ['Open A'], step: 1 })],
        approvals: [
          {
            id: 'ap-1',
            title: 'Confirm action: send_channel',
            preview: 'Send "release" to team',
            expiresAt: Date.now() + 120_000,
          },
        ],
      }),
    })
    renderAt()
    const page = await screen.findByTestId('superbot-page')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByRole('heading', { level: 1, name: 'Anvi' })).toBeInTheDocument()
    expect(screen.getByRole('region', { name: 'Timeline' })).toBeInTheDocument()
    expect(screen.getByText('Tasks')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-sidebar-toggle')).toHaveAccessibleName('Show sidebar')
    expect(screen.queryByTestId('superbot-settings-toggle')).toBeNull()
    expect(screen.queryByTestId('superbot-context-bar')).toBeNull()
    expect(screen.getByTestId('superbot-send')).toHaveAccessibleName('Send')
    expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('Step 1 / 1')
    expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('Browser')
    expect(screen.getByTestId('superbot-approve-ap-1')).toHaveTextContent('Approve')
    const followupRow = screen.getByTestId('superbot-message-m3')
    expect(followupRow).toHaveClass('sb-message-assistant')
    expect(within(followupRow).getByText('Proactive follow-up')).toHaveClass('sb-sr-only')
    expect(followupRow.querySelector('.sb-followup-badge')).toBeNull()
    expect(page.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(page.textContent ?? '').not.toMatch(/superbot\.[a-z]/)
  })
})

describe('topbar drag and visible title', () => {
  it('makes the Anvi top bar a draggable header with a visible title and clickable controls', async () => {
    installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        messages: [{ id: 'm1', role: 'user', text: '你好', at: 1000 }],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-timeline')
    const topbar = screen.getByTestId('superbot-topbar')
    expect(topbar.tagName).toBe('HEADER')
    expect(topbar).toHaveAttribute('data-tauri-drag-region', 'deep')
    const heading = within(topbar).getByRole('heading', { level: 1, name: 'Anvi' })
    expect(heading).toHaveClass('sb-topbar-title')
    expect(heading).not.toHaveClass('sb-sr-only')
    expect(screen.getAllByRole('heading', { level: 1 })).toHaveLength(1)
    // The visible title stays first (left-aligned), the sidebar toggle last.
    expect(topbar.firstElementChild).toBe(heading)
    const toggle = within(topbar).getByTestId('superbot-sidebar-toggle')
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    // Native buttons inside the deep drag region stay clickable.
    await user.click(toggle)
    expect(await screen.findByTestId('superbot-sidebar')).toBeInTheDocument()
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
  })

  it('keeps the topbar above the window drag strip with the chat-title typography', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/superbot/superbot.css'), 'utf8')
    const topbarBlock = css.slice(
      css.indexOf('.sb-topbar {'),
      css.indexOf('}', css.indexOf('.sb-topbar {')),
    )
    expect(topbarBlock).toMatch(/position:\s*relative/)
    expect(topbarBlock).toMatch(/z-index:\s*46/)
    expect(topbarBlock).toMatch(/justify-content:\s*space-between/)
    expect(topbarBlock).toMatch(/height:\s*52px/)
    const titleBlock = css.slice(
      css.indexOf('.sb-topbar-title {'),
      css.indexOf('}', css.indexOf('.sb-topbar-title {')),
    )
    for (const declaration of [
      'font-family: var(--font-display)',
      'font-size: var(--text-md-plus)',
      'font-weight: 560',
      'overflow: hidden',
      'text-overflow: ellipsis',
      'white-space: nowrap',
    ]) {
      expect(titleBlock, declaration).toContain(declaration)
    }
    // Linux keeps its inset padding; macOS keeps the shorter bar above the strip.
    expect(css).toMatch(
      /html\[data-window-chrome="linux"\] \.sb-topbar\s*\{[^}]*padding-top:\s*var\(--window-top-inset/s,
    )
    const shellCss = readFileSync(resolve(process.cwd(), 'src/shell/shell.css'), 'utf8')
    expect(shellCss).toMatch(/\.window-drag-strip\s*\{[^}]*z-index:\s*45/s)
    const chatCss = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
    expect(chatCss).toMatch(/html\[data-window-chrome="macos"\] \.chat-header\s*\{[^}]*z-index:\s*46/s)
  })
})

describe('chat-first redesign', () => {
  it('renders a compact topbar, scrollable stream, anchored composer and inline work cards', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        busy: true,
        messages: [
          { id: 'm1', role: 'user', text: '查价', at: 1000 },
          { id: 'm2', role: 'assistant', text: '已开始', at: 2000 },
          { id: 'm3', role: 'followup', text: '待决策：是否含税', at: 3000 },
          { id: 'm4', role: 'system', text: 'superbot: 模型推理失败', at: 4000 },
        ],
        tasks: [liveTask({ id: 't1', plan: ['打开站点 A'], step: 1, tabId: 'tab-1' })],
        approvals: [
          { id: 'ap-1', title: '确认动作', preview: '执行一次', expiresAt: Date.now() + 60_000 },
        ],
      }),
    })
    const { container } = renderAt()
    await screen.findByTestId('superbot-task-t1')

    const topbar = screen.getByTestId('superbot-topbar')
    // The top bar is the visible window drag handle: a real left-aligned page
    // title instead of an empty strip, same pattern as the ordinary chat header.
    expect(topbar).toHaveAttribute('data-tauri-drag-region', 'deep')
    expect(within(topbar).getByRole('heading', { level: 1, name: 'Anvi' })).toHaveClass(
      'sb-topbar-title',
    )
    expect(screen.getAllByRole('heading', { level: 1 })).toHaveLength(1)
    expect(topbar.querySelector('.sb-sr-only')).toBeNull()
    // The removed settings button/toggles stay gone; the sidebar toggle stays.
    expect(within(topbar).getByTestId('superbot-sidebar-toggle')).toBeInTheDocument()
    expect(within(topbar).queryByTestId('superbot-stop-all')).toBeNull()
    expect(within(topbar).queryByTestId('superbot-busy')).toBeNull()
    expect(screen.getByRole('heading', { level: 1, name: 'Anvi' })).toHaveClass(
      'sb-topbar-title',
    )
    expect(screen.getByRole('heading', { level: 1, name: 'Anvi' })).not.toHaveClass('sb-sr-only')
    // No top settings mega-panel, popover or separate tasks panel.
    expect(screen.queryByTestId('superbot-settings-popover')).toBeNull()
    expect(container.querySelector('.sb-settings')).toBeNull()
    expect(container.querySelector('.sb-side')).toBeNull()
    expect(screen.queryByTestId('superbot-tasks')).toBeNull()

    const timeline = screen.getByTestId('superbot-timeline')
    expect(timeline).toHaveAttribute('role', 'region')
    expect(timeline).toHaveAccessibleName('时间线')
    const composer = screen.getByTestId('superbot-composer-form')
    expect(timeline.contains(composer)).toBe(false)
    expect(composer.closest('.sb-composer-wrap')).not.toBeNull()

    const inlineTasks = within(timeline).getByTestId('superbot-inline-tasks')
    expect(inlineTasks).toBeInTheDocument()
    expect(within(inlineTasks).getByText('任务')).toHaveClass('sb-sr-only')
    expect(inlineTasks.querySelector('.sb-inline-heading')).toBeNull()
    expect(within(inlineTasks).getByTestId('superbot-task-t1')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-inline-approvals')).toBeNull()

    const userRow = screen.getByTestId('superbot-message-m1')
    expect(userRow).toHaveClass('sb-message-user')
    expect(userRow.querySelector('.sb-bubble-user')).not.toBeNull()
    expect(userRow.querySelector('.sb-avatar')).toBeNull()
    expect(userRow.querySelector('.sb-message-meta')).toBeNull()
    expect(userRow.querySelector('.sb-role')).toHaveClass('sb-sr-only')
    expect(userRow.querySelector('time')).toHaveClass('sb-sr-only')
    const assistantRow = screen.getByTestId('superbot-message-m2')
    expect(assistantRow).toHaveClass('sb-message-assistant')
    expect(assistantRow.querySelector('.sb-avatar')).toBeNull()
    expect(assistantRow.querySelector('.sb-message-meta')).toBeNull()
    expect(assistantRow.querySelector('.sb-role')).toHaveClass('sb-sr-only')
    expect(assistantRow.querySelector('time')).toHaveClass('sb-sr-only')
    const assistantBubble = assistantRow.querySelector('.sb-bubble-assistant')
    expect(assistantBubble).not.toBeNull()
    expect(within(assistantBubble as HTMLElement).getByTestId('superbot-bubble-attachments')).toBeInTheDocument()
    expect(within(assistantBubble as HTMLElement).getByTestId('superbot-approval-ap-1')).toBeInTheDocument()
    const followupRow = screen.getByTestId('superbot-message-m3')
    expect(followupRow).toHaveClass('sb-message-assistant')
    expect(followupRow).not.toHaveClass('sb-message-followup')
    expect(followupRow).toHaveAttribute('data-role', 'followup')
    expect(followupRow.querySelector('.sb-role')).toHaveClass('sb-sr-only')
    expect(followupRow.querySelector('time')).toHaveClass('sb-sr-only')
    expect(followupRow.querySelector('.sb-followup-badge')).toBeNull()
    const followupBubble = followupRow.querySelector('.sb-bubble-assistant') as HTMLElement
    expect(followupBubble).not.toBeNull()
    expect(followupRow.querySelector('.sb-bubble-followup')).toBeNull()
    expect(followupBubble).toHaveTextContent('待决策：是否含税')
    expect(within(followupBubble).queryByText('主动跟进')).toBeNull()
    const systemRow = screen.getByTestId('superbot-message-m4')
    expect(systemRow).toHaveClass('sb-message-system')
    expect(systemRow.querySelector('.sb-system-chip')).not.toBeNull()
  })

  it('shows a friendly enabled empty welcome whose starters only fill the composer', async () => {
    const host = installHost({ snapshot: disabledSnapshot({ enabled: true }) })
    const user = userEvent.setup()
    renderAt()

    const welcome = await screen.findByTestId('superbot-welcome')
    expect(welcome).toHaveAttribute('data-mode', 'empty')
    expect(screen.getByTestId('superbot-timeline-empty')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-disabled')).toBeNull()
    await user.click(screen.getByRole('button', { name: '列出可用的模型' }))
    expect(screen.getByTestId('superbot-composer')).toHaveValue('列出可用的模型')
    expect(host.commandCalls().filter((call) => call.type === 'send')).toEqual([])
  })

  it('enables from the disabled welcome CTA', async () => {
    const host = installHost()
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-disabled')
    await user.click(screen.getByTestId('superbot-enable-cta'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'configure', enabled: true }),
    )
    expect(await screen.findByTestId('superbot-welcome')).toHaveAttribute('data-mode', 'empty')
  })

  it('renders no settings popover, context bar, composer hints or manual compact control', async () => {
    const host = installHost({ snapshot: disabledSnapshot({ enabled: true }) })
    const user = userEvent.setup()
    renderAt()
    const composer = await screen.findByRole('textbox', { name: '给 Anvi 的消息' })
    await user.type(composer, '保持草稿')
    const snapshotCalls = host.snapshotCalls()
    const commandTypes = host.commandCalls().map((call) => call.type)

    expect(screen.queryByRole('dialog', { name: '运行设置' })).toBeNull()
    expect(screen.queryByTestId('superbot-settings-toggle')).toBeNull()
    expect(screen.queryByTestId('superbot-settings-popover')).toBeNull()
    expect(screen.queryByTestId('superbot-enable-toggle')).toBeNull()
    expect(screen.queryByTestId('superbot-presence')).toBeNull()
    expect(screen.queryByTestId('superbot-context-bar')).toBeNull()
    expect(screen.queryByTestId('superbot-compact')).toBeNull()
    expect(screen.queryByText('补充要求或新目标；运行中也可以继续发送。')).toBeNull()
    expect(screen.queryByText('Enter 发送 · Shift+Enter 换行')).toBeNull()
    expect(composer).not.toHaveAttribute('placeholder')
    expect(composer).toHaveValue('保持草稿')
    expect(host.snapshotCalls()).toBe(snapshotCalls)
    expect(host.commandCalls().map((call) => call.type)).toEqual(commandTypes)
  })

  it('renders approval decision cards inside the assistant bubble, including a synthetic bubble without messages', async () => {
    const approval = {
      id: 'ap-bubble',
      title: '确认动作：create_bot',
      preview: '创建只读 Bot',
      expiresAt: Date.now() + 120_000,
    }
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        messages: [
          { id: 'm1', role: 'user', text: '创建 Bot', at: 1000 },
          { id: 'm2', role: 'assistant', text: '请确认创建。', at: 2000 },
          { id: 'm3', role: 'followup', text: '后续跟进', at: 3000 },
        ],
        approvals: [approval],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    const assistantRow = await screen.findByTestId('superbot-message-m2')
    const bubble = assistantRow.querySelector('.sb-bubble-assistant') as HTMLElement
    expect(bubble).not.toBeNull()
    const card = within(bubble).getByTestId('superbot-approval-ap-bubble')
    expect(card).toHaveTextContent('确认动作：create_bot')
    expect(card.querySelector('pre')).toBeNull()
    const choices = within(card).getAllByRole('button')
    expect(choices).toHaveLength(2)
    expect(choices[0]).toHaveClass('sb-approval-choice', 'is-primary')
    expect(choices[1]).toHaveClass('sb-approval-choice')
    expect(within(card).getByTestId('superbot-approve-ap-bubble')).toBeInTheDocument()
    expect(within(card).getByTestId('superbot-reject-ap-bubble')).toBeInTheDocument()
    expect(within(bubble).getByText('确认只来自本机界面', { exact: false })).toBeInTheDocument()
    expect(bubble.closest('.sb-message')).toBe(assistantRow)
    expect(screen.queryByTestId('superbot-inline-approvals')).toBeNull()
    expect(assistantRow.querySelector('.sb-avatar')).toBeNull()
    const followupRow = screen.getByTestId('superbot-message-m3')
    expect(followupRow).toHaveClass('sb-message-assistant')
    expect(followupRow.querySelector('.sb-bubble-assistant')).not.toBeNull()
    expect(followupRow.querySelector('.sb-bubble-followup')).toBeNull()
    await user.click(within(card).getByTestId('superbot-approve-ap-bubble'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'decide', id: 'ap-bubble', approve: true }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('superbot-approval-ap-bubble')).toHaveAttribute(
        'data-selected',
        'approve',
      ),
    )
    expect(screen.getByTestId('superbot-choice-echo-ap-bubble')).toHaveTextContent('批准执行')
    expect(bubble.contains(screen.getByTestId('superbot-approval-ap-bubble'))).toBe(true)
    cleanup()
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__

    installHost({
      snapshot: disabledSnapshot({ enabled: true, approvals: [approval] }),
    })
    renderAt()
    const syntheticCard = await screen.findByTestId('superbot-approval-ap-bubble')
    const syntheticRow = screen.getByTestId('superbot-approval-message')
    const syntheticBubble = syntheticCard.closest('.sb-bubble-assistant') as HTMLElement
    expect(syntheticRow).toHaveClass('sb-message-assistant')
    expect(syntheticBubble).not.toBeNull()
    expect(syntheticBubble.closest('.sb-message')).toBe(syntheticRow)
    expect(within(syntheticBubble).getByText('请确认下面的操作：')).toBeInTheDocument()
    expect(syntheticRow.querySelector('.sb-avatar')).toBeNull()
    expect(screen.queryByTestId('superbot-inline-approvals')).toBeNull()
  })

  it('shows an awaiting-approval action once inside the assistant bubble and keeps other tasks inline', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const approval = {
      id: 'ap-dup',
      title: '确认动作：create_bot',
      preview: '创建只读 Bot',
      expiresAt: Date.now() + 120_000,
    }
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        messages: [
          { id: 'm1', role: 'user', text: '创建 Bot', at: 1000 },
          { id: 'm2', role: 'assistant', text: '请确认创建。', at: 2000 },
        ],
        tasks: [
          {
            id: 'a1',
            kind: 'action',
            title: '动作 create_bot',
            status: 'awaiting_approval',
            detail: '等待用户确认',
          },
          liveTask({ id: 'b1', title: '查价', status: 'running', detail: '读取页面' }),
        ],
        approvals: [approval],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    const assistantRow = await screen.findByTestId('superbot-message-m2')
    const bubble = assistantRow.querySelector('.sb-bubble-assistant') as HTMLElement
    expect(within(bubble).getByTestId('superbot-approval-ap-dup')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-task-a1')).toBeNull()
    expect(within(screen.getByTestId('superbot-inline-tasks')).queryByText('动作 create_bot')).toBeNull()
    expect(screen.getByTestId('superbot-task-b1')).toBeInTheDocument()

    await user.click(within(bubble).getByTestId('superbot-approve-ap-dup'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'decide', id: 'ap-dup', approve: true }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('superbot-approval-ap-dup')).toHaveAttribute(
        'data-selected',
        'approve',
      ),
    )
    // The chosen card remains in the assistant bubble and is not duplicated;
    // the resolved task appears once inline and the choice echoes as a user bubble.
    expect(within(bubble).getByTestId('superbot-approval-ap-dup')).toBeInTheDocument()
    expect(screen.getAllByTestId('superbot-approval-ap-dup')).toHaveLength(1)
    expect(await screen.findByTestId('superbot-task-a1')).toHaveTextContent('已完成')
    expect(screen.getAllByTestId('superbot-task-a1')).toHaveLength(1)
    const echo = screen.getByTestId('superbot-choice-echo-ap-dup')
    expect(echo).toHaveAttribute('data-role', 'user')
    expect(echo).toHaveTextContent('批准执行')
    expect(echo.querySelector('.sb-bubble-user')).not.toBeNull()
    expect(echo.querySelector('.sb-avatar')).toBeNull()
    const rows = within(screen.getByTestId('superbot-messages')).getAllByRole('listitem')
    expect(rows.at(-1)).toBe(echo)
    const reject = screen.getByTestId('superbot-reject-ap-dup')
    expect(reject).toBeDisabled()
    expect(reject).toHaveClass('is-dimmed')
    fireEvent.click(reject)
    expect(host.commandCalls().filter((call) => call.type === 'decide')).toHaveLength(1)
  })

  it('keeps the chosen option selected with a checkmark, dims the other, and is session-only', async () => {
    const approval = {
      id: 'ap-local',
      title: '确认动作：send_channel',
      preview: '向 值班群 发送「今晚发布」',
      expiresAt: Date.now() + 120_000,
    }
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        messages: [
          { id: 'm1', role: 'user', text: '今晚发布吗？', at: 1000 },
          { id: 'm2', role: 'assistant', text: '请确认是否发送。', at: 2000 },
        ],
        approvals: [approval],
      }),
    })
    const user = userEvent.setup()
    const view = renderAt()
    await screen.findByTestId('superbot-message-m2')
    await user.click(screen.getByTestId('superbot-reject-ap-local'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-approval-ap-local')).toHaveAttribute(
        'data-selected',
        'reject',
      ),
    )
    const card = screen.getByTestId('superbot-approval-ap-local')
    const selected = screen.getByTestId('superbot-reject-ap-local')
    const other = screen.getByTestId('superbot-approve-ap-local')
    expect(card.closest('.sb-message')).toBe(screen.getByTestId('superbot-message-m2'))
    expect(card).toHaveAttribute('data-resolved', 'true')
    expect(selected).toHaveClass('is-selected')
    expect(selected).toBeDisabled()
    expect(selected).toHaveAttribute('aria-pressed', 'true')
    expect(selected.querySelector('.sb-approval-check')).not.toBeNull()
    expect(other).toHaveClass('is-dimmed')
    expect(other).toBeDisabled()
    expect(other).toHaveAttribute('aria-pressed', 'false')
    const echo = screen.getByTestId('superbot-choice-echo-ap-local')
    expect(echo).toHaveAttribute('data-role', 'user')
    expect(echo).toHaveTextContent('拒绝')
    expect(echo.querySelector('.sb-bubble-user')).not.toBeNull()
    fireEvent.click(selected)
    fireEvent.click(other)
    expect(host.commandCalls().filter((call) => call.type === 'decide')).toHaveLength(1)

    // Local optimistic state only: remounting reads the host snapshot (no fake persistence).
    view.unmount()
    renderAt()
    await screen.findByTestId('superbot-page')
    await waitFor(() => expect(screen.queryByTestId('superbot-approval-ap-local')).toBeNull())
    expect(screen.queryByTestId('superbot-choice-echo-ap-local')).toBeNull()
  })

  it('shows a real jump-to-latest chip only when scrolled up and returns to the newest message', async () => {
    installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        messages: [{ id: 'm1', role: 'assistant', text: '很早的消息', at: 1000 }],
      }),
    })
    renderAt()
    await screen.findByTestId('superbot-message-m1')
    const timeline = screen.getByTestId('superbot-timeline')
    Object.defineProperty(timeline, 'scrollHeight', { configurable: true, value: 1200 })
    Object.defineProperty(timeline, 'clientHeight', { configurable: true, value: 400 })
    timeline.scrollTop = 100
    fireEvent.scroll(timeline)
    const jump = await screen.findByTestId('superbot-jump-latest')
    expect(jump).toHaveTextContent('回到最新')
    const user = userEvent.setup()
    await user.click(jump)
    expect(timeline.scrollTop).toBe(800)
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
  })

  it('declares a full-height chat layout, distinct bubbles and narrow breakpoints without raw colours', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/superbot/superbot.css'), 'utf8')
    expect(css).toMatch(/\.sb-page\s*\{[^}]*display:\s*flex/s)
    expect(css).toMatch(/\.sb-page\s*\{[^}]*height:\s*100%/s)
    expect(css).toMatch(/\.sb-stream\s*\{[^}]*overflow-y:\s*auto/s)
    expect(css).toMatch(/\.sb-composer-wrap\s*\{[^}]*flex:\s*none/s)
    expect(css).toContain('@media (max-width: 900px)')
    expect(css).toContain('@media (max-width: 620px)')
    expect(css).toMatch(/\.sb-topbar\s*\{[^}]*justify-content:\s*space-between/s)
    expect(css).toMatch(/\.sb-topbar\s*\{[^}]*z-index:\s*46/s)
    expect(css).toMatch(/\.sb-topbar-title\s*\{[^}]*font-family:\s*var\(--font-display\)/s)
    expect(css).toMatch(/\.sb-topbar-title\s*\{[^}]*font-size:\s*var\(--text-md-plus\)/s)
    expect(css).toMatch(/\.sb-topbar-title\s*\{[^}]*text-overflow:\s*ellipsis/s)
    expect(css).toMatch(/html\[data-window-chrome="linux"\] \.sb-topbar\s*\{[^}]*padding-top:\s*var\(--window-top-inset/s)
    for (const removed of [
      '.sb-brand-mark',
      '.sb-presence',
      '.sb-settings-pop',
      '.sb-context-bar',
      '.sb-switch',
      '.sb-kbd-hint',
      '.sb-message-followup',
      '.sb-bubble-followup',
      '.sb-followup-badge',
    ]) {
      expect(css, removed).not.toContain(removed)
    }
    expect(css).toContain('.sb-thinking-dot')
    expect(css).toContain(".sb-send-btn[data-mode='stop']")
    expect(css).toContain('.sb-msg-menu')
    expect(css).toContain('.sb-reply-preview')
    expect(css).toContain('.sb-rail-resizer')
    expect(css).toContain('--sb-rail-w')
    expect(css).not.toContain('.sb-browser-toolbar')
    const closeBlock = css.slice(
      css.indexOf('.sb-browser-close {'),
      css.indexOf('}', css.indexOf('.sb-browser-close {')),
    )
    expect(closeBlock).toMatch(/position:\s*absolute/)
    expect(closeBlock).toMatch(/width:\s*26px/)
    expect(closeBlock).toMatch(/height:\s*26px/)
    expect(closeBlock).not.toMatch(/flex-shrink/)
    expect(css).toMatch(/\n\.sb-browser-body \.chat-browser-tabs\s*\{[^}]*padding-right:\s*38px/s)
    expect(css).toMatch(/\n\.sb-browser-body \.chat-browser-tab-new\s*\{[^}]*right:\s*38px/s)
    expect(css).not.toMatch(/\n\.chat-browser-/)
    for (const selector of [
      '.sb-bubble-user',
      '.sb-bubble-assistant',
      '.sb-bubble-attachments',
      '.sb-system-chip',
      '.sb-inline-group',
      '.sb-approval',
      '.sb-jump-latest',
      '.sb-layout.has-side',
    ]) {
      expect(css, selector).toContain(selector)
    }
    expect(css).not.toContain('.sb-avatar')
    expect(css).not.toContain('.sb-message-meta')
    expect(css).not.toContain('.sb-inline-heading')
    expect(css).toContain('.sb-approval-choice')
    expect(css).toContain('.sb-approval-choice.is-selected')
    expect(css).toContain('.sb-approval-choice.is-dimmed')
    expect(css).toContain('.sb-approval-check')
    expect(css).toContain('.sb-approval-meta')
    const approvalBlock = css.slice(
      css.indexOf('.sb-approval {'),
      css.indexOf('}', css.indexOf('.sb-approval {')),
    )
    expect(approvalBlock).toMatch(/border:\s*0/)
    expect(approvalBlock).not.toContain('--warn-soft')
    const taskBlock = css.slice(css.indexOf('.sb-task {'), css.indexOf('}', css.indexOf('.sb-task {')))
    expect(taskBlock).toMatch(/border:\s*0/)
    for (const selector of ['.sb-bubble-user', '.sb-bubble-assistant']) {
      const index = css.indexOf(`${selector} {`)
      expect(index, selector).toBeGreaterThanOrEqual(0)
      expect(css.slice(index, css.indexOf('}', index))).toMatch(/border-radius/)
    }
    expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla|oklch|oklab|lab|lch)\(/)
  })
})


describe('right-side browser pane wiring', () => {
  it('opens on browser-show, reports the pane rect and closes when no browser task is active', async () => {
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.classList.contains('chat-browser-view')) {
        return {
          left: 100,
          top: 50,
          width: 400,
          height: 300,
          right: 500,
          bottom: 350,
          x: 100,
          y: 50,
          toJSON: () => ({}),
        } as DOMRect
      }
      return {
        left: 0,
        top: 0,
        width: 0,
        height: 0,
        right: 0,
        bottom: 0,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      } as DOMRect
    })
    try {
      const host = installHost({ snapshot: disabledSnapshot({ enabled: true }) })
      const view = renderAt()
      await screen.findByTestId('superbot-page')
      await waitFor(() => expect(host.listenerCount('anvil://browser-show')).toBe(1))
      expect(screen.queryByTestId('superbot-browser-pane')).toBeNull()

      await act(async () => {
        host.triggerEvent('anvil://browser-show', {
          url: 'https://example.test/page',
          tabId: 'tab-9',
        })
      })
      const pane = await screen.findByTestId('superbot-browser-pane')
      expect(pane).not.toHaveTextContent('浏览器面板')
      expect(screen.queryByTestId('superbot-browser-hint')).toBeNull()
      expect(pane.querySelector('.sb-browser-toolbar')).toBeNull()
      const close = screen.getByTestId('superbot-browser-close')
      expect(close).toHaveAttribute('aria-label', '收起面板')
      expect(close).toHaveAttribute('title', '收起面板')
      expect(close).toHaveAttribute('type', 'button')
      expect(close.textContent).toBe('')
      expect(close.querySelector('svg')).not.toBeNull()
      expect(screen.getByTestId('chat-browser-view')).toBeInTheDocument()
      await waitFor(() =>
        expect(host.calls.some((call) => call.command === 'browser_tabs')).toBe(true),
      )
      await waitFor(() =>
        expect(host.calls).toContainEqual({
          command: 'browser_bounds',
          args: { x: 108, y: 50, w: 392, h: 300 },
        }),
      )
      expect(screen.getByTestId('chat-browser-url')).toHaveValue('https://example.test/page')

      const user = userEvent.setup()
      await user.click(screen.getByTestId('superbot-browser-close'))
      await waitFor(() => expect(screen.queryByTestId('superbot-browser-pane')).toBeNull())
      await waitFor(() =>
        expect(host.calls).toContainEqual({
          command: 'browser_bounds',
          args: { x: 0, y: 0, w: 0, h: 0 },
        }),
      )
      view.unmount()
    } finally {
      rectSpy.mockRestore()
    }
  })

  it('stays visible and cannot be collapsed while a browser task is live or handed off', async () => {
    const host = installHost({
      snapshot: disabledSnapshot({
        enabled: true,
        tasks: [
          liveTask({ id: 't1', status: 'running', tabId: 'tab-1' }),
          {
            id: 't2',
            kind: 'browser',
            title: '已交给用户',
            status: 'handoff',
            detail: '需要接管',
            tabId: 'tab-2',
          },
        ],
      }),
    })
    renderAt()
    const pane = await screen.findByTestId('superbot-browser-pane')
    expect(pane).not.toHaveTextContent('浏览器面板')
    expect(screen.queryByTestId('superbot-browser-hint')).toBeNull()
    expect(screen.queryByTestId('superbot-browser-close')).toBeNull()

    const user = userEvent.setup()
    await waitFor(() => expect(host.listenerCount('anvil://browser-show')).toBe(1))
    await act(async () => {
      host.triggerEvent('anvil://browser-show', {
        url: 'https://example.test/handoff',
        tabId: 'tab-2',
      })
    })
    host.setSnapshot(
      disabledSnapshot({
        enabled: true,
        tasks: [
          {
            id: 't2',
            kind: 'browser',
            title: '已交给用户',
            status: 'handoff',
            detail: '需要接管',
            tabId: 'tab-2',
          },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    const close = await screen.findByTestId('superbot-browser-close')
    expect(close).toHaveAttribute('aria-label', '收起面板')
    expect(close).toHaveAttribute('title', '收起面板')
    expect(close.textContent).toBe('')
    const handedOffPane = screen.getByTestId('superbot-browser-pane')
    expect(handedOffPane).not.toHaveTextContent('浏览器面板')
    expect(screen.queryByTestId('superbot-browser-hint')).toBeNull()
    await user.click(close)
    await waitFor(() => expect(screen.queryByTestId('superbot-browser-pane')).toBeNull())
  })

  it('registers no browser listener and shows no pane while disabled', async () => {
    const host = installHost({
      snapshot: disabledSnapshot({
        tasks: [liveTask({ id: 't1', status: 'running', tabId: 'tab-1' })],
      }),
    })
    renderAt()
    await screen.findByTestId('superbot-page')
    expect(screen.queryByTestId('superbot-browser-pane')).toBeNull()
    expect(host.listenerCount('anvil://browser-show')).toBe(0)
    expect(host.listenerCount('anvil://browser-tabs')).toBe(0)
    expect(host.calls.some((call) => call.command === 'browser_tabs')).toBe(false)
    expect(host.commandCalls()).toEqual([])
  })
})
