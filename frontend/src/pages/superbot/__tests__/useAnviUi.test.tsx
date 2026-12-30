import { act, cleanup, render } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TauriInternals } from '../../../host/tauri'
import { ACTIVE_SUBAGENT_POLL_MS, useAnviUi } from '../useAnviUi'

type EventHandler = (event: unknown) => void

function subagent(overrides: Record<string, unknown> = {}) {
  return {
    agentId: 'anvi-agent-1',
    role: 'researcher',
    nativeRole: 'scout',
    goalSummary: '调研竞品定价',
    state: 'running',
    runId: 'run-1',
    createdAt: 900,
    updatedAt: 980,
    resultSummary: null,
    error: null,
    nativeState: 'running',
    model: 'fixture/deterministic-1',
    progress: {
      toolCount: 1,
      turnCount: 1,
      currentTool: 'read',
      activityState: 'working',
      recentTools: ['read'],
      observedAt: 990,
    },
    nativeObserved: true,
    ...overrides,
  }
}

function snapshot(overrides: Record<string, unknown> = {}) {
  return {
    generatedAt: 1_000,
    initialized: true,
    workspaceError: null,
    latestEventSeq: 0,
    latestAuditSeq: 0,
    events: [],
    audit: [],
    auditSkipped: 0,
    browser: null,
    tasks: [],
    subagents: [],
    files: [],
    supervisorActions: [],
    truncated: false,
    hasMore: false,
    workspace: null,
    ...overrides,
  }
}

interface SnapshotHost {
  calls: Array<{ command: string; args?: Record<string, unknown> }>
  listenerCount: (event: string) => number
  push: (next: unknown) => void
  holdNext: () => void
  pending: () => boolean
  resolve: (next: unknown) => void
  failNext: (message: string) => void
  resolveNext: (next: unknown) => void
}

function installHost(initial: unknown): SnapshotHost {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, EventHandler>()
  const listeners = new Map<string, Set<EventHandler>>()
  let callbackSeq = 0
  let current = initial
  const queue: unknown[] = []
  let pendingResolve: ((value: unknown) => void) | null = null
  let pendingNext = false
  let failMessage: string | null = null

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (command === 'plugin:event|listen') {
      const id = Number(args?.handler)
      const event = String(args?.event ?? '')
      const callback = callbacks.get(id)
      if (callback) {
        const set = listeners.get(event) ?? new Set<EventHandler>()
        set.add(callback)
        listeners.set(event, set)
      }
      return null
    }
    if (command === 'plugin:event|unlisten') {
      const event = String(args?.event ?? '')
      listeners.delete(event)
      return null
    }
    if (command === 'anvi_ui_snapshot') {
      if (failMessage !== null) {
        const message = failMessage
        failMessage = null
        throw new Error(message)
      }
      if (pendingNext) {
        pendingNext = false
        return new Promise<unknown>((resolve) => {
          pendingResolve = resolve
        })
      }
      const seen = calls.filter((call) => call.command === 'anvi_ui_snapshot').length
      if (queue.length > 0 && seen > 1) return queue.shift()
      return current
    }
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
    listenerCount: (event: string) => listeners.get(event)?.size ?? 0,
    push: (next: unknown) => {
      queue.push(next)
    },
    holdNext: () => {
      pendingNext = true
    },
    pending: () => pendingResolve !== null,
    resolve: (next: unknown) => {
      const resolve = pendingResolve
      pendingResolve = null
      resolve?.(next)
    },
    failNext: (message: string) => {
      failMessage = message
    },
    resolveNext: (next: unknown) => {
      current = next
    },
  }
}

function Probe() {
  const state = useAnviUi()
  const agent = state.snapshot.subagents[0]
  return (
    <div
      data-testid="probe"
      data-state={agent?.state ?? ''}
      data-error={agent?.error ?? ''}
      data-tools={String(agent?.progress?.toolCount ?? '')}
      data-error-kind={state.error?.kind ?? ''}
      data-error-message={state.error && 'message' in state.error ? state.error.message : ''}
    />
  )
}

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

async function advance(ms: number) {
  await act(async () => {
    vi.advanceTimersByTime(ms)
    await Promise.resolve()
    await Promise.resolve()
  })
}

