import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { PREF_SUPERBOT_TASK_DEBUG } from '../../../preferences/flags'
import { emptySuperbotContext, type SuperbotCommand, type SuperbotSnapshot } from '../client'

const NOW = 1_700_000_000_000

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function snapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    proactiveAutoReply: false,
    idleMinutes: 60,
    busy: false,
    messages: [
      { id: 'msg-1', role: 'user', text: '打开页面看看', at: NOW + 1000 },
      { id: 'msg-2', role: 'assistant', text: '好的，我先观察页面。', at: NOW + 2000 },
    ],
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    goals: [],
    context: emptySuperbotContext(),
    capabilities: { actions: [], capabilities: [] },
    ...overrides,
  }
}

function collabEvent(seq: number, at = NOW + seq * 100) {
  return {
    seq,
    kind: 'browser_page_report',
    agent: 'browser-operator',
    at,
    taskId: null,
    sessionId: null,
    summary: `page report ${seq}`,
    payload: { payload: { url: `https://example.test/${seq}`, textSummary: `page ${seq}` } },
    untrusted: false,
    redacted: true,
  }
}

function anviSnapshot(events: Array<ReturnType<typeof collabEvent>> = []) {
  return {
    generatedAt: NOW + 3000,
    initialized: true,
    workspaceError: null,
    latestEventSeq: events.length > 0 ? events[events.length - 1].seq : 0,
    latestAuditSeq: 0,
    events,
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

interface HostOptions {
  snapshot?: SuperbotSnapshot
  anvi?: ReturnType<typeof anviSnapshot>
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? snapshot())
  let anviState = clone(options.anvi ?? anviSnapshot())
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, Map<number, (event: unknown) => void>>()
  let callbackSeq = 0

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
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
    if (command === 'superbot_snapshot') return clone(current)
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      if (request.type === 'visible') return clone(current)
      return clone(current)
    }
    if (command === 'anvi_ui_snapshot') return clone(anviState)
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
    calls,
    setSnapshot(next: SuperbotSnapshot) {
      current = clone(next)
    },
    setAnvi(next: ReturnType<typeof anviSnapshot>) {
      anviState = clone(next)
    },
    triggerEvent(event: string, payload: unknown = {}) {
      const set = listeners.get(event)
      if (!set || set.size === 0) throw new Error(`no listener for ${event}`)
      set.forEach((callback) => callback({ event, id: 0, payload }))
    },
    listenerCount: (event: string) => listeners.get(event)?.size ?? 0,
  }
}

