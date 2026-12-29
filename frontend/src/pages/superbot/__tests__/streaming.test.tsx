import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  parseSuperbotStreamEvent,
  subscribeSuperbotStream,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../client'
import { reduceStreamingReply, type StreamingReply } from '../streaming'

const NOW = 1_700_000_000_000
const STREAM_EVENT = 'anvil://superbot-stream'

const USER_MESSAGE: SuperbotSnapshot['messages'][number] = {
  id: 'u1',
  role: 'user',
  text: '帮我看看',
  at: NOW + 1000,
}

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function snapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    proactiveAutoReply: false,
    idleMinutes: 60,
    busy: true,
    messages: [USER_MESSAGE],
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

function anviSnapshot() {
  return {
    generatedAt: NOW + 3000,
    initialized: true,
    workspaceError: null,
    latestEventSeq: 0,
    latestAuditSeq: 0,
    events: [],
    audit: [],
    auditSkipped: 0,
    browser: null,
    workspace: null,
    tasks: [],
    files: [],
    supervisorActions: [],
    truncated: false,
    hasMore: false,
  }
}

function installHost(initial: SuperbotSnapshot) {
  let current = clone(initial)
  let failSnapshot: string | null = null
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, Map<number, (event: unknown) => void>>()
  let callbackSeq = 0

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'plugin:event|listen') {
      const id = Number(args?.handler)
      const event = String(args?.event ?? '')
      const callback = callbacks.get(id)
      if (callback) {
        const set = listeners.get(event) ?? new Map<number, (event: unknown) => void>()
        set.set(id, callback)
        listeners.set(event, set)
      }
      return null
    }
    if (command === 'plugin:event|unlisten') {
      const event = String(args?.event ?? '')
      const id = Number(args?.eventId ?? args?.handler ?? 0)
      const set = listeners.get(event)
      if (set) {
        if (id > 0) set.delete(id)
        if (set.size === 0) listeners.delete(event)
      }
      return null
    }
    if (command === 'superbot_snapshot') {
      if (failSnapshot) throw new Error(failSnapshot)
      return clone(current)
    }
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      if (request.type === 'visible') return clone(current)
      return clone(current)
    }
    if (command === 'anvi_ui_snapshot') return clone(anviSnapshot())
    if (command === 'anvi_ui_command') return null
    if (command === 'get_preferences') {
      return { theme: 'light', systemDark: false, resolved: 'light', language: 'zh-CN' }
    }
    if (command === 'schedule_overview') {
      return { schedules: [], runs: [], stats: null, trend: [] }
    }
    if (command === 'session_list') return { sessions: [], total: 0 }
    if (command === 'session_projects') return []
    if (command === 'browser_tabs') return null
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
    setSnapshot(next: SuperbotSnapshot) {
      current = clone(next)
    },
    setFailSnapshot(message: string | null) {
      failSnapshot = message
    },
    triggerEvent(event: string, payload: unknown = {}) {
      const set = listeners.get(event)
      if (!set || set.size === 0) throw new Error(`no listener for ${event}`)
      set.forEach((callback) => callback({ event, id: 0, payload }))
    },
    triggerChanged() {
      this.triggerEvent('anvil://superbot-changed', { changed: true })
    },
    triggerStream(payload: unknown) {
      this.triggerEvent(STREAM_EVENT, payload)
    },
    listenerCount(event: string) {
      return listeners.get(event)?.size ?? 0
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

async function flushAsync(times = 8) {
  await act(async () => {
    for (let index = 0; index < times; index += 1) await Promise.resolve()
  })
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

describe('streaming protocol helpers', () => {
  it('parses valid events strictly and drops malformed payloads', () => {
    expect(
      parseSuperbotStreamEvent({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '你好',
        delta: '你好',
        done: false,
      }),
    ).toEqual({
      streamId: 's1',
      turnId: 'turn-1',
      messageId: 'u1',
      text: '你好',
      delta: '你好',
      done: false,
    })
    // Unknown fields are dropped; newlines/tabs/CR are valid reply text.
    expect(
      parseSuperbotStreamEvent({
        streamId: 's1',
        text: 'line1\nline2\tend\r',
        done: true,
        extra: { ignored: true },
      }),
    ).toEqual({ streamId: 's1', text: 'line1\nline2\tend\r', done: true })
    // Boundaries accept exactly the documented limits (code points for text).
    expect(parseSuperbotStreamEvent({ streamId: 'a'.repeat(128), text: 'x', done: false })).not.toBeNull()
    expect(parseSuperbotStreamEvent({ streamId: 's', text: '😀'.repeat(20_000), done: false })).not.toBeNull()
    expect(parseSuperbotStreamEvent({ streamId: 's', text: 'x', delta: 'a'.repeat(16_000), done: false })).not.toBeNull()

    const invalid: unknown[] = [
      null,
      [],
      'text',
      { text: 'x', done: false },
      { streamId: '', text: 'x', done: false },
      { streamId: ' s', text: 'x', done: false },
      { streamId: 's\n', text: 'x', done: false },
      { streamId: 'a'.repeat(129), text: 'x', done: false },
      { streamId: 's', text: 'x', done: 'no' },
      { streamId: 's', text: 1, done: false },
      { streamId: 's', done: false },
      { streamId: 's', text: '\u0000', done: false },
      { streamId: 's', text: 'x', delta: 1, done: false },
      { streamId: 's', text: 'x', delta: '\u0001', done: false },
      { streamId: 's', text: 'x', delta: 'a'.repeat(16_001), done: false },
      { streamId: 's', text: 'a'.repeat(20_001), done: false },
      { streamId: 's', text: 'x', turnId: 1, done: false },
      { streamId: 's', text: 'x', turnId: '\t', done: false },
      { streamId: 's', text: 'x', messageId: 'a\u0007b', done: false },
    ]
    for (const value of invalid) {
      expect(parseSuperbotStreamEvent(value), JSON.stringify(value)).toBeNull()
    }
  })

  it('reduces cumulative events into one draft and retires replaced/done streams', () => {
    const first = reduceStreamingReply(null, {
      streamId: 's1',
      turnId: 't1',
      messageId: 'u1',
      text: '你',
      delta: '你',
      done: false,
    })
    expect(first).toEqual({
      next: { streamId: 's1', turnId: 't1', messageId: 'u1', text: '你' },
      retire: null,
    })
    const active = first.next as StreamingReply
    const same = reduceStreamingReply(active, {
      streamId: 's1',
      text: '你',
      done: false,
    })
    expect(same.next).toBe(active)
    expect(same.retire).toBeNull()
    const grown = reduceStreamingReply(active, {
      streamId: 's1',
      text: '你好',
      delta: '好',
      done: false,
    })
    expect(grown.next).toEqual({ ...active, text: '你好' })
    expect(grown.retire).toBeNull()
    const replaced = reduceStreamingReply(grown.next, {
      streamId: 's2',
      messageId: 'u2',
      text: '新流',
      delta: '新流',
      done: false,
    })
    expect(replaced.next).toEqual({ streamId: 's2', messageId: 'u2', text: '新流' })
    expect(replaced.retire).toBe('s1')
    const otherDone = reduceStreamingReply(replaced.next, {
      streamId: 's1',
      text: '',
      done: true,
    })
    expect(otherDone.next).toBe(replaced.next)
    expect(otherDone.retire).toBe('s1')
    const cleared = reduceStreamingReply(replaced.next, {
      streamId: 's2',
      text: '',
      done: true,
    })
    expect(cleared.next).toBeNull()
    expect(cleared.retire).toBe('s2')
    expect(reduceStreamingReply(null, { streamId: 's3', text: '', done: false })).toEqual({
      next: null,
      retire: null,
    })
  })

  it('subscribes safely outside Tauri and delivers only valid sanitized events inside Tauri', async () => {
    const nonTauri = vi.fn()
    const nonTauriUnsub = await subscribeSuperbotStream(nonTauri)
    expect(typeof nonTauriUnsub).toBe('function')
    nonTauriUnsub()
    expect(nonTauri).not.toHaveBeenCalled()

    const host = installHost(snapshot())
    const onEvent = vi.fn()
    const unsubscribe = await subscribeSuperbotStream(onEvent)
    expect(host.listenerCount(STREAM_EVENT)).toBe(1)
    host.triggerStream({ streamId: '', text: 'bad', done: false })
    host.triggerStream({ streamId: 's1', text: 'ok\nnext', delta: 'next', done: false, junk: 1 })
    expect(onEvent).toHaveBeenCalledTimes(1)
    expect(onEvent).toHaveBeenCalledWith({
      streamId: 's1',
      text: 'ok\nnext',
      delta: 'next',
      done: false,
    })
    unsubscribe()
    expect(host.listenerCount(STREAM_EVENT)).toBe(0)
  })
})

describe('Anvi live streaming output', () => {
  it('renders a live assistant draft above the busy pill and replaces it with the final message', async () => {
    const host = installHost(snapshot({ busyOperation: 'thinking' }))
    const view = renderAt()
    await screen.findByTestId('superbot-message-u1')
    await waitFor(() => expect(host.listenerCount(STREAM_EVENT)).toBe(1))
    const initialPill = await screen.findByTestId('superbot-thinking-placeholder')
    expect(initialPill.querySelector('.sb-thinking-emoji')?.textContent).toBe('🤔')
    expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull()

    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '你好',
        delta: '你好',
        done: false,
      })
    })
    const draft = await screen.findByTestId('superbot-streaming-reply')
    expect(draft).toHaveAttribute('data-stream-id', 's1')
    expect(draft).toHaveClass('sb-message', 'sb-message-assistant', 'sb-message-streaming')
    expect(draft.querySelector('.sb-streaming-bubble')).toHaveAttribute('aria-live', 'polite')
    expect(visibleText(draft)).toBe('你好')
    // The quiet pill with the dynamic busy emoji stays visible at the tail.
    expect(initialPill.querySelector('.sb-thinking-emoji')?.textContent).toBe('🤔')
    expect(screen.getAllByTestId('superbot-streaming-reply')).toHaveLength(1)

    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '你好，世界',
        delta: '，世界',
        done: false,
      })
    })
    expect(visibleText(screen.getByTestId('superbot-streaming-reply'))).toBe('你好，世界')
    expect(screen.getByTestId('superbot-streaming-reply')).toBe(draft)

    // Host busy operation changes while streaming: the emoji updates in place.
    host.setSnapshot(snapshot({ busy: true, busyOperation: 'browser' }))
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() =>
      expect(
        screen.getByTestId('superbot-thinking-placeholder').querySelector('.sb-thinking-emoji')?.textContent,
      ).toBe('🌐'),
    )
    expect(visibleText(screen.getByTestId('superbot-streaming-reply'))).toBe('你好，世界')

    // Tool execution clear event hides the draft while the tool pill remains.
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '',
        delta: '',
        done: true,
      })
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull())
    expect(
      screen.getByTestId('superbot-thinking-placeholder').querySelector('.sb-thinking-emoji')?.textContent,
    ).toBe('🌐')

    // Plain text only: markup-like reply text is rendered literally, never as HTML.
    await act(async () => {
      host.triggerStream({
        streamId: 's2',
        turnId: 'turn-2',
        messageId: 'u1',
        text: '<b>安全</b><img src=x>',
        delta: '<b>安全</b><img src=x>',
        done: false,
      })
    })
    const literal = await screen.findByTestId('superbot-streaming-reply')
    expect(literal.textContent).toContain('<b>安全</b><img src=x>')
    expect(literal.querySelector('b, img')).toBeNull()

    // Final canonical assistant message replaces the draft with no duplicate.
    host.setSnapshot(
      snapshot({
        busy: false,
        messages: [
          USER_MESSAGE,
          { id: 'a1', role: 'assistant', text: '<b>安全</b><img src=x> 完整回复', at: NOW + 2000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await screen.findByTestId('superbot-message-a1')
    await waitFor(() => expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull())
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    expect(screen.getAllByTestId('superbot-message-a1')).toHaveLength(1)
    expect(document.querySelector('.sb-message-assistant')).toBe(
      screen.getByTestId('superbot-message-a1'),
    )

    view.unmount()
    expect(host.listenerCount(STREAM_EVENT)).toBe(0)
  })

  it('ignores a new-user stream race without losing cumulative text and hides old user streams', async () => {
    const host = installHost(snapshot({ messages: [USER_MESSAGE], busy: true }))
    renderAt()
    await screen.findByTestId('superbot-message-u1')
    await waitFor(() => expect(host.listenerCount(STREAM_EVENT)).toBe(1))
    await screen.findByTestId('superbot-thinking-placeholder')

    // Stream arrives for u2 before the page's snapshot knows u2: fail closed,
    // but the cumulative payload restores the full text after refresh.
    await act(async () => {
      host.triggerStream({
        streamId: 's-race',
        turnId: 'turn-race',
        messageId: 'u2',
        text: '完整第一段',
        delta: '完整第一段',
        done: false,
      })
    })
    expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull()

    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          USER_MESSAGE,
          { id: 'u2', role: 'user', text: '补充要求', at: NOW + 2000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() =>
      expect(screen.getByTestId('superbot-thinking-placeholder')).toHaveAttribute(
        'data-processing-key',
        'u2',
      ),
    )
    await act(async () => {
      host.triggerStream({
        streamId: 's-race',
        turnId: 'turn-race',
        messageId: 'u2',
        text: '完整第一段第二段',
        delta: '第二段',
        done: false,
      })
    })
    const draft = await screen.findByTestId('superbot-streaming-reply')
    expect(draft).toHaveAttribute('data-stream-id', 's-race')
    expect(visibleText(draft)).toBe('完整第一段第二段')

    // A delta carrying an older user message id is ignored even if unretired.
    await act(async () => {
      host.triggerStream({
        streamId: 's-other',
        turnId: 'turn-old',
        messageId: 'u1',
        text: '旧会话文本',
        delta: '旧会话文本',
        done: false,
      })
    })
    expect(visibleText(screen.getByTestId('superbot-streaming-reply'))).toBe('完整第一段第二段')
    expect(screen.queryByText('旧会话文本')).toBeNull()
  })

  it('clears the old draft on steering, keeps loading replacement and streams the new turn', async () => {
    const host = installHost(snapshot({ busyOperation: 'thinking' }))
    renderAt()
    await screen.findByTestId('superbot-message-u1')
    await waitFor(() => expect(host.listenerCount(STREAM_EVENT)).toBe(1))
    const initialPill = await screen.findByTestId('superbot-thinking-placeholder')
    expect(initialPill).toHaveAttribute('data-processing-key', 'u1')
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '旧回复开始',
        delta: '旧回复开始',
        done: false,
      })
    })
    expect(visibleText(screen.getByTestId('superbot-streaming-reply'))).toBe('旧回复开始')

    // Steering follow-up arrives while the old Pi call is still running.
    host.setSnapshot(
      snapshot({
        busy: true,
        busyOperation: 'search',
        messages: [
          USER_MESSAGE,
          { id: 'u2', role: 'user', text: '补充要求', at: NOW + 2000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull())
    const leaving = screen.getByTestId('superbot-thinking-placeholder')
    expect(leaving).toHaveAttribute('data-processing-key', 'u1')
    expect(leaving).toHaveAttribute('data-phase', 'leaving')

    // Delayed deltas from the retired old stream never resurrect the draft.
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '旧回复开始旧回复继续',
        delta: '旧回复继续',
        done: false,
      })
    })
    expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull()
    expect(screen.queryByText(/旧回复继续/)).toBeNull()

    await waitFor(() => {
      const entered = screen.getByTestId('superbot-thinking-placeholder')
      expect(entered).toHaveAttribute('data-processing-key', 'u2')
      expect(entered).toHaveAttribute('data-phase', 'entering')
    })
    const entered = screen.getByTestId('superbot-thinking-placeholder')
    expect(entered).not.toBe(leaving)
    expect(entered.querySelectorAll('.sb-thinking-dots .sb-thinking-dot')).toHaveLength(3)

    await act(async () => {
      host.triggerStream({
        streamId: 's2',
        turnId: 'turn-1',
        messageId: 'u2',
        text: '新流',
        delta: '新流',
        done: false,
      })
    })
    const draft = await screen.findByTestId('superbot-streaming-reply')
    expect(draft).toHaveAttribute('data-stream-id', 's2')
    expect(visibleText(draft)).toBe('新流')
    expect(entered.querySelector('.sb-thinking-emoji')?.textContent).toBe('🔍')

    await act(async () => {
      host.triggerStream({
        streamId: 's2',
        turnId: 'turn-1',
        messageId: 'u2',
        text: '新流完成',
        delta: '完成',
        done: false,
      })
    })
    expect(visibleText(screen.getByTestId('superbot-streaming-reply'))).toBe('新流完成')
    await act(async () => {
      host.triggerStream({
        streamId: 's2',
        turnId: 'turn-1',
        messageId: 'u2',
        text: '',
        delta: '',
        done: true,
      })
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull())
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBeInTheDocument()
  })

  it('clears the draft on disable, read failure and settles without stale text', async () => {
    const disabledHost = installHost(snapshot())
    const disabledView = renderAt()
    await screen.findByTestId('superbot-message-u1')
    await waitFor(() => expect(disabledHost.listenerCount(STREAM_EVENT)).toBe(1))
    await act(async () => {
      disabledHost.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '禁用前草稿',
        delta: '禁用前草稿',
        done: false,
      })
    })
    await screen.findByTestId('superbot-streaming-reply')
    disabledHost.setSnapshot(snapshot({ enabled: false, busy: false }))
    await act(async () => {
      disabledHost.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull())
    expect(screen.getByTestId('superbot-disabled')).toBeInTheDocument()
    expect(screen.queryByText(/禁用前草稿/)).toBeNull()
    disabledView.unmount()

    const failingHost = installHost(snapshot())
    renderAt()
    await screen.findByTestId('superbot-message-u1')
    await waitFor(() => expect(failingHost.listenerCount(STREAM_EVENT)).toBe(1))
    await act(async () => {
      failingHost.triggerStream({
        streamId: 's2',
        turnId: 'turn-2',
        messageId: 'u1',
        text: '失败前草稿',
        delta: '失败前草稿',
        done: false,
      })
    })
    await screen.findByTestId('superbot-streaming-reply')
    failingHost.setFailSnapshot('read failed')
    await act(async () => {
      failingHost.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull())
    await waitFor(() => expect(screen.getByTestId('superbot-error')).toBeInTheDocument())
    expect(screen.queryByText(/失败前草稿/)).toBeNull()
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
  })
})

