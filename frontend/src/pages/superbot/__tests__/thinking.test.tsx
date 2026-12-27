import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { emptySuperbotContext, type SuperbotSnapshot, type SuperbotTask } from '../client'
import {
  BUSY_DOTS_FRAMES,
  BUSY_DOTS_INTERVAL_MS,
  BUSY_DOTS_REDUCED,
  BUSY_OPERATION_EMOJI,
  busyDotsFrame,
  busyOperation,
  busyOperationEmoji,
  prefersReducedMotion,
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

const originalMatchMedia: typeof window.matchMedia | undefined = window.matchMedia

function installMatchMedia(matches: boolean) {
  const matchMedia = vi.fn((query: string) => ({
    matches: matches && query === '(prefers-reduced-motion: reduce)',
    media: query,
    onchange: null,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  }))
  Object.defineProperty(window, 'matchMedia', {
    configurable: true,
    writable: true,
    value: matchMedia,
  })
  return matchMedia
}

function restoreMatchMedia() {
  if (originalMatchMedia === undefined) {
    delete (window as unknown as { matchMedia?: unknown }).matchMedia
  } else {
    Object.defineProperty(window, 'matchMedia', {
      configurable: true,
      writable: true,
      value: originalMatchMedia,
    })
  }
}

function installHost(initial: SuperbotSnapshot) {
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
    if (command === 'superbot_command') return clone(current)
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

function thinkingDots(placeholder: Element): string {
  return placeholder.querySelector('.sb-thinking-dots')?.textContent ?? ''
}

async function flushUntilPlaceholder(): Promise<HTMLElement> {
  for (let index = 0; index < 60; index += 1) {
    await act(async () => {
      await Promise.resolve()
    })
    const placeholder = screen.queryByTestId('superbot-thinking-placeholder')
    if (placeholder) return placeholder
  }
  throw new Error('thinking placeholder did not appear')
}

async function flushUntilPlaceholderGone(): Promise<void> {
  for (let index = 0; index < 60; index += 1) {
    await act(async () => {
      await Promise.resolve()
    })
    if (screen.queryByTestId('superbot-thinking-placeholder') === null) return
  }
  throw new Error('thinking placeholder did not hide')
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
  restoreMatchMedia()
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

  it('cycles dots through . .. ... .. . and reports reduced motion safely', () => {
    expect(BUSY_DOTS_FRAMES).toEqual(['.', '..', '...', '..'])
    expect([0, 1, 2, 3, 4, 5, 6, 7, 8].map(busyDotsFrame)).toEqual([
      '.',
      '..',
      '...',
      '..',
      '.',
      '..',
      '...',
      '..',
      '.',
    ])
    expect(BUSY_DOTS_REDUCED).toBe('...')

    delete (window as unknown as { matchMedia?: unknown }).matchMedia
    expect(prefersReducedMotion()).toBe(false)
    const matchMedia = installMatchMedia(true)
    expect(prefersReducedMotion()).toBe(true)
    expect(matchMedia).toHaveBeenCalledWith('(prefers-reduced-motion: reduce)')
    installMatchMedia(false)
    expect(prefersReducedMotion()).toBe(false)
  })
})

describe('thinking placeholder', () => {
  it('cycles . .. ... .. . over the thinking emoji while busy and exposes no process text', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const intervalSpy = vi.spyOn(window, 'setInterval')
    const clearSpy = vi.spyOn(window, 'clearInterval')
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
    const view = renderAt()
    const placeholder = await flushUntilPlaceholder()
    expect(placeholder).toHaveClass('sb-message', 'sb-message-assistant', 'sb-message-thinking')
    expect(placeholder.querySelector('.sb-thinking-bubble')).toHaveAttribute('role', 'status')
    expect(placeholder.querySelectorAll('.sb-thinking-emoji')).toHaveLength(1)
    expect(placeholder.querySelectorAll('.sb-thinking-dots')).toHaveLength(1)
    expect(placeholder.querySelector('.sb-thinking-emoji')).toHaveAttribute('aria-hidden', 'true')
    expect(placeholder.querySelector('.sb-thinking-dots')).toHaveAttribute('aria-hidden', 'true')
    expect(placeholder.querySelector('.sb-thinking-bubble .sb-sr-only')?.textContent).toBe(
      '正在处理…',
    )
    expect(thinkingEmoji(placeholder)).toBe('🤔')
    expect(thinkingDots(placeholder)).toBe('.')
    expect(visibleText(placeholder)).toBe('🤔.')
    expect(placeholder.textContent).not.toContain('动作 create_bot')
    expect(placeholder.textContent).not.toContain('已完成')
    expect(placeholder.textContent).not.toMatch(/工具|搜索|思考|调用|thinking|search|tool/i)
    expect(placeholder.textContent).not.toContain('✨')
    // Task cards stay separate real records alongside the placeholder.
    expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('动作 create_bot')

    const seen = [thinkingDots(placeholder)]
    for (const expected of ['..', '...', '..', '.', '..']) {
      await act(async () => {
        vi.advanceTimersByTime(BUSY_DOTS_INTERVAL_MS)
      })
      expect(thinkingDots(placeholder)).toBe(expected)
      seen.push(thinkingDots(placeholder))
    }
    expect(seen).toEqual(['.', '..', '...', '..', '.', '..'])
    expect(visibleText(placeholder)).toBe('🤔..')
    const dotCall = intervalSpy.mock.calls.findIndex(
      (call) => call[1] === BUSY_DOTS_INTERVAL_MS,
    )
    expect(dotCall).toBeGreaterThanOrEqual(0)
    const dotTimerId = intervalSpy.mock.results[dotCall]?.value

    // The next assistant reply hides the placeholder and clears the dot timer.
    clearSpy.mockClear()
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
    await flushUntilPlaceholderGone()
    expect(clearSpy).toHaveBeenCalledWith(dotTimerId)
    view.unmount()
  })

  it('clears the dot timer on unmount without leaving intervals behind', async () => {
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const intervalSpy = vi.spyOn(window, 'setInterval')
    const clearSpy = vi.spyOn(window, 'clearInterval')
    installHost(snapshot({ busy: true, messages: [USER_MESSAGE] }))
    const view = renderAt()
    const placeholder = await flushUntilPlaceholder()
    expect(thinkingDots(placeholder)).toBe('.')
    const dotCall = intervalSpy.mock.calls.findIndex(
      (call) => call[1] === BUSY_DOTS_INTERVAL_MS,
    )
    expect(dotCall).toBeGreaterThanOrEqual(0)
    const dotTimerId = intervalSpy.mock.results[dotCall]?.value
    clearSpy.mockClear()
    view.unmount()
    expect(clearSpy).toHaveBeenCalledWith(dotTimerId)
  })

  it('keeps dots static as ... with no timer under prefers-reduced-motion: reduce', async () => {
    const matchMedia = installMatchMedia(true)
    vi.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] })
    const intervalSpy = vi.spyOn(window, 'setInterval')
    installHost(snapshot({ busy: true, messages: [USER_MESSAGE] }))
    const view = renderAt()
    const placeholder = await flushUntilPlaceholder()
    expect(thinkingEmoji(placeholder)).toBe('🤔')
    expect(thinkingDots(placeholder)).toBe(BUSY_DOTS_REDUCED)
    expect(visibleText(placeholder)).toBe('🤔...')
    expect(matchMedia).toHaveBeenCalledWith('(prefers-reduced-motion: reduce)')
    const dotCall = intervalSpy.mock.calls.findIndex(
      (call) => call[1] === BUSY_DOTS_INTERVAL_MS,
    )
    expect(dotCall).toBe(-1)
    await act(async () => {
      vi.advanceTimersByTime(BUSY_DOTS_INTERVAL_MS * 5)
    })
    expect(thinkingDots(placeholder)).toBe('...')
    expect(
      intervalSpy.mock.calls.some((call) => call[1] === BUSY_DOTS_INTERVAL_MS),
    ).toBe(false)
    view.unmount()
  })

  it('switches the emoji live from the host snapshot for every operation family', async () => {
    installMatchMedia(true)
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
    expect(visibleText(initial)).toBe('🔍...')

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
      expect(visibleText(placeholder)).toBe(`${step.emoji}...`)
      expect(placeholder.textContent).not.toMatch(/工具|搜索|思考|调用|thinking|search|tool/i)
    }
  })

  it('hides the placeholder when the next assistant reply arrives or the bot settles', async () => {
    installMatchMedia(true)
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
    installMatchMedia(true)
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

  it('keeps thinking motionless and other animations transform/opacity-only with reduced motion', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/superbot/superbot.css'), 'utf8')
    for (const token of [
      '.sb-message-thinking',
      '.sb-thinking-bubble',
      '.sb-thinking-emoji',
      '.sb-thinking-dots',
      '@keyframes sb-user-enter',
      '@keyframes sb-assistant-enter',
      '@keyframes sb-check-pop',
      'scroll-behavior: smooth',
    ]) {
      expect(css, token).toContain(token)
    }
    expect(css).not.toContain('sb-thinking-bounce')
    expect(css).not.toMatch(/@keyframes\s+sb-thinking\b/)
    expect(css).not.toContain('will-change')

    const emojiBlock = cssBlock(css, '.sb-thinking-emoji {')
    const dotsBlock = cssBlock(css, '.sb-thinking-dots {')
    const bubbleBlock = cssBlock(css, '.sb-thinking-bubble {')
    expect(bubbleBlock).toContain('display: inline-flex')
    expect(bubbleBlock).toContain('gap: 0.15em')
    for (const block of [emojiBlock, dotsBlock]) {
      expect(block).not.toMatch(/animation|transform|translate|scale|rotate|will-change/)
    }
    expect(dotsBlock).toContain('min-width')
    expect(dotsBlock).toContain('text-align: left')
    expect(dotsBlock).toContain('white-space: nowrap')

    const userBlock = cssBlock(css, '.sb-bubble-user {')
    expect(userBlock).toContain('animation: sb-user-enter')
    const assistantBlock = cssBlock(css, '.sb-bubble-assistant {')
    expect(assistantBlock).toContain('animation: sb-assistant-enter')
    expect(css).toContain('.sb-approval-choice.is-selected')

    const reduced = css.slice(css.lastIndexOf('@media (prefers-reduced-motion: reduce)'))
    expect(reduced).toContain('scroll-behavior: auto')
    expect(reduced).toContain('.sb-thinking-emoji')
    expect(reduced).toContain('.sb-thinking-dots')
    expect(reduced).toContain('animation: none')
    expect(reduced).toContain('transition: none')

    // Every remaining keyframe only keys transform/opacity (no layout or
    // translate/rotate/scale keyframe left for the thinking placeholder).
    for (const keyframe of [
      'sb-pulse',
      'sb-pop-in',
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
