import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'

const summary = (id: string, title: string) => ({
  id,
  runtimeId: 'pi',
  title,
  status: 'idle',
  nativeId: `native-${id}`,
  model: 'auto/gpt-5',
  projectPath: '',
  agentId: '',
  pinned: false,
  archived: false,
  messageCount: 4,
  parentId: '',
  branchAt: 0,
  createdAt: '2026-11-13T00:00:00Z',
  updatedAt: '2026-11-13T00:00:00Z',
  preview: '',
})

function messages(sessionId: string, runPrefix = sessionId) {
  return [
    ['m1', 'user', '第一问 '.repeat(20)],
    ['m2', 'assistant', '第一答 '.repeat(60)],
    ['m3', 'user', '第二问 '.repeat(20)],
    ['m4', 'assistant', '第二答 '.repeat(60)],
  ].map(([suffix, role, text], index) => ({
    id: `${sessionId}:${suffix}`,
    sessionId,
    runId: `${runPrefix}:r${index < 2 ? 1 : 2}`,
    role,
    text,
    seq: index + 1,
    createdAt: '2026-11-13T00:00:00Z',
  }))
}

function detail(
  sessionId: string,
  options: {
    runPrefix?: string
    running?: boolean
    rowsText?: string
  } = {},
) {
  const runPrefix = options.runPrefix ?? sessionId
  return {
    session: summary(sessionId, sessionId),
    messages: options.rowsText
      ? messages(sessionId, runPrefix).map((message) =>
          message.role === 'assistant' ? { ...message, text: options.rowsText } : message,
        )
      : messages(sessionId, runPrefix),
    runs: [
      {
        id: `${runPrefix}:r1`,
        sessionId,
        status: options.running ? 'running' : 'completed',
        startedAt: '',
        endedAt: '',
        prompt: '',
      },
      {
        id: `${runPrefix}:r2`,
        sessionId,
        status: 'completed',
        startedAt: '',
        endedAt: '',
        prompt: '',
      },
    ],
  }
}

const layout = {
  rows: new Map<string, number>(),
  scrollTop: 0,
  scrollHeight: 2200,
}
const ROW_HEIGHT = 400

function rect(top: number, height: number, width = 800) {
  return {
    top,
    bottom: top + height,
    left: 0,
    right: width,
    width,
    height,
    x: 0,
    y: top,
    toJSON: () => ({}),
  } as DOMRect
}

let originalRect: typeof HTMLElement.prototype.getBoundingClientRect
let originalScrollTop: PropertyDescriptor | undefined
let originalScrollHeight: PropertyDescriptor | undefined
let originalClientHeight: PropertyDescriptor | undefined

function installLayout() {
  originalRect = HTMLElement.prototype.getBoundingClientRect
  originalScrollTop = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollTop')
  originalScrollHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'scrollHeight')
  originalClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight')

  HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    const element = this as HTMLElement
    if (element.dataset.anchor) {
      const top = layout.rows.get(element.dataset.anchor) ?? 0
      return rect(top - layout.scrollTop, ROW_HEIGHT)
    }
    if (element.classList.contains('chat-thread')) return rect(0, 600)
    return originalRect.call(element)
  }
  Object.defineProperty(HTMLElement.prototype, 'scrollTop', {
    configurable: true,
    get() {
      return (this as HTMLElement).classList.contains('chat-thread') ? layout.scrollTop : 0
    },
    set(value: number) {
      if ((this as HTMLElement).classList.contains('chat-thread')) layout.scrollTop = Number(value)
    },
  })
  Object.defineProperty(HTMLElement.prototype, 'scrollHeight', {
    configurable: true,
    get() {
      return (this as HTMLElement).classList.contains('chat-thread') ? layout.scrollHeight : 0
    },
  })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get() {
      return (this as HTMLElement).classList.contains('chat-thread') ? 600 : 0
    },
  })
}

function restoreLayout() {
  HTMLElement.prototype.getBoundingClientRect = originalRect
  for (const [name, descriptor] of [
    ['scrollTop', originalScrollTop],
    ['scrollHeight', originalScrollHeight],
    ['clientHeight', originalClientHeight],
  ] as const) {
    if (descriptor) Object.defineProperty(HTMLElement.prototype, name, descriptor)
    else delete (HTMLElement.prototype as unknown as Record<string, unknown>)[name]
  }
}

function seedRows(sessionId: string) {
  layout.rows.set(`${sessionId}:m1`, 0)
  layout.rows.set(`${sessionId}:m2`, 500)
  layout.rows.set(`${sessionId}:m3`, 1000)
  layout.rows.set(`${sessionId}:m4`, 1500)
}

