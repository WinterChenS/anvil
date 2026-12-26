import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { SuperbotCommand, SuperbotSnapshot } from '../client'
import { ACTIVITY_THROTTLE_MS } from '../SuperbotPage'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function disabledSnapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: false,
    proactive: false,
    idleMinutes: 60,
    busy: false,
    messages: [],
    tasks: [],
    approvals: [],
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
      const idleMinutes = request.idleMinutes ?? state.idleMinutes
      if (!enabled) {
        return {
          ...state,
          enabled,
          proactive,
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
      return { ...state, enabled, proactive, idleMinutes }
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
    case 'steer':
    case 'activity':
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
  it('shows a disabled state by default without polling or writing', async () => {
    const host = installHost()
    renderAt()

    const page = await screen.findByTestId('superbot-page')
    await screen.findByTestId('superbot-disabled')
    expect(page).toHaveAttribute('data-enabled', 'false')
    expect(screen.getByTestId('page-marker')).toHaveTextContent('SUPERBOT timeline · /superbot')
    expect(screen.getByRole('heading', { level: 1, name: '超级 Bot' })).toBeInTheDocument()
    expect(screen.getByTestId('superbot-disabled')).toHaveTextContent('超级 Bot 未启用')
    expect(screen.getByRole('button', { name: '启用超级 Bot' })).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: '主动跟进' })).toBeDisabled()
    expect(screen.getByTestId('superbot-idle-input')).toBeDisabled()
    expect(screen.getByTestId('superbot-send')).toBeDisabled()
    expect(screen.getByTestId('superbot-timeline-empty')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-tasks-empty')).toBeInTheDocument()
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
    expect(loading).toHaveTextContent('正在读取超级 Bot 状态…')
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
    expect(alert).toHaveTextContent('读取超级 Bot 状态失败：ledger unavailable')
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
    expect(alert).toHaveTextContent('读取超级 Bot 状态失败')
  })
})

describe('enable and configuration', () => {
  it('enables on an explicit click and disables while preserving records', async () => {
    const host = installHost({
      snapshot: disabledSnapshot({
        messages: [{ id: 'm1', role: 'assistant', text: '旧的记录', at: 1000 }],
        tasks: [liveTask({ id: 'task-old', status: 'completed', detail: '完成' })],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-disabled')

    await user.click(screen.getByRole('button', { name: '启用超级 Bot' }))
    await waitFor(() => expect(screen.getByRole('button', { name: '停用超级 Bot' })).toBeInTheDocument())
    expect(host.commandCalls()[0]).toEqual({ type: 'configure', enabled: true })
    expect(screen.getByRole('switch', { name: '主动跟进' })).toBeEnabled()
    expect(screen.getByTestId('superbot-idle-input')).toBeEnabled()
    expect(screen.getByTestId('superbot-message-m1')).toHaveTextContent('旧的记录')
    expect(screen.getByTestId('superbot-task-task-old')).toHaveTextContent('完成')

    await user.click(screen.getByRole('button', { name: '停用超级 Bot' }))
    await waitFor(() => expect(screen.getByTestId('superbot-disabled')).toBeInTheDocument())
    expect(host.commandCalls()).toContainEqual({ type: 'configure', enabled: false })
    expect(screen.getByTestId('superbot-message-m1')).toHaveTextContent('旧的记录')
    expect(screen.getByTestId('superbot-task-task-old')).toHaveTextContent('完成')
  })

  it('toggles proactive follow-up and validates idle minutes (1..=1440)', async () => {
    const host = installHost({ snapshot: disabledSnapshot({ enabled: true, busy: true }) })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-page')
    expect(screen.getByTestId('superbot-busy')).toHaveTextContent('超级 Bot 正在工作')

    const proactive = screen.getByRole('switch', { name: '主动跟进' })
    expect(proactive).toHaveAttribute('aria-checked', 'false')
    await user.click(proactive)
    await waitFor(() => expect(proactive).toHaveAttribute('aria-checked', 'true'))
    expect(host.commandCalls()).toContainEqual({ type: 'configure', proactive: true })

    const idle = screen.getByTestId('superbot-idle-input')
    await user.clear(idle)
    await user.type(idle, '0')
    await user.click(screen.getByRole('button', { name: '保存' }))
    expect(screen.getByTestId('superbot-idle-error')).toHaveTextContent('1 到 1440')
    expect(host.commandCalls().some((call) => call.type === 'configure' && 'idleMinutes' in call)).toBe(false)

    await user.clear(idle)
    await user.type(idle, '45')
    await user.click(screen.getByRole('button', { name: '保存' }))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'configure', idleMinutes: 45 }),
    )
    expect(idle).toHaveValue(45)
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
    expect(rows[1]).toHaveTextContent('超级 Bot')
    expect(rows[2]).toHaveTextContent('主动跟进')
    expect(rows[3]).toHaveTextContent('系统')
    expect(timeline).toHaveTextContent('待决策：是否含税')
    expect(timeline.textContent).not.toContain('SECRET_THINKING')
    expect(timeline.textContent).not.toContain('SECRET_INSTRUCTION')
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

    const composer = screen.getByRole('textbox', { name: '给超级 Bot 的消息' })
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

  it('shows plan, progress, status and tabId; folds the plan; steers, hands off, stops and stops all', async () => {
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
    // The second task is still queued, so stop-all is available.
    await user.click(screen.getByTestId('superbot-stop-all'))
    await waitFor(() => expect(host.commandCalls()).toContainEqual({ type: 'stop' }))
    await waitFor(() => expect(screen.getByTestId('superbot-task-t2')).toHaveTextContent('已停止'))
  })

  it('stops one task and explains restart-interrupted failures', async () => {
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
    await waitFor(() => expect(screen.queryByTestId('superbot-approval-ap-1')).toBeNull())

    host.setSnapshot(disabledSnapshot({ enabled: true, approvals: [clone(approval)] }))
    await act(async () => host.triggerChanged())
    await screen.findByTestId('superbot-approval-ap-1')
    await user.click(screen.getByTestId('superbot-reject-ap-1'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'decide', id: 'ap-1', approve: false }),
    )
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
    const composer = screen.getByRole('textbox', { name: '给超级 Bot 的消息' })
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
    expect(screen.getByRole('heading', { level: 1, name: 'Super Bot' })).toBeInTheDocument()
    expect(screen.getByText('Proactive follow-ups')).toBeInTheDocument()
    expect(screen.getByText('Timeline')).toBeInTheDocument()
    expect(screen.getByText('Tasks')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-send')).toHaveTextContent('Send')
    expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('Step 1 / 1')
    expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('Browser')
    expect(screen.getByTestId('superbot-approve-ap-1')).toHaveTextContent('Approve')
    expect(screen.getByTestId('superbot-message-m3')).toHaveTextContent('Proactive follow-up')
    expect(page.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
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
      expect(pane).toHaveTextContent('浏览器面板')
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
    await screen.findByTestId('superbot-browser-pane')
    expect(screen.getByTestId('superbot-browser-hint')).toHaveTextContent('浏览器子代理正在使用右侧面板')
    expect(screen.queryByTestId('superbot-browser-close')).toBeNull()

    const user = userEvent.setup()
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
    await waitFor(() => expect(screen.queryByTestId('superbot-browser-hint')).toBeNull())
    expect(screen.getByTestId('superbot-browser-pane')).toBeInTheDocument()
    await user.click(screen.getByTestId('superbot-browser-close'))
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
