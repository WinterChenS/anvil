// Streaming must not re-render the conversation the reader is not editing.
//
// The live poll appends a token every 120ms. These tests pin the structural
// outcome rather than a millisecond budget: historical rows keep their DOM
// nodes, historical Markdown is not parsed again, and the composer field is
// not re-rendered by a stream tick — yet typing stays immediate and keeps every
// character while a turn is in flight.

import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { SessionDetail, SessionEvent, SessionSummary } from '../../../chat/client'

const counts = vi.hoisted(() => ({ historyMarkdown: 0, composer: 0 }))

vi.mock('../Markdown', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../Markdown')>()
  const React = await import('react')
  const Actual = actual.Markdown
  return {
    Markdown: (props: {
      text: string
      sources?: number
      onCite?: () => void
      onOpenPath?: (path: string) => void
      onPathError?: (message: string) => void
    }) => {
      if (props.text.includes('PERF_HISTORY_MARKER')) {
        counts.historyMarkdown += 1
      }
      return React.createElement(Actual, props)
    },
  }
})

vi.mock('../useComposerDrafts', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../useComposerDrafts')>()
  return {
    ...actual,
    useComposerDrafts: (args: Parameters<typeof actual.useComposerDrafts>[0]) => {
      counts.composer += 1
      return actual.useComposerDrafts(args)
    },
  }
})

const SESSION = 'pi-perf'
const HISTORY_RUNS = 12
const HISTORY_MARKER = 'PERF_HISTORY_MARKER'

function summary(): SessionSummary {
  return {
    id: SESSION,
    runtimeId: 'pi',
    title: 'Performance chat',
    status: 'running',
    nativeId: 'native-perf',
    model: 'auto/gpt-5.6-sol',
    projectPath: '',
    pinned: false,
    archived: false,
    messageCount: HISTORY_RUNS * 2,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-11-26T00:00:00Z',
    updatedAt: '2026-11-26T00:00:00Z',
    preview: 'keep going',
  }
}

function messages(): SessionDetail['messages'] {
  const out: SessionDetail['messages'] = []
  for (let i = 0; i < HISTORY_RUNS; i += 1) {
    out.push({
      id: `${SESSION}:u${i}`,
      sessionId: SESSION,
      runId: `${SESSION}:old${i}`,
      role: 'user',
      text: `历史问题 ${i}`,
      seq: i * 2 + 1,
      createdAt: '2026-11-26T00:00:00Z',
    })
    out.push({
      id: `${SESSION}:a${i}`,
      sessionId: SESSION,
      runId: `${SESSION}:old${i}`,
      role: 'assistant',
      text: `# 历史回答 ${i}\n\n${HISTORY_MARKER} ${'Long **markdown** paragraph with `code` and [link](https://example.com). '.repeat(40)}`,
      seq: i * 2 + 2,
      createdAt: '2026-11-26T00:00:01Z',
    })
  }
  return out
}

function detail(running: boolean): SessionDetail {
  return {
    session: { ...summary(), status: running ? 'running' : 'idle' },
    messages: messages(),
    runs: [
      ...Array.from({ length: HISTORY_RUNS }, (_, i) => ({
        id: `${SESSION}:old${i}`,
        sessionId: SESSION,
        status: 'completed' as const,
        startedAt: '2026-11-26T00:00:00Z',
        endedAt: '2026-11-26T00:00:01Z',
        prompt: '',
      })),
      {
        id: `${SESSION}:live`,
        sessionId: SESSION,
        status: running ? ('running' as const) : ('completed' as const),
        startedAt: '2026-11-26T00:00:00Z',
        prompt: 'keep going',
      },
    ],
  }
}

