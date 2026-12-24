import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import { captureAnchor } from '../threadScroll'

/**
 * The reader's place in a conversation must survive the things that re-layout
 * it: opening the right pane re-wraps the prose, and switching conversations
 * throws the DOM away. Both are measured here with a faked layout, because
 * jsdom has none — the arithmetic is the same one a real WebView runs.
 */

const CHAT_CSS = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')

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

function messages(sessionId: string) {
  return [
    ['m1', 'user', '第一问 '.repeat(20)],
    ['m2', 'assistant', '第一答 '.repeat(60)],
    ['m3', 'user', '第二问 '.repeat(20)],
    ['m4', 'assistant', '第二答 '.repeat(60)],
  ].map(([suffix, role, text], index) => ({
    id: `${sessionId}:${suffix}`,
    sessionId,
    runId: `${sessionId}:r${index < 2 ? 1 : 2}`,
    role,
    text,
    seq: index + 1,
    createdAt: '2026-11-13T00:00:00Z',
  }))
}

function detail(sessionId: string) {
  return {
    session: summary(sessionId, sessionId),
    messages: messages(sessionId),
    runs: [
      { id: `${sessionId}:r1`, sessionId, status: 'completed', startedAt: '', endedAt: '', prompt: '' },
      { id: `${sessionId}:r2`, sessionId, status: 'completed', startedAt: '', endedAt: '', prompt: '' },
    ],
  }
}

function installHost() {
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
      if (command === 'session_detail') {
        const sessionId = String((args as { sessionId?: string } | undefined)?.sessionId ?? '')
        return detail(sessionId)
      }
      if (command === 'session_events') return []
      if (command === 'session_rail') return { artifacts: [], references: [], sources: [], exec: [], browser: { state: 'idle' } }
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'D:\\anvil-temp\\live\\workspace', projectsRoot: 'D:\\anvil-temp\\live\\workspace\\Projects' }
      }
      if (command === 'workspace_ensure') return 'D:\\anvil-temp\\live\\workspace'
      if (command === 'workspace_pick_files') return ['D:/picked/spec.txt']
      if (command === 'pi_subagent_status') {
        return { installed: false, canInstall: false, extensionDir: '', detail: '' }
      }
      return null
    },
    listen: async () => () => undefined,
    transformCallback: () => 1,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', { configurable: true, value: internals })
}

/**
 * A layout the arithmetic can be checked against: four rows, 600px viewport.
 * Opening the pane makes the column narrower, so every row grows and the rows
 * below the first move down — the re-wrap the restore has to absorb.
 */
const layout = {
  /** Content offset of each message row, closed vs. open pane. */
  closed: new Map<string, number>(),
  open: new Map<string, number>(),
  scrollTop: 0,
  scrollHeight: 2200,
}
const ROW_HEIGHT = { closed: 400, open: 440 }

const threadOf = () => document.querySelector<HTMLElement>('[data-testid="chat-thread"]')

function rect(top: number, height: number) {
  return {
    top,
    bottom: top + height,
    left: 0,
    right: 800,
    width: 800,
    height,
    x: 0,
    y: top,
    toJSON: () => ({}),
  } as DOMRect
}

/** The pane is open as soon as React has committed the class, which is exactly
 *  when the real column has its final width. */
function rowTop(id: string): number {
  const open = document.querySelector('.chat-layout')?.classList.contains('rail-open') ?? false
  const table = open ? layout.open : layout.closed
  return table.get(id) ?? 0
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
      return rect(rowTop(element.dataset.anchor) - layout.scrollTop, ROW_HEIGHT.closed)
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

async function openConversation(id: string) {
  window.localStorage.setItem('anvil.chat.session', id)
  render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
  await waitFor(() => expect(document.querySelectorAll('[data-anchor]').length).toBeGreaterThan(0))
  // Opening a thread lands on its newest message, and the composer's own
  // grow-then-follow loop keeps the tail in view for ~220ms. Let both finish
  // before the test takes the scroll position over.
  await new Promise((resolve) => window.setTimeout(resolve, 320))
  expect(layout.scrollTop).toBe(1600)
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  installHost()
  layout.scrollTop = 0
  layout.closed = new Map([
    ['s-a:m1', 0],
    ['s-a:m2', 500],
    ['s-a:m3', 1000],
    ['s-a:m4', 1500],
  ])
  layout.open = new Map([
    ['s-a:m1', 0],
    ['s-a:m2', 560],
    ['s-a:m3', 1120],
    ['s-a:m4', 1680],
  ])
  installLayout()
})

afterEach(() => {
  restoreLayout()
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
  cleanup()
})