function renderAt() {
  return render(
    <MemoryRouter initialEntries={['/superbot']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const layout = { scrollTop: 0, scrollHeight: 2200, clientHeight: 600 }

let originalScrollTop: PropertyDescriptor | undefined
let originalScrollHeight: PropertyDescriptor | undefined
let originalClientHeight: PropertyDescriptor | undefined
let originalResizeObserver: typeof ResizeObserver | undefined
let originalRaf: typeof window.requestAnimationFrame
let originalCancelRaf: typeof window.cancelAnimationFrame

type ObserverRecord = ResizeObserver & { callback: ResizeObserverCallback }
let observers: ObserverRecord[] = []
let frames: Array<{ id: number; callback: FrameRequestCallback }> = []
let frameSeq = 0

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

function installAnimationEnvironment() {
  originalResizeObserver = globalThis.ResizeObserver
  originalRaf = window.requestAnimationFrame
  originalCancelRaf = window.cancelAnimationFrame
  observers = []
  frames = []
  frameSeq = 0
  class FakeResizeObserver {
    callback: ResizeObserverCallback
    constructor(callback: ResizeObserverCallback) {
      this.callback = callback
      observers.push(this as unknown as ObserverRecord)
    }
    observe() {}
    unobserve() {}
    disconnect() {
      observers = observers.filter((observer) => observer !== (this as unknown as ObserverRecord))
    }
  }
  Object.defineProperty(globalThis, 'ResizeObserver', {
    configurable: true,
    writable: true,
    value: FakeResizeObserver,
  })
  window.requestAnimationFrame = ((callback: FrameRequestCallback) => {
    frameSeq += 1
    frames.push({ id: frameSeq, callback })
    return frameSeq
  }) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = ((id: number) => {
    frames = frames.filter((frame) => frame.id !== id)
  }) as typeof window.cancelAnimationFrame
}

function restoreAnimationEnvironment() {
  Object.defineProperty(globalThis, 'ResizeObserver', {
    configurable: true,
    writable: true,
    value: originalResizeObserver,
  })
  window.requestAnimationFrame = originalRaf
  window.cancelAnimationFrame = originalCancelRaf
  observers = []
  frames = []
}

function notifyResize() {
  for (const observer of [...observers]) {
    observer.callback([], observer)
  }
}

function flushFrames() {
  const batch = frames
  frames = []
  for (const frame of batch) frame.callback(performance.now())
}

const streamOf = () => screen.getByTestId('superbot-timeline')

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  layout.scrollTop = 0
  layout.scrollHeight = 2200
  layout.clientHeight = 600
  installLayout()
  installAnimationEnvironment()
})

afterEach(() => {
  cleanup()
  restoreLayout()
  restoreAnimationEnvironment()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('Anvi stream follow scroll', () => {
  it('pins to the tail on first load and follows content/layout growth while following', async () => {
    const host = installHost()
    renderAt()
    await screen.findByTestId('superbot-message-msg-1')
    await waitFor(() => expect(layout.scrollTop).toBe(1600))
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()

    // Late image/details growth is reported by ResizeObserver, not a render.
    layout.scrollHeight = 2600
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(2000)
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()

    // A new host snapshot (new message plus the thinking indicator) also pins.
    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          { id: 'msg-1', role: 'user', text: '打开页面看看', at: NOW + 1000 },
          { id: 'msg-2', role: 'assistant', text: '好的，我先观察页面。', at: NOW + 2000 },
          { id: 'msg-3', role: 'user', text: '继续', at: NOW + 3000 },
        ],
      }),
    )
    layout.scrollHeight = 2800
    await act(async () => {
      host.triggerEvent('anvil://superbot-changed', { changed: true })
      await Promise.resolve()
    })
    await screen.findByTestId('superbot-thinking-placeholder')
    await waitFor(() => expect(layout.scrollTop).toBe(2200))
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
  })

  it('stops following on a reader scroll-up and jump-to-latest stays pinned through later growth', async () => {
    installHost()
    renderAt()
    await screen.findByTestId('superbot-message-msg-1')
    await waitFor(() => expect(layout.scrollTop).toBe(1600))
    const stream = streamOf()

    // Reader takes the wheel back and lands in old history.
    fireEvent.wheel(stream, { deltaY: -120 })
    layout.scrollTop = 800
    fireEvent.scroll(stream)
    const jump = await screen.findByTestId('superbot-jump-latest')
    expect(jump).toHaveTextContent('回到最新')

    // Onward growth and repeated async resize ticks must not pull them down.
    layout.scrollHeight = 2800
    act(() => {
      notifyResize()
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(800)
    layout.scrollHeight = 3000
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(800)
    expect(screen.getByTestId('superbot-jump-latest')).toBeInTheDocument()

    // Jumping re-arms follow and hides the chip.
    fireEvent.click(screen.getByTestId('superbot-jump-latest'))
    expect(layout.scrollTop).toBe(2400)
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()

    // This is the old stuck case: layout grows and the programmatic scroll
    // events arrive out of order (before and after the observer settle). The
    // chip must not flash back and the stream must stay on the new tail.
    layout.scrollHeight = 3400
    fireEvent.scroll(stream)
    // The programmatic event arriving after the content grew must not flash the chip.
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(2800)
    fireEvent.scroll(stream)
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(2800)
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()

    layout.scrollHeight = 3900
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(3300)
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
  })

  it('respects follow when the sidebar or browser pane changes the stream dimensions', async () => {
    const host = installHost()
    renderAt()
    await screen.findByTestId('superbot-message-msg-1')
    await waitFor(() => expect(layout.scrollTop).toBe(1600))

    // Sidebar opens and narrows the chat column: content re-wraps taller.
    fireEvent.click(screen.getByTestId('superbot-sidebar-toggle'))
    await screen.findByTestId('superbot-sidebar')
    layout.scrollHeight = 2600
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(2000)

    // Browser pane opens through the host event: the column resizes again.
    await waitFor(() => expect(host.listenerCount('anvil://browser-show')).toBe(1))
    await act(async () => {
      host.triggerEvent('anvil://browser-show', {
        url: 'https://example.test/page',
        tabId: 'tab-9',
      })
      await Promise.resolve()
    })
    await screen.findByTestId('superbot-browser-pane')
    layout.scrollHeight = 3000
    layout.clientHeight = 560
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(2440)
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()

    // A reader who scrolled away keeps their place through the next resize.
    const stream = streamOf()
    fireEvent.wheel(stream, { deltaY: -120 })
    layout.scrollTop = 1000
    fireEvent.scroll(stream)
    expect(screen.getByTestId('superbot-jump-latest')).toBeInTheDocument()
    fireEvent.click(screen.getByTestId('superbot-browser-close'))
    await waitFor(() => expect(screen.queryByTestId('superbot-browser-pane')).toBeNull())
    layout.scrollHeight = 2600
    layout.clientHeight = 600
    act(() => {
      notifyResize()
      flushFrames()
    })
    expect(layout.scrollTop).toBe(1000)
    expect(screen.getByTestId('superbot-jump-latest')).toBeInTheDocument()
  })

  it('follows visible collaboration cards when task debug is on', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const host = installHost({ anvi: anviSnapshot([collabEvent(1)]) })
    renderAt()
    await screen.findByTestId('superbot-collab-event-1')
    await screen.findByTestId('superbot-message-msg-1')
    await waitFor(() => expect(layout.scrollTop).toBe(1600))

    // A new host collaboration event grows the timeline; the reader still lands
    // on the newest content.
    host.setAnvi(anviSnapshot([collabEvent(1), collabEvent(2)]))
    layout.scrollHeight = 2500
    await act(async () => {
      host.triggerEvent('anvil://anvi-changed', {})
      await Promise.resolve()
    })
    await screen.findByTestId('superbot-collab-event-2')
    await waitFor(() => expect(layout.scrollTop).toBe(1900))
    expect(screen.queryByTestId('superbot-jump-latest')).toBeNull()
  })
})