describe('Anvi streaming auto-follow scroll', () => {
  const layout = { scrollTop: 0, scrollHeight: 2200, clientHeight: 600 }
  let originalScrollTop: PropertyDescriptor | undefined
  let originalScrollHeight: PropertyDescriptor | undefined
  let originalClientHeight: PropertyDescriptor | undefined

  function installLayout() {
    originalScrollTop = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollTop')
    originalScrollHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollHeight')
    originalClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')
    const isStream = (element: HTMLElement) => element.classList.contains('sb-stream')
    Object.defineProperty(HTMLElement.prototype, 'scrollTop', {
      configurable: true,
      get() {
        return isStream(this as HTMLElement) ? layout.scrollTop : 0
      },
      set(value: number) {
        if (isStream(this as HTMLElement)) layout.scrollTop = Number(value)
      },
    })
    Object.defineProperty(HTMLElement.prototype, 'scrollHeight', {
      configurable: true,
      get() {
        return isStream(this as HTMLElement) ? layout.scrollHeight : 0
      },
    })
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
      configurable: true,
      get() {
        return isStream(this as HTMLElement) ? layout.clientHeight : 0
      },
    })
  }

  function restoreLayout() {
    for (const [name, descriptor] of [
      ['scrollTop', originalScrollTop],
      ['scrollHeight', originalScrollHeight],
      ['clientHeight', originalClientHeight],
    ] as const) {
      if (descriptor) Object.defineProperty(HTMLElement.prototype, name, descriptor)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>)[name]
    }
  }

  beforeEach(() => {
    layout.scrollTop = 0
    layout.scrollHeight = 2200
    layout.clientHeight = 600
    installLayout()
  })

  afterEach(() => {
    restoreLayout()
  })

  it('follows growing streamed text while the reader is at the tail and stays put after scroll-up', async () => {
    const host = installHost(snapshot())
    renderAt()
    await screen.findByTestId('superbot-message-u1')
    await waitFor(() => expect(host.listenerCount(STREAM_EVENT)).toBe(1))
    await waitFor(() => expect(layout.scrollTop).toBe(1600))
    const stream = screen.getByTestId('superbot-timeline')

    layout.scrollHeight = 2600
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '流式第一段',
        delta: '流式第一段',
        done: false,
      })
    })
    await screen.findByTestId('superbot-streaming-reply')
    await waitFor(() => expect(layout.scrollTop).toBe(2000))
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()

    layout.scrollHeight = 3200
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '流式第一段，第二段',
        delta: '，第二段',
        done: false,
      })
    })
    await waitFor(() => expect(layout.scrollTop).toBe(2600))

    // Reader takes the wheel back and lands in old history.
    fireEvent.wheel(stream, { deltaY: -120 })
    layout.scrollTop = 500
    fireEvent.scroll(stream)
    const jump = await screen.findByTestId('superbot-jump-latest')
    expect(jump).toBeInTheDocument()

    layout.scrollHeight = 3600
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '流式第一段，第二段继续',
        delta: '继续',
        done: false,
      })
    })
    await flushAsync()
    expect(layout.scrollTop).toBe(500)
    expect(screen.getByTestId('superbot-jump-latest')).toBeInTheDocument()

    // Jumping re-arms follow and later growth pins to the newest tail again.
    fireEvent.click(screen.getByTestId('superbot-jump-latest'))
    expect(layout.scrollTop).toBe(3000)
    layout.scrollHeight = 4000
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '流式第一段，第二段继续增长',
        delta: '增长',
        done: false,
      })
    })
    await waitFor(() => expect(layout.scrollTop).toBe(3400))
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
  })
})

