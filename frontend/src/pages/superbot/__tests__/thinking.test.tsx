import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  parseSuperbotSnapshot,
  type SuperbotCommand,
  type SuperbotSnapshot,
  type SuperbotTask,
} from '../client'
import { THINKING_REPLACE_EXIT_MS } from '../SuperbotPage'
import { BUSY_OPERATION_MIN_DWELL_MS } from '../liveBusyOperation'
import {
  BUSY_OPERATION_EMOJI,
  busyOperation,
  busyOperationEmoji,
  type BusyOperation,
} from '../busyOperation'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

const USER_MESSAGE: SuperbotSnapshot['messages'][number] = {
  id: 'u1',
  role: 'user',
  text: '帮我看看',
  at: 1000,
}

function snapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    proactiveAutoReply: false,
    idleMinutes: 60,
    busy: true,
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

function liveTask(overrides: Partial<SuperbotTask> = {}): SuperbotTask {
  return {
    id: 'task-live',
    kind: 'action',
    title: '动作 custom_tool',
    status: 'running',
    detail: '',
    ...overrides,
  }
}

function installHost(
  initial: SuperbotSnapshot,
  onCommand?: (request: SuperbotCommand, current: SuperbotSnapshot) => SuperbotSnapshot,
) {
  let current = clone(initial)
  let failSnapshot: string | null = null
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let seq = 0
  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'plugin:event|listen') {
      const callback = callbacks.get(Number(args?.handler))
      if (callback) listeners.set(String(args?.event ?? ''), callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'superbot_snapshot') {
      if (failSnapshot) throw new Error(failSnapshot)
      return clone(current)
    }
    if (command === 'superbot_command') {
      const request = args?.request as SuperbotCommand
      if (onCommand) current = clone(onCommand(request, clone(current)))
      return clone(current)
    }
    if (command === 'schedule_overview') {
      return {
        schedules: [],
        runs: [],
        stats: {
          total: 0,
          enabled: 0,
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
    return null
  })
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: {
      invoke,
      transformCallback: (callback: (event: unknown) => void) => {
        seq += 1
        callbacks.set(seq, callback)
        return seq
      },
    } as unknown as TauriInternals,
  })
  return {
    setSnapshot(next: SuperbotSnapshot) {
      current = clone(next)
    },
    setFailSnapshot(message: string | null) {
      failSnapshot = message
    },
    triggerChanged() {
      const listener = listeners.get('anvil://superbot-changed')
      if (!listener) throw new Error('superbot listener not registered')
      listener({ event: 'anvil://superbot-changed', id: 0, payload: {} })
    },
    triggerBusy(payload: unknown) {
      const listener = listeners.get('anvil://superbot-busy')
      if (!listener) throw new Error('superbot busy listener not registered')
      listener({ event: 'anvil://superbot-busy', id: 0, payload })
    },
    hasListener(event: string) {
      return listeners.has(event)
    },
  }
}