const catalog = {
  agents: [],
  runtimes: [
    {
      id: 'pi:1',
      runtimeId: 'pi',
      displayName: 'Pi Agent',
      version: '1.5.0',
      installPath: 'C:////pi.CMD',
      installSource: 'path',
      configPath: null,
      status: 'available',
      capabilities: {
        models: 'supported',
        customModels: 'supported',
        skills: 'supported',
        tools: 'supported',
        sessions: 'supported',
      },
    },
  ],
  models: [
    {
      runtimeId: 'pi',
      modelId: 'auto/gpt-5.6-sol',
      displayName: 'Gateway Sol',
      origin: 'custom',
      protocol: 'openai',
      endpoint: 'http://127.0.0.1:3425/v1',
      verified: true,
      verifiedAt: '2026-11-26T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-11-26T00:00:00Z',
      hasCredential: true,
    },
  ],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-11-26T00:00:00Z',
}

let written: SessionEvent[] = []
let seq = 0

function event(kind: SessionEvent['kind'], payload: Record<string, unknown>): SessionEvent {
  seq += 1
  return {
    sessionId: SESSION,
    runId: `${SESSION}:live`,
    seq,
    kind,
    at: '2026-11-26T00:00:00Z',
    payload,
  }
}

function appendLive(...rows: SessionEvent[]) {
  written = [...written, ...rows]
}

function installHost() {
  written = []
  seq = 100
  // One historical run has stored ledger parts (thinking + text): its answer
  // is drawn through TurnPartsList, the rest through the plain Markdown
  // fallback. Both paths share the same historical Markdown component.
  const historyLedger: SessionEvent[] = [
    {
      sessionId: SESSION,
      runId: `${SESSION}:old0`,
      seq: 1,
      kind: 'tool_call',
      at: '2026-11-26T00:00:00Z',
      payload: { tool: 'read', args: '{"path":"PERF_HISTORY_FILE.md"}' },
    },
    {
      sessionId: SESSION,
      runId: `${SESSION}:old0`,
      seq: 2,
      kind: 'tool_result',
      at: '2026-11-26T00:00:01Z',
      payload: { ok: true, output: 'historical output' },
    },
    {
      sessionId: SESSION,
      runId: `${SESSION}:old0`,
      seq: 3,
      kind: 'text_delta',
      at: '2026-11-26T00:00:01Z',
      payload: { delta: `${HISTORY_MARKER} historical ledger answer` },
    },
    {
      sessionId: SESSION,
      runId: `${SESSION}:old0`,
      seq: 4,
      kind: 'message_completed',
      at: '2026-11-26T00:00:01Z',
      payload: { stopReason: 'stop' },
    },
  ]
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
      if (command === 'session_list') return { sessions: [summary()], total: 1 }
      if (command === 'session_projects') return []
      if (command === 'session_detail') return detail(true)
      if (command === 'session_latest_seq') return 4
      if (command === 'session_events') {
        const after = Number(args?.afterSeq ?? 0)
        const runId = typeof args?.runId === 'string' ? args.runId : ''
        const rows = runId ? historyLedger.filter((row) => row.runId === runId) : [...historyLedger, ...written]
        return rows.filter((row) => row.seq > after)
      }
      if (command === 'session_context') {
        return { tokens: 5000, contextWindow: 200000, percent: 2.5 }
      }
      if (command === 'session_rail') {
        return {
          artifacts: [],
          references: [],
          sources: [],
          exec: [],
          browser: { state: 'idle' },
        }
      }
      return null
    },
    listen: async () => () => undefined,
    transformCallback: () => 1,
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