describe('the right pane keeps the reading position', () => {
  it('puts the first visible message back under the same offset after the re-wrap', async () => {
    await openConversation('s-a')
    const thread = threadOf()!
    // Reading turn two, well away from the bottom.
    layout.scrollTop = 900
    thread.scrollTop = 900
    expect(captureAnchor(thread)).toMatchObject({ id: 's-a:m3', offset: 100 })

    // The pane opens: the column narrows and every row below the first moves.
    fireEvent.click(screen.getByTestId('chat-rail-toggle'))

    await waitFor(() => expect(screen.getByTestId('chat-layout')).toHaveClass('rail-open'))
    await waitFor(() => {
      const anchor = captureAnchor(thread)
      expect(anchor?.id).toBe('s-a:m3')
      expect(anchor?.offset).toBeCloseTo(100, 0)
    })
    expect(layout.scrollTop).toBe(1020)
  })

  it('does not write the pre-resize position while the reader is still scrolling', async () => {
    await openConversation('s-a')
    const thread = threadOf()!
    layout.scrollTop = 900
    thread.scrollTop = 900
    // A wheel notch starts a live scroll gesture whose momentum window is open
    // when the pane opens and re-wraps the column.
    fireEvent.wheel(thread, { deltaY: -120 })
    fireEvent.scroll(thread)
    expect(thread.dataset.follow).toBe('false')

    fireEvent.click(screen.getByTestId('chat-rail-toggle'))
    await waitFor(() => expect(screen.getByTestId('chat-layout')).toHaveClass('rail-open'))
    // The immediate layout effect must not write scrollTop against the active
    // gesture; the +120px re-wrap movement is applied afterwards as a delta.
    expect(layout.scrollTop).toBe(900)
    await waitFor(() => expect(layout.scrollTop).toBe(1020))
  })

  it('applies the pane width once and fades only the pane content', async () => {
    // No width animation: every intermediate column re-wrapped the prose and
    // moved the reader's line. The fade is the only motion left.
    const layoutRule = /\.chat-layout\s*\{[^}]*\}/.exec(CHAT_CSS)?.[0] ?? ''
    expect(layoutRule).not.toMatch(/transition\s*:/)
    const railRule = /\.chat-rail\s*\{[^}]*\}/.exec(CHAT_CSS)?.[0] ?? ''
    expect(railRule).toContain('opacity: 0')
    expect(railRule).toMatch(/transition:\s*opacity\s+var\(--motion-slow\)/)
    expect(CHAT_CSS).toMatch(/\.chat-layout\.rail-open \.chat-rail \{\s*opacity: 1;/)
    // Dragging changes the width on every pointer move; it must not fade.
    expect(CHAT_CSS).toMatch(/body\.is-resizing-rail \.chat-rail \{\s*transition: none;/)
  })
})

describe('switching conversations lands on the newest message', () => {
  it('ignores the old reading position when a history row is opened again', async () => {
    await openConversation('s-a')
    const thread = threadOf()!
    layout.scrollTop = 900
    thread.scrollTop = 900
    fireEvent.scroll(thread)
    await new Promise((resolve) => window.setTimeout(resolve, 200))

    fireEvent.click(screen.getByText('会话乙'))
    await waitFor(() => expect(document.querySelector('[data-anchor^="s-b:"]')).not.toBeNull())
    await waitFor(() => expect(layout.scrollTop).toBe(1600))

    fireEvent.click(screen.getByText('会话甲'))
    await waitFor(() => expect(document.querySelector('[data-anchor^="s-a:m1"]')).not.toBeNull())
    await waitFor(() => expect(layout.scrollTop).toBe(1600))
  })
})

describe('each conversation keeps its own composer draft', () => {
  it('restores the text and attachment placeholders when switching back', async () => {
    const user = userEvent.setup()
    await openConversation('s-a')
    const composer = screen.getByTestId('chat-composer') as HTMLTextAreaElement
    await user.type(composer, '甲对话的草稿')
    await user.click(screen.getByTestId('chat-composer-plus'))
    await user.click(screen.getByTestId('chat-add-file'))
    await waitFor(() => expect(screen.getByTestId('chat-attachments')).toHaveTextContent('spec.txt'))
    expect(composer.value).toContain('甲对话的草稿')
    expect(composer.value).toContain('[文件1]')
    expect(screen.getByTestId('chat-attachments')).toHaveTextContent('[文件1]')

    fireEvent.click(screen.getByText('会话乙'))
    await waitFor(() => expect(document.querySelector('[data-anchor^="s-b:"]')).not.toBeNull())
    await waitFor(() => expect(composer.value).toBe(''))
    expect(screen.queryByTestId('chat-attachments')).toBeNull()

    await user.type(composer, '乙对话的草稿')
    fireEvent.click(screen.getByText('会话甲'))
    await waitFor(() => expect(document.querySelector('[data-anchor^="s-a:m1"]')).not.toBeNull())
    await waitFor(() => expect(composer.value).toContain('甲对话的草稿'))
    expect(composer.value).toContain('[文件1]')
    expect(screen.getByTestId('chat-attachments')).toHaveTextContent('spec.txt')
  })
})

describe('opening a history session stays at the bottom', () => {
  it('pins late media growth to the tail until the reader scrolls away', async () => {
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
      await openConversation('s-a')
      const thread = threadOf()!
      for (const callback of callbacks) callback([], {} as ResizeObserver)
      expect(layout.scrollTop).toBe(1600)

      // A late image/code layout grows the column after the first placement.
      layout.scrollHeight = 2800
      for (const callback of callbacks) callback([], {} as ResizeObserver)
      expect(layout.scrollTop).toBe(2200)

      // Once the reader scrolls up, late growth must not pull them back.
      layout.scrollTop = 900
      thread.scrollTop = 900
      fireEvent.scroll(thread)
      layout.scrollHeight = 3200
      for (const callback of callbacks) callback([], {} as ResizeObserver)
      expect(layout.scrollTop).toBe(900)
    } finally {
      Object.defineProperty(globalThis, 'ResizeObserver', {
        configurable: true,
        writable: true,
        value: original,
      })
    }
  })
})