function renderAt() {
  return render(
    <MemoryRouter initialEntries={['/superbot']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function visibleText(element: Element): string {
  const copy = element.cloneNode(true) as Element
  copy.querySelectorAll('.sb-sr-only').forEach((node) => node.remove())
  return copy.textContent ?? ''
}

function thinkingEmoji(placeholder: Element): string {
  return placeholder.querySelector('.sb-thinking-emoji')?.textContent ?? ''
}

function thinkingDotSpans(placeholder: Element): Element[] {
  return Array.from(placeholder.querySelectorAll('.sb-thinking-dots .sb-thinking-dot'))
}

async function flushAsync(times = 8) {
  await act(async () => {
    for (let index = 0; index < times; index += 1) await Promise.resolve()
  })
}

/** Host whose `send` command starts/continues a busy turn with the new user message. */
function installFollowUpHost(initial: SuperbotSnapshot) {
  let userCount = initial.messages.filter((message) => message.role === 'user').length
  return installHost(initial, (request, current) => {
    if (request.type !== 'send') return current
    userCount += 1
    return {
      ...current,
      busy: true,
      messages: [
        ...current.messages,
        {
          id: `msg-user-${userCount}`,
          role: 'user',
          text: request.text,
          at: 2000 + userCount,
        },
      ],
    }
  })
}

function typeAndSend(text: string) {
  fireEvent.change(screen.getByTestId('superbot-composer'), { target: { value: text } })
  fireEvent.click(screen.getByTestId('superbot-send'))
}

function cssBlock(css: string, selector: string): string {
  const start = css.indexOf(selector)
  if (start < 0) throw new Error(`missing CSS selector: ${selector}`)
  const open = css.indexOf('{', start)
  if (open < 0) throw new Error(`missing CSS block: ${selector}`)
  let depth = 0
  for (let index = open; index < css.length; index += 1) {
    if (css[index] === '{') depth += 1
    if (css[index] === '}') {
      depth -= 1
      if (depth === 0) return css.slice(open + 1, index)
    }
  }
  throw new Error(`unterminated CSS block: ${selector}`)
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

describe('busy operation derived from the host snapshot', () => {
  it('selects one deterministic emoji per real host task shape', () => {
    const cases: Array<{
      title: string
      task: SuperbotTask
      operation: BusyOperation
      emoji: string
    }> = [
      {
        title: 'search action',
        task: liveTask({ title: '动作 search_sessions' }),
        operation: 'search',
        emoji: '🔍',
      },
      {
        title: 'read/list action',
        task: liveTask({ title: '动作 list_models' }),
        operation: 'read',
        emoji: '📖',
      },
      {
        title: 'write/create action',
        task: liveTask({ title: '动作 create_bot' }),
        operation: 'write',
        emoji: '✍️',
      },
      {
        title: 'generic action fallback',
        task: liveTask({ title: '动作 delegate_to_bot' }),
        operation: 'tool',
        emoji: '🛠️',
      },
      {
        title: 'browser task keeps browser even with snapshot/read detail',
        task: liveTask({
          kind: 'browser',
          title: '查价',
          detail: 'browser-operator 第 3 步：snapshot 成功 · 读取页面',
        }),
        operation: 'browser',
        emoji: '🌐',
      },
      {
        title: 'subagent task',
        task: liveTask({ kind: 'subagent', title: '子代理：scout（async）', detail: '运行中' }),
        operation: 'subagent',
        emoji: '🤖',
      },
      {
        title: 'schedule action keeps schedule over create',
        task: liveTask({ title: '动作 create_schedule' }),
        operation: 'schedule',
        emoji: '⏰',
      },
      {
        title: 'memory search keeps memory over search',
        task: liveTask({ title: '动作 search_memory' }),
        operation: 'memory',
        emoji: '🧠',
      },
      {
        title: 'channel list keeps channel over list',
        task: liveTask({ title: '动作 list_channels' }),
        operation: 'channel',
        emoji: '✉️',
      },
      {
        title: 'meeting action',
        task: liveTask({ title: '动作 record_meeting' }),
        operation: 'meeting',
        emoji: '🎙️',
      },
      {
        title: 'awaiting approval overrides the action category',
        task: liveTask({
          title: '动作 create_bot',
          status: 'awaiting_approval',
          detail: '等待用户确认',
        }),
        operation: 'approval',
        emoji: '⏳',
      },
    ]
    for (const item of cases) {
      expect(busyOperation({ tasks: [item.task] }), item.title).toBe(item.operation)
      expect(busyOperationEmoji({ tasks: [item.task] }), item.title).toBe(item.emoji)
    }
    expect(busyOperation({ tasks: [] })).toBe('thinking')
    expect(busyOperationEmoji({ tasks: [] })).toBe(BUSY_OPERATION_EMOJI.thinking)
    expect(BUSY_OPERATION_EMOJI.thinking).toBe('🤔')
    expect(new Set(Object.values(BUSY_OPERATION_EMOJI)).size).toBe(
      Object.keys(BUSY_OPERATION_EMOJI).length,
    )
  })

  it('ranks live tasks deterministically and ignores finished ones', () => {
    const failed = liveTask({ id: 'old', title: '动作 create_bot', status: 'completed', createdAt: 900 })
    const search = liveTask({ id: 'search', title: '动作 search_sessions', createdAt: 200 })
    const browser = liveTask({ id: 'browser', kind: 'browser', title: '查价', createdAt: 100 })
    const browserQueued = liveTask({
      id: 'browser-queued',
      kind: 'browser',
      title: '排队任务',
      status: 'queued',
      createdAt: 110,
    })
    const subagent = liveTask({
      id: 'subagent',
      kind: 'subagent',
      title: '子代理：scout（async）',
      status: 'running',
      createdAt: 300,
    })
    const waiting = liveTask({
      id: 'waiting',
      title: '动作 create_bot',
      status: 'awaiting_approval',
      detail: '等待用户确认',
      createdAt: 400,
    })

    // Browser work outranks action work regardless of host order/timestamp.
    expect(busyOperationEmoji({ tasks: [search, browser, failed] })).toBe('🌐')
    expect(busyOperationEmoji({ tasks: [browserQueued, search] })).toBe('🌐')
    // Running action work outranks running subagent and idle approvals.
    expect(busyOperationEmoji({ tasks: [waiting, subagent, search] })).toBe('🔍')
    expect(busyOperationEmoji({ tasks: [waiting, subagent] })).toBe('🤖')
    expect(busyOperationEmoji({ tasks: [waiting, failed] })).toBe('⏳')
    // Only finished tasks keep the pure thinking emoji.
    expect(busyOperationEmoji({ tasks: [failed] })).toBe('🤔')

    const older = liveTask({ id: 'older', title: '动作 create_bot', createdAt: 100 })
    const newer = liveTask({ id: 'newer', title: '动作 search_sessions', createdAt: 200 })
    expect(busyOperationEmoji({ tasks: [older, newer] })).toBe('🔍')
    // Equal createdAt falls back to the newer host snapshot entry.
    expect(busyOperationEmoji({ tasks: [older, liveTask({ id: 'same', title: '动作 list_models', createdAt: 100 })] })).toBe('📖')
    // Older hosts without createdAt also treat the later snapshot entry as newest.
    const noStampOlder = liveTask({ id: 'a', title: '动作 create_bot' })
    const noStampNewer = liveTask({ id: 'b', title: '动作 search_sessions' })
    expect(busyOperationEmoji({ tasks: [noStampOlder, noStampNewer] })).toBe('🔍')
  })

  it('prefers the host busyOperation field and falls back to legacy tasks', () => {
    const operations: Array<{ operation: BusyOperation; emoji: string }> = [
      { operation: 'thinking', emoji: '🤔' },
      { operation: 'search', emoji: '🔍' },
      { operation: 'browser', emoji: '🌐' },
      { operation: 'subagent', emoji: '🤖' },
      { operation: 'read', emoji: '📖' },
      { operation: 'write', emoji: '✍️' },
      { operation: 'tool', emoji: '🛠️' },
      { operation: 'schedule', emoji: '⏰' },
      { operation: 'memory', emoji: '🧠' },
      { operation: 'channel', emoji: '✉️' },
      { operation: 'approval', emoji: '⏳' },
      { operation: 'meeting', emoji: '🎙️' },
      { operation: 'replying', emoji: '💬' },
    ]
    for (const item of operations) {
      expect(busyOperation({ tasks: [], busyOperation: item.operation }), item.operation).toBe(
        item.operation,
      )
      expect(
        busyOperationEmoji({ tasks: [], busyOperation: item.operation }),
        item.operation,
      ).toBe(item.emoji)
    }
    // The live host field outranks legacy task hints even when both exist.
    const browserTask = liveTask({ id: 'b', kind: 'browser', title: '查价' })
    expect(busyOperation({ tasks: [browserTask], busyOperation: 'search' })).toBe('search')
    expect(busyOperationEmoji({ tasks: [browserTask], busyOperation: 'search' })).toBe('🔍')
    // Missing or unknown values fall back to the legacy task classification.
    expect(busyOperation({ tasks: [browserTask] })).toBe('browser')
    expect(
      busyOperation({ tasks: [browserTask], busyOperation: 'unknown' as BusyOperation }),
    ).toBe('browser')
    expect(
      busyOperationEmoji({ tasks: [], busyOperation: 'unknown' as BusyOperation }),
    ).toBe('🤔')
  })

  it('parses busyOperation strictly while tolerating older snapshots', () => {
    const raw = clone(snapshot({ busy: true })) as unknown as Record<string, unknown>
    delete raw.busyOperation
    expect(parseSuperbotSnapshot(raw).busyOperation).toBeUndefined()
    expect(
      parseSuperbotSnapshot({ ...raw, busyOperation: null }).busyOperation,
    ).toBeUndefined()
    expect(
      parseSuperbotSnapshot({ ...raw, busyOperation: 'browser' }).busyOperation,
    ).toBe('browser')
    expect(() =>
      parseSuperbotSnapshot({ ...raw, busyOperation: 'dancing' }),
    ).toThrow(/busyOperation/)
    expect(() =>
      parseSuperbotSnapshot({ ...raw, busyOperation: 7 }),
    ).toThrow(/busyOperation/)
  })
})

describe('thinking placeholder', () => {
  it('renders a quiet pill with the operation emoji and three separate dot spans while busy', async () => {
    window.localStorage.setItem('anvil.superbot.taskDebug', '1')
    const host = installHost(
      snapshot({
        busy: true,
        messages: [USER_MESSAGE],
        tasks: [
          {
            id: 't1',
            kind: 'action',
            title: '动作 create_bot',
            status: 'completed',
            detail: '已完成',
          },
        ],
      }),
    )
    renderAt()
    const placeholder = await screen.findByTestId('superbot-thinking-placeholder')
    expect(placeholder).toHaveClass('sb-message', 'sb-message-assistant', 'sb-message-thinking')
    expect(placeholder.querySelector('.sb-thinking-bubble')).toHaveAttribute('role', 'status')
    expect(placeholder.querySelectorAll('.sb-thinking-emoji')).toHaveLength(1)
    expect(placeholder.querySelectorAll('.sb-thinking-dots')).toHaveLength(1)
    expect(placeholder.querySelector('.sb-thinking-emoji')).toHaveAttribute('aria-hidden', 'true')
    expect(placeholder.querySelector('.sb-thinking-dots')).toHaveAttribute('aria-hidden', 'true')
    expect(placeholder.querySelector('.sb-thinking-dots')?.textContent).toBe('')
    expect(placeholder.querySelector('.sb-thinking-bubble .sb-sr-only')?.textContent).toBe(
      '正在处理…',
    )
    expect(thinkingEmoji(placeholder)).toBe('🤔')
    const dots = thinkingDotSpans(placeholder)
    expect(dots).toHaveLength(3)
    for (const dot of dots) {
      expect(dot).toHaveAttribute('aria-hidden', 'true')
      expect(dot.textContent).toBe('')
    }
    // Visible text is the emoji only: no punctuation cycling and no process text.
    expect(visibleText(placeholder)).toBe('🤔')
    expect(visibleText(placeholder)).not.toMatch(/[.…]/)
    expect(placeholder.textContent).not.toContain('动作 create_bot')
    expect(placeholder.textContent).not.toContain('已完成')
    expect(placeholder.textContent).not.toMatch(/工具|搜索|思考|调用|thinking|search|tool/i)
    expect(placeholder.textContent).not.toContain('✨')
    // Task cards stay separate real records alongside the placeholder.
    expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('动作 create_bot')

    // The next assistant reply hides the placeholder; dots are plain CSS, no timers.
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          USER_MESSAGE,
          { id: 'a1', role: 'assistant', text: '已准备好。', at: 2000 },
        ],
        tasks: [],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull())
  })

  it('switches the emoji live from the host snapshot for every operation family', async () => {
    const host = installHost(
      snapshot({
        busy: true,
        messages: [USER_MESSAGE],
        tasks: [liveTask({ id: 'first', title: '动作 search_sessions' })],
      }),
    )
    renderAt()
    const initial = await screen.findByTestId('superbot-thinking-placeholder')
    expect(thinkingEmoji(initial)).toBe('🔍')
    expect(visibleText(initial)).toBe('🔍')
    expect(thinkingDotSpans(initial)).toHaveLength(3)

    const steps: Array<{ tasks: SuperbotTask[]; emoji: string }> = [
      { tasks: [], emoji: '🤔' },
      { tasks: [liveTask({ id: 'search', title: '动作 search_sessions' })], emoji: '🔍' },
      { tasks: [liveTask({ id: 'tool', title: '动作 delegate_to_bot' })], emoji: '🛠️' },
      {
        tasks: [
          liveTask({
            id: 'browser',
            kind: 'browser',
            title: '查价',
            detail: 'browser-operator 第 3 步：snapshot 成功 · 读取页面',
          }),
        ],
        emoji: '🌐',
      },
      {
        tasks: [
          liveTask({ id: 'subagent', kind: 'subagent', title: '子代理：scout（async）', detail: '运行中' }),
        ],
        emoji: '🤖',
      },
      { tasks: [liveTask({ id: 'read', title: '动作 list_models' })], emoji: '📖' },
      { tasks: [liveTask({ id: 'write', title: '动作 create_bot' })], emoji: '✍️' },
      { tasks: [liveTask({ id: 'schedule', title: '动作 create_schedule' })], emoji: '⏰' },
      { tasks: [liveTask({ id: 'memory', title: '动作 search_memory' })], emoji: '🧠' },
      { tasks: [liveTask({ id: 'channel', title: '动作 list_channels' })], emoji: '✉️' },
      { tasks: [liveTask({ id: 'meeting', title: '动作 record_meeting' })], emoji: '🎙️' },
      {
        tasks: [
          liveTask({
            id: 'approval',
            title: '动作 create_bot',
            status: 'awaiting_approval',
            detail: '等待用户确认',
          }),
        ],
        emoji: '⏳',
      },
    ]
    for (const step of steps) {
      host.setSnapshot(snapshot({ busy: true, messages: [USER_MESSAGE], tasks: step.tasks }))
      await act(async () => {
        host.triggerChanged()
      })
      await waitFor(() =>
        expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe(step.emoji),
      )
      const placeholder = screen.getByTestId('superbot-thinking-placeholder')
      expect(visibleText(placeholder)).toBe(step.emoji)
      expect(thinkingDotSpans(placeholder)).toHaveLength(3)
      expect(placeholder.textContent).not.toMatch(/工具|搜索|思考|调用|thinking|search|tool/i)
    }
  })

  it('switches the emoji in place from live host operations without remounting the pill', async () => {
    const host = installHost(
      snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'browser' }),
    )
    renderAt()
    const initial = await screen.findByTestId('superbot-thinking-placeholder')
    expect(thinkingEmoji(initial)).toBe('🌐')
    expect(thinkingDotSpans(initial)).toHaveLength(3)
    expect(initial).toHaveAttribute('data-phase', 'entering')

    const transitions: Array<{ busyOperation: BusyOperation; emoji: string }> = [
      { busyOperation: 'search', emoji: '🔍' },
      { busyOperation: 'tool', emoji: '🛠️' },
      { busyOperation: 'write', emoji: '✍️' },
      { busyOperation: 'approval', emoji: '⏳' },
      { busyOperation: 'thinking', emoji: '🤔' },
    ]
    for (const step of transitions) {
      host.setSnapshot(
        snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: step.busyOperation }),
      )
      await act(async () => {
        host.triggerChanged()
      })
      await waitFor(() =>
        expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe(
          step.emoji,
        ),
      )
      const pill = screen.getByTestId('superbot-thinking-placeholder')
      // Same DOM node: only the emoji text updates, no enter/leave replay.
      expect(pill).toBe(initial)
      expect(pill).toHaveAttribute('data-phase', 'entering')
      expect(thinkingDotSpans(pill)).toHaveLength(3)
      expect(visibleText(pill)).toBe(step.emoji)
      expect(pill.textContent).not.toMatch(/工具|搜索|思考|调用|thinking|search|tool/i)
    }

    // A host field wins over legacy task rows; removing it falls back to tasks.
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [USER_MESSAGE],
        busyOperation: 'search',
        tasks: [liveTask({ id: 'browser', kind: 'browser', title: '查价' })],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() =>
      expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe('🔍'),
    )
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [USER_MESSAGE],
        tasks: [liveTask({ id: 'browser', kind: 'browser', title: '查价' })],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() =>
      expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe('🌐'),
    )
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(initial)
  })

  it('keeps the follow-up leave/enter replacement while the emoji switches live', async () => {
    const host = installFollowUpHost(
      snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'browser' }),
    )
    renderAt()
    const initial = await screen.findByTestId('superbot-thinking-placeholder')
    expect(thinkingEmoji(initial)).toBe('🌐')

    typeAndSend('先改成搜索')
    await flushAsync()
    const leaving = screen.getByTestId('superbot-thinking-placeholder')
    expect(leaving).toHaveAttribute('data-phase', 'leaving')
    expect(leaving).toHaveAttribute('data-processing-key', 'u1')
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          USER_MESSAGE,
          { id: 'msg-user-2', role: 'user', text: '先改成搜索', at: 2001 },
        ],
        busyOperation: 'search',
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() =>
      expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe('🔍'),
    )
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(leaving)
    expect(leaving).toHaveAttribute('data-phase', 'leaving')

    await waitFor(() =>
      expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
        'data-processing-key',
        'msg-user-2',
      ),
    )
    const entered = screen.getByTestId('superbot-thinking-placeholder')
    expect(entered).not.toBe(leaving)
    expect(entered).toHaveAttribute('data-phase', 'entering')
    expect(thinkingEmoji(entered)).toBe('🔍')
    expect(thinkingDotSpans(entered)).toHaveLength(3)
  })

  it('hides the placeholder when the next assistant reply arrives or the bot settles', async () => {
    const host = installHost(
      snapshot({
        messages: [USER_MESSAGE],
      }),
    )
    renderAt()
    await screen.findByTestId('superbot-thinking-placeholder')

    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          USER_MESSAGE,
          { id: 'a1', role: 'assistant', text: '已准备好。', at: 2000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull())

    host.setSnapshot(
      snapshot({
        busy: false,
        messages: [{ id: 'u2', role: 'user', text: '再来一次', at: 3000 }],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull())
  })

  it('does not show the placeholder when disabled, already answered, or the snapshot read fails', async () => {
    installHost(
      snapshot({
        enabled: false,
        busy: true,
        messages: [{ id: 'u1', role: 'user', text: '未启用', at: 1000 }],
      }),
    )
    const view = renderAt()
    await screen.findByTestId('superbot-disabled')
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    view.unmount()

    const answered = installHost(
      snapshot({
        busy: true,
        messages: [
          { id: 'u1', role: 'user', text: '问', at: 1000 },
          { id: 'a1', role: 'assistant', text: '答', at: 2000 },
        ],
      }),
    )
    const second = renderAt()
    await screen.findByTestId('superbot-message-a1')
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    answered.setSnapshot(
      snapshot({
        messages: [{ id: 'u2', role: 'user', text: '新问题', at: 3000 }],
      }),
    )
    await act(async () => {
      answered.triggerChanged()
    })
    await screen.findByTestId('superbot-thinking-placeholder')
    answered.setFailSnapshot('ledger unavailable')
    await act(async () => {
      answered.triggerChanged()
    })
    await screen.findByTestId('superbot-error')
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    second.unmount()
  })

  it('animates only the three dot spans and keeps them static under reduced motion', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/superbot/superbot.css'), 'utf8')
    for (const token of [
      '.sb-message-thinking',
      '.sb-thinking-bubble',
      '.sb-thinking-emoji',
      '.sb-thinking-emoji-glyph',
      '.sb-thinking-dots',
      '.sb-thinking-dot',
      '@keyframes sb-thinking-dot-pulse',
      '@keyframes sb-thinking-emoji-pop',
      '@keyframes sb-user-enter',
      '@keyframes sb-assistant-enter',
      '@keyframes sb-check-pop',
      'scroll-behavior: auto',
    ]) {
      expect(css, token).toContain(token)
    }    expect(css).not.toContain('sb-thinking-bounce')
    expect(css).not.toMatch(/@keyframes\s+sb-thinking\s*\{/)
    expect(css).not.toContain('will-change')

    const emojiBlock = cssBlock(css, '.sb-thinking-emoji {')
    const dotsBlock = cssBlock(css, '.sb-thinking-dots {')
    const dotBlock = cssBlock(css, '.sb-thinking-dot {')
    const bubbleBlock = cssBlock(css, '.sb-thinking-bubble {')
    const assistantBlock = cssBlock(css, '.sb-bubble-assistant {')

    // Quiet rounded pill: existing surface background, pill radius, centered.
    expect(assistantBlock).toContain('background: var(--surface-2)')
    expect(bubbleBlock).toContain('display: inline-flex')
    expect(bubbleBlock).toContain('align-items: center')
    expect(bubbleBlock).toContain('justify-content: center')
    expect(bubbleBlock).toContain('border-radius: var(--r-full)')
    expect(bubbleBlock).not.toMatch(/animation|transform|translate|scale|rotate|will-change/)

    // The emoji and dot container stay static; only the keyed inner glyph swaps.
    for (const block of [emojiBlock, dotsBlock]) {
      expect(block).not.toMatch(/animation|transform|translate|scale|rotate|will-change/)
    }
    const glyphBlock = cssBlock(css, '.sb-thinking-emoji-glyph {')
    expect(glyphBlock).toContain('animation: sb-thinking-emoji-pop')
    expect(glyphBlock).toContain('var(--motion-base)')
    expect(dotsBlock).toContain('display: inline-flex')
    expect(dotsBlock).toContain('align-items: center')
    expect(dotsBlock).toContain('gap: ')

    // Three round dots sized ~6-7px in the semantic muted token.
    expect(dotBlock).toContain('width: 6px')
    expect(dotBlock).toContain('height: 6px')
    expect(dotBlock).toContain('border-radius: var(--r-full)')
    expect(dotBlock).toContain('background: var(--muted)')
    expect(dotBlock).toContain('animation: sb-thinking-dot-pulse')
    expect(dotBlock).toContain('infinite')

    const stagger = [1, 2, 3].map((nth) =>
      cssBlock(css, `.sb-thinking-dot:nth-child(${nth}) {`),
    )
    for (const block of stagger) expect(block).toContain('animation-delay:')
    expect(new Set(stagger.map((block) => block.trim())).size).toBe(3)

    const userBlock = cssBlock(css, '.sb-bubble-user {')
    expect(userBlock).toContain('animation: sb-user-enter')
    expect(assistantBlock).toContain('animation: sb-assistant-enter')
    expect(css).toContain('.sb-approval-choice.is-selected')
    // The stream follows the tail immediately so an intermediate smooth-scroll
    // event cannot be mistaken for the reader leaving the bottom.
    expect(cssBlock(css, '.sb-stream {')).toContain('scroll-behavior: auto')

    const reduced = css.slice(css.lastIndexOf('@media (prefers-reduced-motion: reduce)'))
    expect(reduced).toContain('scroll-behavior: auto')
    expect(reduced).toContain('.sb-thinking-emoji-glyph')
    expect(reduced).toMatch(/\.sb-thinking-dot\s*,/)
    expect(reduced).toContain('animation: none')
    expect(reduced).toContain('transition: none')

    // Every keyframe only keys transform/opacity (no layout or
    // translate/rotate/scale keyframe left for the thinking placeholder).
    for (const keyframe of [
      'sb-thinking-dot-pulse',
      'sb-thinking-emoji-pop',
      'sb-user-enter',
      'sb-assistant-enter',
      'sb-check-pop',
      'sb-schedule-panel-in',
    ]) {
      const block = cssBlock(css, `@keyframes ${keyframe} {`)
      const properties = [...block.matchAll(/([a-z-]+)\s*:/g)].map((match) => match[1])
      expect(properties.length, keyframe).toBeGreaterThan(0)
      for (const property of properties) {
        expect(['opacity', 'transform'], `${keyframe}:${property}`).toContain(property)
      }
    }
    expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla|oklch|oklab|lab|lch)\(/)
  })
})