function renderChat() {
  window.localStorage.setItem('anvil.chat.session', SESSION)
  return render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  counts.historyMarkdown = 0
  counts.composer = 0
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('chat input performance during streaming', () => {
  it('keeps historical rows and Markdown untouched across live poll ticks', async () => {
    installHost()
    renderChat()
    await waitFor(() => expect(screen.getByText(/历史回答 0/)).toBeInTheDocument())
    // The running turn resumes from the detail and starts polling.
    await waitFor(() =>
      expect(screen.getByTestId('chat-composer-form')).toHaveAttribute('data-working', 'true'),
    )
    await waitFor(() => expect(counts.historyMarkdown).toBeGreaterThan(HISTORY_RUNS))

    const firstUser = screen.getAllByTestId('chat-message-user')[0]
    const firstAgent = screen.getAllByTestId('chat-message-agent')[0]
    // The historical activity row from the stored ledger parts.
    const firstParts = screen.getAllByTestId('chat-turn-parts')[0]
    const markdownBefore = counts.historyMarkdown
    const composerBefore = counts.composer

    appendLive(event('turn_started', { prompt: 'keep going' }))
    appendLive(event('text_delta', { delta: 'live token one ' }))
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-streaming')).toHaveTextContent('live token one'),
    )
    appendLive(event('text_delta', { delta: 'live token two ' }))
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-streaming')).toHaveTextContent('live token two'),
    )
    // A usage report updates the context ring in its own slot, not the field.
    appendLive(event('usage', { usage: { cacheRead: 0, input: 100, output: 20 } }))
    await waitFor(() => expect(screen.getByTestId('chat-context').title).toContain('120'))
    await act(async () => {
      await new Promise((resolve) => window.setTimeout(resolve, 160))
    })

    // No historical Markdown was parsed again and no composer update ran.
    expect(counts.historyMarkdown).toBe(markdownBefore)
    expect(counts.composer).toBe(composerBefore)
    // React also reused every historical DOM node instead of replacing rows.
    expect(screen.getAllByTestId('chat-message-user')[0]).toBe(firstUser)
    expect(screen.getAllByTestId('chat-message-agent')[0]).toBe(firstAgent)
    expect(screen.getAllByTestId('chat-turn-parts')[0]).toBe(firstParts)
  })

  it('accepts typing immediately without losing characters while the poll runs', async () => {
    installHost()
    renderChat()
    await waitFor(() => expect(screen.getByText(/历史回答 11/)).toBeInTheDocument())
    await waitFor(() =>
      expect(screen.getByTestId('chat-composer-form')).toHaveAttribute('data-working', 'true'),
    )
    const composer = screen.getByTestId('chat-composer') as HTMLTextAreaElement
    await waitFor(() => expect(composer).not.toBeDisabled())

    appendLive(event('turn_started', { prompt: 'keep going' }))
    appendLive(event('text_delta', { delta: 'first streamed token ' }))
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-streaming')).toHaveTextContent('first streamed token'),
    )
    const composerBefore = counts.composer
    const historicalUser = screen.getAllByTestId('chat-message-user')[0]
    const historicalAgent = screen.getAllByTestId('chat-message-agent')[0]

    // One keystroke render, immediately reflected in the field.
    fireEvent.change(composer, { target: { value: '流式输入 abc', selectionStart: 9, selectionEnd: 9 } })
    expect(composer.value).toBe('流式输入 abc')
    expect(counts.composer).toBe(composerBefore + 1)

    // A poll tick commits new output after the keystroke; the field keeps the
    // text and the stream tick does not re-render the composer input logic.
    appendLive(event('text_delta', { delta: 'second streamed token ' }))
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-streaming')).toHaveTextContent('second streamed token'),
    )
    expect(composer.value).toBe('流式输入 abc')
    expect(counts.composer).toBe(composerBefore + 1)

    // Another type while the next poll is in flight still lands in full.
    fireEvent.change(composer, {
      target: { value: '流式输入 abcd', selectionStart: 10, selectionEnd: 10 },
    })
    appendLive(event('text_delta', { delta: 'third streamed token ' }))
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-streaming')).toHaveTextContent('third streamed token'),
    )
    expect(composer.value).toBe('流式输入 abcd')
    expect(counts.composer).toBe(composerBefore + 2)

    // The historical rows are still the same nodes after repeated poll ticks.
    expect(screen.getAllByTestId('chat-message-user')[0]).toBe(historicalUser)
    expect(screen.getAllByTestId('chat-message-agent')[0]).toBe(historicalAgent)
  })
})