type HostOptions = {
  sessionEvents: (args: Record<string, unknown>) => Promise<unknown[]> | unknown[]
  detail?: (sessionId: string) => ReturnType<typeof detail>
  onSend?: (args: Record<string, unknown>) => void
}

function installHost(options: HostOptions) {
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
        return {
          agents: [],
          runtimes: [
            {
              id: 'pi:1',
              runtimeId: 'pi',
              displayName: 'Pi Agent',
              version: '1.5.0',
              installPath: 'D:\\tools\\pi.CMD',
              installSource: 'path',
              configPath: null,
              status: 'available',
              capabilities: {
                models: 'supported',
                tools: 'supported',
                images: 'unsupported',
                subagents: 'unsupported',
              },
              installed: true,
              detail: '',
            },
          ],
          models: [
            {
              runtimeId: 'pi',
              modelId: 'auto/gpt-5',
              displayName: 'GPT 5',
              origin: 'runtime',
              protocol: 'openai',
              endpoint: null,
              verified: true,
              verifiedAt: '2026-11-13T00:00:00Z',
              isDefault: true,
              enabled: true,
              updatedAt: '2026-11-13T00:00:00Z',
              hasCredential: true,
            },
          ],
          catalogVersion: 2,
          scanning: false,
        }
      }
      if (command === 'session_list') {
        return { sessions: [summary('s-a', '会话甲'), summary('s-b', '会话乙')], total: 2 }
      }
      if (command === 'session_projects') return []
      if (command === 'session_latest_seq') return 0
      if (command === 'session_detail') {
        const sessionId = String(args?.sessionId ?? '')
        return options.detail
          ? options.detail(sessionId)
          : detail(sessionId)
      }
      if (command === 'session_events') return options.sessionEvents(args ?? {})
      if (command === 'session_rail') {
        return { artifacts: [], references: [], sources: [], exec: [], browser: { state: 'idle' } }
      }
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'D:\\anvil-temp\\live\\workspace', projectsRoot: 'D:\\anvil-temp\\live\\workspace\\Projects' }
      }
      if (command === 'workspace_ensure') return 'D:\\anvil-temp\\live\\workspace'
      if (command === 'pi_subagent_status') {
        return { installed: false, canInstall: false, extensionDir: '', detail: '' }
      }
      if (command === 'session_send') {
        options.onSend?.(args ?? {})
        return { runId: 's-a:r3', status: 'completed', eventCount: 0 }
      }
      if (command === 'session_abort') return true
      return null
    },
    listen: async () => () => undefined,
    transformCallback: () => 1,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', { configurable: true, value: internals })
}

function openAtChat(id: string) {
  window.localStorage.setItem('anvil.chat.session', id)
  render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const threadOf = () => document.querySelector<HTMLElement>('[data-testid="chat-thread"]')!

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  layout.scrollTop = 0
  layout.scrollHeight = 2200
  layout.rows = new Map()
  seedRows('s-a')
  seedRows('s-b')
  installLayout()
})

afterEach(() => {
  restoreLayout()
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
  cleanup()
})

