// A turn the page sent must not be followed twice.
//
// The host announces every run start (`anvil://run-started`) so an idle page
// can adopt a turn it did not send: a scheduled fire or a worker report. The
// page's own `send` already polls the same ledger with its own cursor, so when
// the announcement for that very run reaches the run-started listener before
// React has committed `runningSession`, `attach` started a *second* reader.
//
// Both readers then appended their batch to the same streaming timeline without
// looking at what was already there. The bubble drew every token and every tool
// card twice while the turn ran, and snapped back to normal when the finished
// ledger replaced the streamed rows.

import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import { RUN_STARTED_EVENT, type TauriInternals } from '../../host/tauri'
import type { SessionDetail, SessionEvent, SessionSummary } from '../client'

const SESSION = 'pi-1'
const RUN = 'pi-1:r1'

function event(seq: number, kind: SessionEvent['kind'], payload: Record<string, unknown> = {}): SessionEvent {
  return { sessionId: SESSION, runId: RUN, seq, kind, at: '2026-12-09T00:00:00Z', payload }
}

function summary(status: 'running' | 'idle' = 'running'): SessionSummary {
  return {
    id: SESSION,
    runtimeId: 'pi',
    title: 'run started',
    status,
    nativeId: 'native-1',
    model: 'auto/gpt-5.6-sol',
    projectPath: 'D:\\project',
    pinned: false,
    archived: false,
    messageCount: 1,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-09T00:00:00Z',
    updatedAt: '2026-12-09T00:00:00Z',
    preview: 'one turn',
  }
}

function detail(status: 'running' | 'completed'): SessionDetail {
  return {
    session: { ...summary(status === 'running' ? 'running' : 'idle'), messageCount: 1 },
    messages: [
      {
        id: `${SESSION}:m1`,
        sessionId: SESSION,
        runId: RUN,
        role: 'user',
        text: 'hello',
        seq: 1,
        createdAt: '2026-12-09T00:00:00Z',
      },
    ],
    runs: [
      {
        id: RUN,
        sessionId: SESSION,
        status,
        startedAt: '2026-12-09T00:00:00Z',
        endedAt: status === 'completed' ? '2026-12-09T00:00:01Z' : undefined,
        prompt: 'hello',
      },
    ],
  }
}

/** The turn as the host writes it: text, a tool call, its result, more text. */
const TURN: SessionEvent[] = [
  event(1, 'turn_started', { prompt: 'hello' }),
  event(2, 'text_delta', { delta: 'ab' }),
  event(3, 'text_delta', { delta: 'c' }),
  event(4, 'tool_call', { tool: 'read', args: 'a.txt' }),
  event(5, 'tool_result', { tool: 'read', ok: true, output: 'x' }),
  event(6, 'text_delta', { delta: 'd' }),
]

const catalog = {
  agents: [
    {
      id: 'default',
      name: 'Default Agent',
      runtimeId: 'pi',
      modelId: 'auto/gpt-5.6-sol',
      isDefault: true,
      updatedAt: '2026-12-09T00:00:00Z',
    },
  ],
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
        mcp: 'supported',
        sessions: 'supported',
      },
      health: { checkedAt: '2026-12-09T00:00:00Z', latencyMs: 5, detail: null },
      lastSeen: '2026-12-09T00:00:00Z',
      firstSeen: '2026-12-09T00:00:00Z',
      snapshotState: 'fresh',
      adapterRegistered: true,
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
      verifiedAt: '2026-12-09T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-09T00:00:00Z',
      hasCredential: true,
    },
  ],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-12-09T00:00:00Z',
}

type Handler = (event: unknown) => void

/**
 * A host that writes the turn while the command runs.
 *
 * `session_events` hands out the ledger as it grows, one row per read, exactly
 * like a live turn. With `announceOnSend` (the real host's behaviour)
 * `session_send` announces the run start the moment the command arrives —
 * before the page has had a chance to mark the turn as running — and never
 * answers, so the streaming bubble can be inspected mid-turn.
 */