beforeEach(() => {
  vi.useFakeTimers()
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('useAnviUi active-subagent polling', () => {
  it('polls live progress while active, then shows the terminal failure and stops polling', async () => {
    const host = installHost(
      snapshot({
        subagents: [
          subagent({
            progress: {
              toolCount: 1,
              turnCount: 1,
              currentTool: 'read',
              activityState: 'working',
              recentTools: ['read'],
              observedAt: 990,
            },
          }),
        ],
      }),
    )
    host.push(
      snapshot({
        generatedAt: 2_000,
        subagents: [
          subagent({
            updatedAt: 1_100,
            progress: {
              toolCount: 3,
              turnCount: 2,
              currentTool: 'grep',
              activityState: 'working',
              recentTools: ['read', 'grep'],
              observedAt: 1_200,
            },
          }),
        ],
      }),
    )
    host.push(
      snapshot({
        generatedAt: 3_000,
        subagents: [
          subagent({
            state: 'failed',
            nativeState: 'failed',
            updatedAt: 2_000,
            error: '原生子代理权限不足',
            progress: null,
          }),
        ],
      }),
    )
    const view = render(<Probe />)
    await flush()
    const probe = () => document.querySelector('[data-testid="probe"]') as HTMLElement
    expect(host.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(1)
    expect(probe().dataset.state).toBe('running')
    expect(probe().dataset.tools).toBe('1')

    await advance(ACTIVE_SUBAGENT_POLL_MS)
    expect(host.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(2)
    expect(probe().dataset.tools).toBe('3')

    await advance(ACTIVE_SUBAGENT_POLL_MS)
    expect(host.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(3)
    expect(probe().dataset.state).toBe('failed')
    expect(probe().dataset.error).toBe('原生子代理权限不足')

    // Terminal rows stop the interval: no further snapshot reads.
    await advance(ACTIVE_SUBAGENT_POLL_MS * 4)
    expect(host.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(3)
    view.unmount()
    expect(host.listenerCount('anvil://anvi-changed')).toBe(0)
  })

  it('does not poll without an active subagent and stops polling on unmount', async () => {
    const idleHost = installHost(
      snapshot({
        subagents: [subagent({ state: 'completed', nativeState: 'completed', progress: null })],
      }),
    )
    const idle = render(<Probe />)
    await flush()
    await advance(ACTIVE_SUBAGENT_POLL_MS * 3)
    expect(idleHost.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(1)
    idle.unmount()

    const activeHost = installHost(snapshot({ subagents: [subagent()] }))
    const active = render(<Probe />)
    await flush()
    expect(activeHost.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(1)
    await advance(ACTIVE_SUBAGENT_POLL_MS)
    expect(activeHost.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(2)
    active.unmount()
    await advance(ACTIVE_SUBAGENT_POLL_MS * 3)
    expect(activeHost.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(2)
    expect(activeHost.listenerCount('anvil://anvi-changed')).toBe(0)
  })

  it('keeps the last good snapshot on a failed poll and recovers without overlapping reads', async () => {
    const host = installHost(snapshot({ subagents: [subagent()] }))
    render(<Probe />)
    await flush()
    const probe = () => document.querySelector('[data-testid="probe"]') as HTMLElement
    expect(probe().dataset.state).toBe('running')

    host.failNext('anvi ui snapshot: desktop host is not available')
    await advance(ACTIVE_SUBAGENT_POLL_MS)
    expect(probe().dataset.state).toBe('running')
    expect(probe().dataset.errorKind).toBe('error')
    expect(probe().dataset.errorMessage).toBe('anvi ui snapshot: desktop host is not available')

    // The next poll is still in flight; further ticks must not start another read.
    const before = host.calls.filter((call) => call.command === 'anvi_ui_snapshot').length
    host.holdNext()
    await advance(ACTIVE_SUBAGENT_POLL_MS)
    expect(host.pending()).toBe(true)
    expect(host.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(before + 1)
    await advance(ACTIVE_SUBAGENT_POLL_MS * 2)
    expect(host.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(before + 1)

    await act(async () => {
      host.resolve(
        snapshot({
          generatedAt: 4_000,
          subagents: [
            subagent({
              state: 'completed',
              nativeState: 'completed',
              updatedAt: 3_000,
              resultSummary: '三条结论已整理',
              progress: null,
            }),
          ],
        }),
      )
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(probe().dataset.state).toBe('completed')
    expect(probe().dataset.errorKind).toBe('')
    const settled = host.calls.filter((call) => call.command === 'anvi_ui_snapshot').length
    await advance(ACTIVE_SUBAGENT_POLL_MS * 3)
    expect(host.calls.filter((call) => call.command === 'anvi_ui_snapshot')).toHaveLength(settled)
  })
})