describe('the transcript stays on the reader while old content lays out', () => {
  it('keeps the same visible message when the session ledger fills in', async () => {
    let resolveEvents!: (events: unknown[]) => void
    const pending = new Promise<unknown[]>((resolve) => {
      resolveEvents = resolve
    })
    installHost({
      sessionEvents: (args) =>
        args.sessionId === 's-a' && args.runId === undefined ? pending : [],
    })
    openAtChat('s-a')
    await waitFor(() =>
      expect(document.querySelectorAll('[data-anchor]').length).toBeGreaterThan(0),
    )
    await new Promise((resolve) => window.setTimeout(resolve, 260))
    expect(layout.scrollTop).toBe(1600)

    const thread = threadOf()
    // The reader scrolls up to round two, away from the live tail.
    layout.scrollTop = 900
    thread.scrollTop = 900
    fireEvent.scroll(thread)
    expect(thread.dataset.follow).toBe('false')

    // The full ledger arrives asynchronously: a tool card is inserted under the
    // earlier answer, pushing the reader's message down by 260px.
    layout.rows.set('s-a:m3', 1260)
    layout.rows.set('s-a:m4', 1760)
    layout.scrollHeight = 2460
    await act(async () => {
      resolveEvents([
        {
          sessionId: 's-a',
          runId: 's-a:r1',
          seq: 2,
          kind: 'tool_call',
          at: '2026-11-13T00:00:00Z',
          payload: { tool: 'read', args: '{"path":"OLD_SESSION_ROW.md"}' },
        },
        {
          sessionId: 's-a',
          runId: 's-a:r1',
          seq: 3,
          kind: 'tool_result',
          at: '2026-11-13T00:00:00Z',
          payload: { ok: true, output: 'contents' },
        },
      ])
      await pending
    })
    await waitFor(() => expect(screen.getByText('OLD_SESSION_ROW.md')).toBeInTheDocument())
    // ScrollTop moved down with the content so the same row stayed under the
    // reader's eye instead of jumping back to an older part of the transcript.
    await waitFor(() => expect(layout.scrollTop).toBe(1160))
    expect(thread.dataset.follow).toBe('false')
  })

  it('does not show the previous session ledger under the next session while loading', async () => {
    let resolveB!: (events: unknown[]) => void
    const pendingB = new Promise<unknown[]>((resolve) => {
      resolveB = resolve
    })
    // Give both sessions a shared run id on purpose: without session isolation
    // the old ledger's parts would match the new session's assistant row.
    installHost({
      sessionEvents: (args) => {
        if (args.sessionId === 's-b') return pendingB
        return [
          {
            sessionId: 's-a',
            runId: 'shared-run:r1',
            seq: 2,
            kind: 'tool_call',
            at: '2026-11-13T00:00:00Z',
            payload: { tool: 'read', args: '{"path":"OLD_SESSION_ROW.md"}' },
          },
          {
            sessionId: 's-a',
            runId: 'shared-run:r1',
            seq: 3,
            kind: 'tool_result',
            at: '2026-11-13T00:00:00Z',
            payload: { ok: true, output: 'old' },
          },
        ]
      },
      detail: (sessionId) => ({
        session: summary(sessionId, sessionId),
        messages: messages(sessionId, 'shared-run').map((message) =>
          message.role === 'assistant' ? { ...message, text: `${sessionId} answer` } : message,
        ),
        runs: ['r1', 'r2'].map((suffix) => ({
          id: `shared-run:${suffix}`,
          sessionId,
          status: 'completed',
          startedAt: '',
          endedAt: '',
          prompt: '',
        })),
      }),
    })
    openAtChat('s-a')
    await waitFor(() => expect(screen.getByText('OLD_SESSION_ROW.md')).toBeInTheDocument())

    fireEvent.click(screen.getByText('会话乙'))
    await waitFor(() => expect(document.querySelector('[data-anchor^="s-b:"]')).not.toBeNull())
    expect(screen.queryByText('OLD_SESSION_ROW.md')).toBeNull()

    await act(async () => {
      resolveB([
        {
          sessionId: 's-b',
          runId: 'shared-run:r1',
          seq: 2,
          kind: 'tool_call',
          at: '2026-11-13T00:00:00Z',
          payload: { tool: 'read', args: '{"path":"NEW_SESSION_ROW.md"}' },
        },
        {
          sessionId: 's-b',
          runId: 'shared-run:r1',
          seq: 3,
          kind: 'tool_result',
          at: '2026-11-13T00:00:00Z',
          payload: { ok: true, output: 'new' },
        },
      ])
      await pendingB
    })
    await waitFor(() => expect(screen.getByText('NEW_SESSION_ROW.md')).toBeInTheDocument())
    expect(screen.queryByText('OLD_SESSION_ROW.md')).toBeNull()
  })

  it('does not pull a reader who scrolls up during the early running/streaming window back to the tail', async () => {
    const callbacks: ResizeObserverCallback[] = []
    const original = globalThis.ResizeObserver
    class FakeResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        callbacks.push(callback)
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    Object.defineProperty(globalThis, 'ResizeObserver', {
      configurable: true,
      writable: true,
      value: FakeResizeObserver,
    })
    try {
      installHost({
        sessionEvents: () => [],
        detail: (sessionId) => detail(sessionId, { running: true }),
      })
      openAtChat('s-a')
      await waitFor(() =>
        expect(screen.getByTestId('chat-composer-form')).toHaveAttribute('data-working', 'true'),
      )
      await waitFor(() => expect(layout.scrollTop).toBe(1600))

      const thread = threadOf()
      // Scroll up inside the early running ignore window. This must count as
      // reader intent immediately; neither the placement observer nor the
      // live-follow layout effect may pin the bottom again.
      layout.scrollTop = 900
      thread.scrollTop = 900
      fireEvent.scroll(thread)
      expect(thread.dataset.follow).toBe('false')
      for (const callback of callbacks) callback([], {} as ResizeObserver)
      expect(layout.scrollTop).toBe(900)

      // A late streaming layout change (and another observer tick) leaves the
      // reader where they are.
      layout.rows.set('s-a:m4', 1700)
      for (const callback of callbacks) callback([], {} as ResizeObserver)
      await new Promise((resolve) => window.setTimeout(resolve, 150))
      expect(layout.scrollTop).toBe(900)
      expect(thread.dataset.follow).toBe('false')
    } finally {
      Object.defineProperty(globalThis, 'ResizeObserver', {
        configurable: true,
        writable: true,
        value: original,
      })
    }
  })

  it('keeps continuous wheel-up through async scroll events, renders and layout growth without jumping back', async () => {
    const callbacks: ResizeObserverCallback[] = []
    const original = globalThis.ResizeObserver
    class FakeResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        callbacks.push(callback)
      }
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    Object.defineProperty(globalThis, 'ResizeObserver', {
      configurable: true,
      writable: true,
      value: FakeResizeObserver,
    })
    try {
      installHost({
        sessionEvents: () => [],
        detail: (sessionId) => detail(sessionId, { running: true }),
      })
      openAtChat('s-a')
      await waitFor(() =>
        expect(screen.getByTestId('chat-composer-form')).toHaveAttribute('data-working', 'true'),
      )
      await waitFor(() => expect(layout.scrollTop).toBe(1600))

      const thread = threadOf()
      // Three wheel notches, with the browser coalescing the async scroll
      // events instead of delivering one per notch.
      fireEvent.wheel(thread, { deltaY: -120 })
      layout.scrollTop = 1380
      fireEvent.scroll(thread)
      fireEvent.wheel(thread, { deltaY: -120 })
      layout.scrollTop = 1200
      fireEvent.scroll(thread)
      fireEvent.wheel(thread, { deltaY: -120 })
      layout.scrollTop = 1000
      fireEvent.scroll(thread)
      expect(thread.dataset.follow).toBe('false')

      // Streaming inserts 260px above turn three while the reader is still
      // scrolling. A React render and repeated observer ticks must not write
      // scrollTop during that window.
      layout.rows.set('s-a:m3', 1260)
      layout.rows.set('s-a:m4', 1760)
      layout.scrollHeight = 2460
      fireEvent.click(screen.getByTestId('chat-composer-plus'))
      for (let i = 0; i < 3; i += 1) {
        for (const callback of callbacks) callback([], {} as ResizeObserver)
      }
      expect(layout.scrollTop).toBe(1000)

      // Continue scrolling up, then grow the layout once more above the new
      // anchor. The queued layout movement from the previous render must stay
      // pending exactly once and be measured relative to the new position.
      fireEvent.wheel(thread, { deltaY: -120 })
      layout.scrollTop = 800
      fireEvent.scroll(thread)
      layout.rows.set('s-a:m2', 550)
      layout.rows.set('s-a:m3', 1310)
      layout.rows.set('s-a:m4', 1810)
      layout.scrollHeight = 2510
      fireEvent.click(screen.getByTestId('chat-composer-plus'))
      for (let i = 0; i < 3; i += 1) {
        for (const callback of callbacks) callback([], {} as ResizeObserver)
      }
      expect(layout.scrollTop).toBe(800)

      // Once the reader settles, the deferred compensation applies the layout
      // delta (260 + 50) once relative to the current scroll position: 1110,
      // nowhere near the old tail (1600) or the old anchor's absolute target.
      await waitFor(() => expect(layout.scrollTop).toBe(1110))
      expect(thread.dataset.follow).toBe('false')
    } finally {
      Object.defineProperty(globalThis, 'ResizeObserver', {
        configurable: true,
        writable: true,
        value: original,
      })
    }
  })
})

describe('composer sends sanitized text', () => {
  it('cleans U+001D from the draft before handing the turn to the host', async () => {
    let sentText: unknown
    installHost({
      sessionEvents: () => [],
      onSend: (args) => {
        sentText = args.text
      },
    })
    openAtChat('s-a')
    const composer = await screen.findByTestId('chat-composer') as HTMLTextAreaElement
    await waitFor(() => expect(composer).not.toBeDisabled())
    fireEvent.change(composer, {
      target: { value: 'hi\u001d\u001d there', selectionStart: 4, selectionEnd: 4 },
    })
    expect(composer.value).toBe('hi there')
    fireEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(sentText).toBe('hi there'))
    expect(String(sentText)).not.toContain('\u001d')
  })
})