describe('processing pill replacement on a busy follow-up', () => {
  it('lets the previous pill leave, enters a new pill keyed by the follow-up, then settles on the reply', async () => {
    const host = installFollowUpHost(snapshot({ busy: true, messages: [USER_MESSAGE] }))
    renderAt()
    const initial = await screen.findByTestId('superbot-thinking-placeholder')
    expect(initial).toHaveAttribute('data-processing-key', 'u1')
    expect(initial).toHaveAttribute('data-phase', 'entering')
    expect(initial).toHaveClass('is-entering')
    expect(initial).not.toHaveClass('is-leaving')
    expect(thinkingEmoji(initial)).toBe('🤔')
    expect(thinkingDotSpans(initial)).toHaveLength(3)

    // Follow-up while the turn is busy: the old pill leaves and a new message lands.
    typeAndSend('算了，关掉这个页面吧')
    await flushAsync()
    expect(screen.getByTestId('superbot-message-msg-user-2')).toHaveTextContent('算了，关掉这个页面吧')
    expect(screen.getByTestId('superbot-composer')).toHaveValue('')
    const leaving = screen.getByTestId('superbot-thinking-placeholder')
    expect(leaving).toHaveAttribute('data-processing-key', 'u1')
    expect(leaving).toHaveAttribute('data-phase', 'leaving')
    expect(leaving).toHaveClass('is-leaving')
    expect(leaving).not.toHaveClass('is-entering')
    expect(leaving.querySelector('.sb-thinking-bubble')).toHaveAttribute('role', 'status')
    expect(screen.getAllByTestId('superbot-thinking-placeholder')).toHaveLength(1)

    // After the exit window the latest key enters as a fresh node.
    await waitFor(() =>
      expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
        'data-processing-key',
        'msg-user-2',
      ),
    )
    const entered = screen.getByTestId('superbot-thinking-placeholder')
    expect(entered).not.toBe(leaving)
    expect(entered).toHaveAttribute('data-phase', 'entering')
    expect(entered).toHaveClass('is-entering')
    expect(entered).not.toHaveClass('is-leaving')
    expect(screen.getAllByTestId('superbot-thinking-placeholder')).toHaveLength(1)
    expect(thinkingDotSpans(entered)).toHaveLength(3)
    expect(visibleText(entered)).toBe('🤔')
    expect(entered.textContent).not.toContain('算了，关掉这个页面吧')

    // The new assistant reply settles the replacement; nothing lingers.
    host.setSnapshot(
      snapshot({
        busy: false,
        messages: [
          USER_MESSAGE,
          { id: 'msg-user-2', role: 'user', text: '算了，关掉这个页面吧', at: 2001 },
          { id: 'a2', role: 'assistant', text: '好的，已停止。', at: 3000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() =>
      expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull(),
    )
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
  })

  it('settles on the latest follow-up key when another message is sent during the exit animation', async () => {
    installFollowUpHost(snapshot({ busy: true, messages: [USER_MESSAGE] }))
    renderAt()
    await screen.findByTestId('superbot-thinking-placeholder')

    vi.useFakeTimers()
    typeAndSend('第二条')
    await flushAsync()
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-phase',
      'leaving',
    )
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-processing-key',
      'u1',
    )

    // Part-way through the exit, a third message arrives.
    await act(async () => {
      vi.advanceTimersByTime(60)
    })
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-phase',
      'leaving',
    )
    typeAndSend('第三条')
    await flushAsync()
    expect(screen.getAllByTestId('superbot-thinking-placeholder')).toHaveLength(1)
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-processing-key',
      'u1',
    )

    // The single exit timer still lands on the newest key, never the superseded one.
    await act(async () => {
      vi.advanceTimersByTime(THINKING_REPLACE_EXIT_MS - 60)
    })
    expect(screen.getAllByTestId('superbot-thinking-placeholder')).toHaveLength(1)
    const latest = screen.getByTestId('superbot-thinking-placeholder')
    expect(latest).toHaveAttribute('data-processing-key', 'msg-user-3')
    expect(latest).toHaveAttribute('data-phase', 'entering')
    expect(latest).toHaveClass('is-entering')
    expect(screen.queryByTestId('superbot-message-msg-user-3')).toHaveTextContent('第三条')
    expect(screen.queryByTestId('superbot-message-msg-user-2')).toHaveTextContent('第二条')

    // No stale timer resurrects the superseded key afterwards.
    await act(async () => {
      vi.advanceTimersByTime(1_000)
    })
    expect(screen.getAllByTestId('superbot-thinking-placeholder')).toHaveLength(1)
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-processing-key',
      'msg-user-3',
    )
  })

  it('drops the pending replacement when the turn settles and enters the next turn cleanly', async () => {
    const host = installFollowUpHost(snapshot({ busy: true, messages: [USER_MESSAGE] }))
    renderAt()
    await screen.findByTestId('superbot-thinking-placeholder')

    vi.useFakeTimers()
    typeAndSend('第二条')
    await flushAsync()
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-phase',
      'leaving',
    )

    // The host settles before the exit timer fires: no pill at all.
    host.setSnapshot(
      snapshot({
        busy: false,
        messages: [
          USER_MESSAGE,
          { id: 'msg-user-2', role: 'user', text: '第二条', at: 2001 },
          { id: 'a2', role: 'assistant', text: '已处理完。', at: 3000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await flushAsync()
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()

    // A new busy turn afterwards enters directly for its own user message.
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          USER_MESSAGE,
          { id: 'msg-user-2', role: 'user', text: '第二条', at: 2001 },
          { id: 'a2', role: 'assistant', text: '已处理完。', at: 3000 },
          { id: 'u3', role: 'user', text: '新任务', at: 4000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await flushAsync()
    expect(screen.getAllByTestId('superbot-thinking-placeholder')).toHaveLength(1)
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-processing-key',
      'u3',
    )
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-phase',
      'entering',
    )

    // The discarded exit timer for `msg-user-2` cannot take over the new turn.
    await act(async () => {
      vi.advanceTimersByTime(1_000)
    })
    expect(screen.getAllByTestId('superbot-thinking-placeholder')).toHaveLength(1)
    expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
      'data-processing-key',
      'u3',
    )
  })

  it('enters directly on a non-busy send with no exit phase for a previous pill', async () => {
    const host = installFollowUpHost(
      snapshot({
        busy: false,
        messages: [
          USER_MESSAGE,
          { id: 'a1', role: 'assistant', text: '第一轮已完成。', at: 2000 },
        ],
      }),
    )
    renderAt()
    await screen.findByTestId('superbot-message-a1')
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()

    typeAndSend('继续昨天的任务')
    await flushAsync()
    const entered = screen.getByTestId('superbot-thinking-placeholder')
    expect(entered).toHaveAttribute('data-processing-key', 'msg-user-2')
    expect(entered).toHaveAttribute('data-phase', 'entering')
    expect(entered).toHaveClass('is-entering')
    expect(entered).not.toHaveClass('is-leaving')

    host.setSnapshot(
      snapshot({
        busy: false,
        messages: [
          USER_MESSAGE,
          { id: 'a1', role: 'assistant', text: '第一轮已完成。', at: 2000 },
          { id: 'msg-user-2', role: 'user', text: '继续昨天的任务', at: 3000 },
          { id: 'a2', role: 'assistant', text: '继续完成。', at: 4000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() =>
      expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull(),
    )
    expect(screen.getByTestId('superbot-message-a2')).toHaveTextContent('继续完成。')
  })

  it('defines leave/enter keyframes and disables them under reduced motion', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/superbot/superbot.css'), 'utf8')
    expect(THINKING_REPLACE_EXIT_MS).toBeGreaterThanOrEqual(120)
    expect(THINKING_REPLACE_EXIT_MS).toBeLessThanOrEqual(220)

    const leaveBlock = cssBlock(css, '.sb-message-thinking.is-leaving .sb-thinking-bubble {')
    expect(leaveBlock).toContain('animation: sb-thinking-leave')
    expect(leaveBlock).toContain('var(--motion-base)')
    const enterBlock = cssBlock(css, '.sb-message-thinking.is-entering .sb-thinking-bubble {')
    expect(enterBlock).toContain('animation: sb-thinking-enter')
    expect(enterBlock).toContain('var(--motion-slow)')

    // Both replacement keyframes only animate transform/opacity.
    for (const keyframe of ['sb-thinking-leave', 'sb-thinking-enter']) {
      const block = cssBlock(css, `@keyframes ${keyframe} {`)
      const properties = [...block.matchAll(/([a-z-]+)\s*:/g)].map((match) => match[1])
      expect(properties.length, keyframe).toBeGreaterThan(0)
      for (const property of properties) {
        expect(['opacity', 'transform'], `${keyframe}:${property}`).toContain(property)
      }
    }

    // The static pill stays static: phases live on the keyed message row.
    const bubbleBlock = cssBlock(css, '.sb-thinking-bubble {')
    expect(bubbleBlock).not.toMatch(/animation|transform|translate|scale|rotate|will-change/)

    const reduced = css.slice(css.lastIndexOf('@media (prefers-reduced-motion: reduce)'))
    expect(reduced).toContain('.sb-message-thinking.is-leaving .sb-thinking-bubble')
    expect(reduced).toContain('.sb-message-thinking.is-entering .sb-thinking-bubble')
    expect(reduced).toContain('animation: none')
  })
})

describe('live busy operation events', () => {
  it('switches the emoji from busy events and holds each operation for the minimum dwell', async () => {
    const host = installHost(
      snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'thinking' }),
    )
    renderAt()
    const pill = await screen.findByTestId('superbot-thinking-placeholder')
    expect(thinkingEmoji(pill)).toBe('🤔')
    await waitFor(() => expect(host.hasListener('anvil://superbot-busy')).toBe(true))
    expect(BUSY_OPERATION_MIN_DWELL_MS).toBe(450)

    vi.useFakeTimers()
    await act(async () => {
      host.triggerBusy({ operation: 'browser' })
    })
    expect(thinkingEmoji(pill)).toBe('🌐')
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(pill)

    await act(async () => {
      vi.advanceTimersByTime(100)
    })
    await act(async () => {
      host.triggerBusy({ operation: 'search' })
    })
    expect(thinkingEmoji(pill)).toBe('🌐')
    await act(async () => {
      vi.advanceTimersByTime(50)
    })
    await act(async () => {
      host.triggerBusy({ operation: 'write' })
    })
    expect(thinkingEmoji(pill)).toBe('🌐')
    // 449ms after browser took over: the latest pending write is still held.
    await act(async () => {
      vi.advanceTimersByTime(BUSY_OPERATION_MIN_DWELL_MS - 151)
    })
    expect(thinkingEmoji(pill)).toBe('🌐')
    await act(async () => {
      vi.advanceTimersByTime(1)
    })
    expect(thinkingEmoji(pill)).toBe('✍️')
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(pill)
    expect(visibleText(pill)).toBe('✍️')

    // A repeated same-value event never extends the dwell: read waits only
    // until 450ms after write took over, not 450ms after the repeat.
    await act(async () => {
      vi.advanceTimersByTime(100)
    })
    await act(async () => {
      host.triggerBusy({ operation: 'write' })
    })
    await act(async () => {
      host.triggerBusy({ operation: 'read' })
    })
    expect(thinkingEmoji(pill)).toBe('✍️')
    await act(async () => {
      vi.advanceTimersByTime(BUSY_OPERATION_MIN_DWELL_MS - 101)
    })
    expect(thinkingEmoji(pill)).toBe('✍️')
    await act(async () => {
      vi.advanceTimersByTime(1)
    })
    expect(thinkingEmoji(pill)).toBe('📖')
    expect(visibleText(pill)).toBe('📖')
    expect(thinkingDotSpans(pill)).toHaveLength(3)
  })

  it('clears the live override and pending dwell on a null busy event', async () => {
    const host = installHost(
      snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'search' }),
    )
    renderAt()
    const pill = await screen.findByTestId('superbot-thinking-placeholder')
    expect(thinkingEmoji(pill)).toBe('🔍')
    await waitFor(() => expect(host.hasListener('anvil://superbot-busy')).toBe(true))
    vi.useFakeTimers()
    await act(async () => {
      host.triggerBusy({ operation: 'browser' })
    })
    expect(thinkingEmoji(pill)).toBe('🌐')
    await act(async () => {
      host.triggerBusy({ operation: 'write' })
    })
    expect(thinkingEmoji(pill)).toBe('🌐')
    await act(async () => {
      host.triggerBusy({ operation: null })
    })
    // The snapshot fallback shows immediately; no pending write fires later.
    expect(thinkingEmoji(pill)).toBe('🔍')
    await act(async () => {
      vi.advanceTimersByTime(BUSY_OPERATION_MIN_DWELL_MS * 3)
    })
    expect(thinkingEmoji(pill)).toBe('🔍')
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(pill)
  })

  it('drops the live override and dwell timer on a new user message, reply or settle', async () => {
    const host = installHost(
      snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'thinking' }),
    )
    renderAt()
    const pill = await screen.findByTestId('superbot-thinking-placeholder')
    await waitFor(() => expect(host.hasListener('anvil://superbot-busy')).toBe(true))
    vi.useFakeTimers()
    await act(async () => {
      host.triggerBusy({ operation: 'browser' })
    })
    await act(async () => {
      host.triggerBusy({ operation: 'write' })
    })
    expect(thinkingEmoji(pill)).toBe('🌐')

    // A steer/newest user message ends the previous turn's live override.
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          USER_MESSAGE,
          { id: 'u2', role: 'user', text: '换一个', at: 2000 },
        ],
        busyOperation: 'read',
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await flushAsync()
    expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe('📖')
    await act(async () => {
      vi.advanceTimersByTime(BUSY_OPERATION_MIN_DWELL_MS)
    })
    expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe('📖')

    // Settling with an assistant reply hides the pill; no old timer revives it.
    host.setSnapshot(
      snapshot({
        busy: false,
        messages: [
          USER_MESSAGE,
          { id: 'u2', role: 'user', text: '换一个', at: 2000 },
          { id: 'a2', role: 'assistant', text: '好的', at: 3000 },
        ],
        busyOperation: 'search',
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await flushAsync()
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    await act(async () => {
      vi.advanceTimersByTime(BUSY_OPERATION_MIN_DWELL_MS * 2)
    })
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()

    // The next turn starts clean from its snapshot operation.
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          USER_MESSAGE,
          { id: 'u2', role: 'user', text: '换一个', at: 2000 },
          { id: 'a2', role: 'assistant', text: '好的', at: 3000 },
          { id: 'u3', role: 'user', text: '再来', at: 4000 },
        ],
        busyOperation: 'tool',
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await flushAsync()
    expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe('🛠️')
    await act(async () => {
      vi.advanceTimersByTime(BUSY_OPERATION_MIN_DWELL_MS)
    })
    expect(thinkingEmoji(screen.getByTestId('superbot-thinking-placeholder'))).toBe('🛠️')
  })

  it('keeps snapshot-only updates immediate without the event dwell', async () => {
    const host = installHost(
      snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'thinking' }),
    )
    renderAt()
    const pill = await screen.findByTestId('superbot-thinking-placeholder')
    await waitFor(() => expect(host.hasListener('anvil://superbot-busy')).toBe(true))
    vi.useFakeTimers()
    host.setSnapshot(snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'browser' }))
    await act(async () => {
      host.triggerChanged()
    })
    await flushAsync()
    expect(thinkingEmoji(pill)).toBe('🌐')
    host.setSnapshot(snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'replying' }))
    await act(async () => {
      host.triggerChanged()
    })
    await flushAsync()
    expect(thinkingEmoji(pill)).toBe('💬')
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(pill)
  })

  it('ignores malformed transient busy events and drops extra payload fields', async () => {
    const host = installHost(
      snapshot({ busy: true, messages: [USER_MESSAGE], busyOperation: 'thinking' }),
    )
    renderAt()
    const pill = await screen.findByTestId('superbot-thinking-placeholder')
    await waitFor(() => expect(host.hasListener('anvil://superbot-busy')).toBe(true))
    for (const bad of [
      null,
      'browser',
      [],
      7,
      {},
      { operation: 'dancing' },
      { operation: 7 },
      { operation: 'browser.open' },
      { operation: ['browser'] },
    ]) {
      await act(async () => {
        host.triggerBusy(bad)
      })
      expect(thinkingEmoji(pill)).toBe('🤔')
    }
    await act(async () => {
      host.triggerBusy({ operation: 'browser', detail: 'https://secret.test', text: 'browser.open' })
    })
    expect(thinkingEmoji(pill)).toBe('🌐')
    expect(visibleText(pill)).toBe('🌐')
    expect(pill.textContent).not.toContain('secret')
    expect(pill.textContent).not.toContain('browser')
  })

  it('subscribes the mounted page to busy events and unsubscribes on unmount', async () => {
    const host = installHost(snapshot({ busy: true, messages: [USER_MESSAGE] }))
    const view = renderAt()
    await screen.findByTestId('superbot-thinking-placeholder')
    await waitFor(() => expect(host.hasListener('anvil://superbot-busy')).toBe(true))
    view.unmount()
    expect(host.hasListener('anvil://superbot-busy')).toBe(false)
  })
})