function installStreamingHost({ announceOnSend = true } = {}) {
  const calls: string[] = []
  const handlers = new Map<number, Handler>()
  const listeners = new Map<string, Set<number>>()
  let nextId = 0
  let available = announceOnSend ? 3 : 0
  let running = announceOnSend

  const announce = (sessionId: string) => {
    for (const id of listeners.get(RUN_STARTED_EVENT) ?? []) {
      handlers.get(id)?.({ event: RUN_STARTED_EVENT, id, payload: { sessionId } })
    }
  }

  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (command === 'plugin:event|listen') {
        const name = String(args?.event ?? '')
        const id = Number(args?.handler ?? 0)
        const set = listeners.get(name) ?? new Set<number>()
        set.add(id)
        listeners.set(name, set)
        return id
      }
      if (command === 'plugin:event|unlisten') {
        listeners.get(String(args?.event ?? ''))?.delete(Number(args?.eventId ?? 0))
        return null
      }
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
      if (command === 'session_list') {
        return { sessions: [{ ...summary(running ? 'running' : 'idle'), messageCount: 1 }], total: 1 }
      }
      if (command === 'session_projects') return []
      if (command === 'session_open') return { ...summary(), messageCount: 0 }
      if (command === 'session_detail') return detail(running ? 'running' : 'completed')
      if (command === 'session_events') {
        const after = Number(args?.afterSeq ?? 0)
        const batch = TURN.filter((row) => row.seq > after && row.seq <= available)
        available = Math.min(TURN.length, available + 1)
        return batch
      }
      if (command === 'session_send') {
        // The host announces the run from inside `start_run`, i.e. while this
        // command is still executing.
        announce(SESSION)
        await new Promise(() => {})
      }
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'C:////Users////A////Anvil', projectsRoot: 'C:////Users////A////Anvil////Projects' }
      }
      return null
    },
    transformCallback: (callback: Handler) => {
      const id = ++nextId
      handlers.set(id, callback)
      return id
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return {
    calls,
    listening: () => (listeners.get(RUN_STARTED_EVENT)?.size ?? 0) > 0,
    emitRunStarted: () => announce(SESSION),
    setRunning: (value: boolean) => {
      running = value
    },
    setAvailable: (value: number) => {
      available = value
    },
  }
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('a turn the page sent', () => {
  it('is followed once, so its text and tool card are not drawn twice', async () => {
    const host = installStreamingHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    // The announcement is only a race if the listener is already up.
    await waitFor(() => expect(host.listening()).toBe(true))

    await userEvent.type(composer, 'hello')
    await userEvent.click(screen.getByTestId('chat-send'))

    const bubble = await screen.findByTestId('chat-message-streaming')
    // Several poll ticks: every row of the turn is readable by now.
    await new Promise((resolve) => setTimeout(resolve, 400))

    expect(within(bubble).getAllByTestId('chat-live-tool')).toHaveLength(1)
    expect(bubble.textContent).toContain('abc')
  })

  it('adopts a run the host started on its own', async () => {
    const host = installStreamingHost({ announceOnSend: false })
    window.localStorage.setItem('anvil.chat.session', SESSION)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    // The conversation is idle and settled: no streaming bubble yet.
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await waitFor(() => expect(host.listening()).toBe(true))
    expect(screen.queryByTestId('chat-message-streaming')).toBeNull()

    // A worker report (or a scheduled fire) starts a turn the page did not
    // send; the host writes it and announces it.
    host.setRunning(true)
    host.setAvailable(TURN.length)
    host.emitRunStarted()

    const bubble = await screen.findByTestId('chat-message-streaming')
    await waitFor(() => expect(within(bubble).getAllByTestId('chat-live-tool')).toHaveLength(1))
    // The text either side of the tool card, once each.
    expect(
      within(bubble).getAllByTestId('chat-live-text').map((node) => node.textContent?.trim()),
    ).toEqual(['abc', 'd'])
  })
})

describe('a wake run racing the previous send cleanup', () => {
  it('adopts the new run instead of clearing running and rejecting the next message', async () => {
    const RUN2 = 'pi-1:r2'
    const WAKE = [
      {
        sessionId: SESSION,
        runId: RUN2,
        seq: 101,
        kind: 'turn_started' as const,
        at: '2026-12-09T00:00:02Z',
        payload: { prompt: 'worker report' },
      },
      {
        sessionId: SESSION,
        runId: RUN2,
        seq: 102,
        kind: 'text_delta' as const,
        at: '2026-12-09T00:00:03Z',
        payload: { delta: 'wake answer' },
      },
    ]
    const handlers = new Map<number, Handler>()
    const listeners = new Map<string, Set<number>>()
    let nextId = 0
    let phase: 'idle' | 'old' | 'new' = 'idle'
    const announce = (runId: string) => {
      for (const id of listeners.get(RUN_STARTED_EVENT) ?? []) {
        handlers.get(id)?.({ event: RUN_STARTED_EVENT, id, payload: { sessionId: SESSION, runId } })
      }
    }
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        if (command === 'plugin:event|listen') {
          const name = String(args?.event ?? '')
          const id = Number(args?.handler ?? 0)
          const set = listeners.get(name) ?? new Set<number>()
          set.add(id)
          listeners.set(name, set)
          return id
        }
        if (command === 'plugin:event|unlisten') {
          listeners.get(String(args?.event ?? ''))?.delete(Number(args?.eventId ?? 0))
          return null
        }
        if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
        if (command === 'session_list') {
          return {
            sessions: [{ ...summary(phase === 'idle' ? 'idle' : 'running'), messageCount: 1 }],
            total: 1,
          }
        }
        if (command === 'session_projects') return []
        if (command === 'session_open') return { ...summary('idle'), messageCount: 0 }
        if (command === 'session_detail') {
          const running = phase !== 'idle'
          return {
            session: { ...summary(running ? 'running' : 'idle'), messageCount: phase === 'new' ? 2 : 1 },
            messages:
              phase === 'new'
                ? [
                    ...detail('completed').messages,
                    {
                      id: `${SESSION}:m2`,
                      sessionId: SESSION,
                      runId: RUN2,
                      role: 'user' as const,
                      text: 'worker report',
                      seq: 2,
                      createdAt: '2026-12-09T00:00:02Z',
                    },
                  ]
                : detail('completed').messages,
            runs:
              phase === 'new'
                ? [
                    { ...detail('completed').runs[0] },
                    {
                      id: RUN2,
                      sessionId: SESSION,
                      status: 'running' as const,
                      startedAt: '2026-12-09T00:00:02Z',
                      prompt: 'worker report',
                    },
                  ]
                : phase === 'old'
                  ? [
                      {
                        id: RUN,
                        sessionId: SESSION,
                        status: 'running' as const,
                        startedAt: '2026-12-09T00:00:00Z',
                        prompt: 'hello',
                      },
                    ]
                  : [],
          }
        }
        if (command === 'session_events') {
          const after = Number(args?.afterSeq ?? 0)
          const runId = typeof args?.runId === 'string' ? args.runId : null
          const rows =
            phase === 'old'
              ? TURN
              : phase === 'new'
                ? runId === RUN2
                  ? WAKE
                  : runId === RUN
                    ? []
                    : [...TURN, ...WAKE]
                : []
          return rows.filter((row) => row.seq > after)
        }
        if (command === 'session_send') {
          phase = 'old'
          announce(RUN)
          await new Promise((resolve) => setTimeout(resolve, 30))
          phase = 'new'
          announce(RUN2)
          return { runId: RUN, status: 'completed', error: null, eventCount: TURN.length }
        }
        if (command === 'workspace_defaults') {
          return {
            defaultWorkspace: 'C:////Users////A////Anvil',
            projectsRoot: 'C:////Users////A////Anvil////Projects',
          }
        }
        return null
      },
      transformCallback: (callback: Handler) => {
        const id = ++nextId
        handlers.set(id, callback)
        return id
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    window.localStorage.setItem('anvil.chat.session', SESSION)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await waitFor(() =>
      expect(listeners.get(RUN_STARTED_EVENT)?.size ?? 0).toBeGreaterThan(0),
    )

    await userEvent.type(composer, 'hello')
    await userEvent.click(screen.getByTestId('chat-send'))

    // The old send has returned while the wake run is already streaming: the
    // page must follow the new run, not show an idle composer that rejects the
    // next message with "already has a run in flight".
    const bubble = await screen.findByTestId('chat-message-streaming')
    await waitFor(() => expect(bubble.textContent).toContain('wake answer'))
    expect(screen.getByTestId('chat-composer-form')).toHaveAttribute('data-working', 'true')
    expect(screen.queryByText(/already has a run in flight/)).toBeNull()
  })
})