describe('streaming replying busy emoji', () => {
  it('shows 💬 with the live draft, dwells into the tool operation, and clears on idle', async () => {
    const host = installHost(snapshot({ busy: true, busyOperation: 'thinking' }))
    renderAt()
    const pill = await screen.findByTestId('superbot-thinking-placeholder')
    expect(pill.querySelector('.sb-thinking-emoji')?.textContent).toBe('🤔')
    await waitFor(() => expect(host.listenerCount('anvil://superbot-busy')).toBe(1))

    await act(async () => {
      host.triggerEvent('anvil://superbot-busy', { operation: 'replying' })
    })
    expect(pill.querySelector('.sb-thinking-emoji')?.textContent).toBe('💬')
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(pill)

    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '你好',
        delta: '你好',
        done: false,
      })
    })
    const draft = await screen.findByTestId('superbot-streaming-reply')
    expect(visibleText(draft)).toBe('你好')
    expect(pill.querySelector('.sb-thinking-emoji')?.textContent).toBe('💬')
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(pill)

    // The stream clears and the tool phase begins: the live emoji holds 💬 for
    // the minimum dwell, then switches to the browser operation.
    await act(async () => {
      host.triggerStream({
        streamId: 's1',
        turnId: 'turn-1',
        messageId: 'u1',
        text: '',
        delta: '',
        done: true,
      })
      host.triggerEvent('anvil://superbot-busy', { operation: 'browser' })
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-streaming-reply')).toBeNull())
    expect(pill.querySelector('.sb-thinking-emoji')?.textContent).toBe('💬')
    await waitFor(
      () => expect(pill.querySelector('.sb-thinking-emoji')?.textContent).toBe('🌐'),
      { timeout: 1_500 },
    )
    expect(screen.getByTestId('superbot-thinking-placeholder')).toBe(pill)

    // A null busy event (turn idle) drops the override back to the snapshot.
    await act(async () => {
      host.triggerEvent('anvil://superbot-busy', { operation: null })
    })
    expect(pill.querySelector('.sb-thinking-emoji')?.textContent).toBe('🤔')
  })
})
