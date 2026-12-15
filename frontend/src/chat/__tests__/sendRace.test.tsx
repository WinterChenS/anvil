// Two sends in flight at once.
//
// The composer stays usable while the first send's `session_open` is in the
// host, and 0.1.43 let whichever send came back *last* own the screen. The
// field report was two sessions created at the same second: the older send
// resumed after the reader had already started another conversation and called
// `setCurrent` on its own session, and the page then flickered between the two
// — the loading placeholder in between — because each published id made the
// other one look like an open request.
//
// Both halves of that are pinned down here: the late session must not take the
// view, and the settled page must stop asking the host for one conversation
// after another.

import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import type { TauriInternals } from '../../host/tauri'
import type { SessionDetail, SessionEvent, SessionSummary } from '../client'

const FIRST = 'pi-first'
const SECOND = 'pi-second'

function summary(id: string, title: string): SessionSummary {
  return {
    id,
    runtimeId: 'pi',
    title,
    status: 'idle',
    nativeId: `native-${id}`,
    model: 'auto/gpt-5.6-sol',
    projectPath: 'D:\\work\\alpha',
    pinned: false,
    archived: false,
    messageCount: 0,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-10T00:00:00Z',
    updatedAt: '2026-12-10T00:00:00Z',
    preview: '',
  }
}

const catalog = {
  agents: [
    {
      id: 'default',
      name: 'Default Agent',
      runtimeId: 'pi',
      modelId: 'auto/gpt-5.6-sol',
      isDefault: true,
      updatedAt: '2026-12-10T00:00:00Z',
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
      health: { checkedAt: '2026-12-10T00:00:00Z', latencyMs: 5, detail: null },
      lastSeen: '2026-12-10T00:00:00Z',
      firstSeen: '2026-12-10T00:00:00Z',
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
      verifiedAt: '2026-12-10T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-10T00:00:00Z',
      hasCredential: true,
    },
  ],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-12-10T00:00:00Z',
}

const titleOf = (id: string) => (id === FIRST ? 'first chat' : 'second chat')

/**
 * A host whose *first* `session_open` waits for the test.
 *
 * That is the writer lock the report describes: the command is in flight for
 * as long as it takes, and the reader keeps typing meanwhile.
 */
function installHost({ streamSecond = false }: { streamSecond?: boolean } = {}) {
  const openSessions = new Set<string>()
  const sent: string[] = []
  const detailCalls: string[] = []
  const streamed: SessionEvent[] = []
  let openCalls = 0
  let releaseFirstOpen: () => void = () => undefined

  const detailFor = (id: string): SessionDetail => {
    const title = titleOf(id)
    const messages = sent.includes(id)
      ? [
          {
            id: `${id}:m1`,
            sessionId: id,
            runId: `${id}:r1`,
            role: 'user' as const,
            text: id === FIRST ? 'first question' : 'second question',
            seq: 1,
            createdAt: '2026-12-10T00:00:00Z',
          },
          {
            id: `${id}:m2`,
            sessionId: id,
            runId: `${id}:r1`,
            role: 'assistant' as const,
            text: `${title} answer`,
            seq: 2,
            createdAt: '2026-12-10T00:00:01Z',
          },
        ]
      : []
    return {
      session: { ...summary(id, title), messageCount: messages.length },
      messages,
      runs: sent.includes(id)
        ? [
            {
              id: `${id}:r1`,
              sessionId: id,
              status: 'completed' as const,
              startedAt: '2026-12-10T00:00:00Z',
              endedAt: '2026-12-10T00:00:01Z',
              prompt: id === FIRST ? 'first question' : 'second question',
            },
          ]
        : [],
    }
  }

  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      const sessionId = String(args?.sessionId ?? '')
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
      if (command === 'session_list') {
        const rows = [...openSessions].map((id) => summary(id, titleOf(id)))
        return { sessions: rows, total: rows.length }
      }
      if (command === 'session_projects') return []
      if (command === 'session_open') {
        openCalls += 1
        if (openCalls === 1) {
          await new Promise<void>((resolve) => {
            releaseFirstOpen = resolve
          })
          openSessions.add(FIRST)
          return summary(FIRST, titleOf(FIRST))
        }
        openSessions.add(SECOND)
        return summary(SECOND, titleOf(SECOND))
      }
      if (command === 'session_detail') {
        detailCalls.push(sessionId)
        return detailFor(sessionId)
      }
      if (command === 'session_events') {
        // A turn the host is still writing: every read sees one more row, the
        // way a live run grows while the page polls it.
        if (!streamSecond || sessionId !== SECOND) return []
        const after = Number(args?.afterSeq ?? 0)
        if (streamed.length < 60) {
          const seq = streamed.length + 1
          streamed.push({
            sessionId: SECOND,
            runId: `${SECOND}:r1`,
            seq,
            kind: 'text_delta',
            at: '2026-12-10T00:00:00Z',
            payload: { delta: 'tok ' },
          })
        }
        return streamed.filter((row) => row.seq > after)
      }
      if (command === 'session_send') {
        sent.push(sessionId)
        if (streamSecond && sessionId === SECOND) {
          // The visible turn never ends inside this test: the page is watching
          // it stream while the other send finishes behind it.
          await new Promise(() => {})
        }
        // A turn the page can watch settle without fake timers.
        await new Promise((resolve) => setTimeout(resolve, 80))
        return { runId: `${sessionId}:r1`, status: 'completed', eventCount: 2 }
      }
      if (command === 'session_abort') return true
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return {
    sent,
    detailCalls,
    openCalls: () => openCalls,
    releaseFirstOpen: () => releaseFirstOpen(),
  }
}

type Host = ReturnType<typeof installHost>

const composer = () => screen.getByTestId('chat-composer')
const thread = () => screen.getByTestId('chat-thread')

/**
 * Type and send twice while the first `session_open` is still in the host.
 *
 * By the time this resolves the second conversation is on screen and its turn
 * has landed; the first one is still waiting for its session.
 */
async function twoSendsInFlight(host: Host) {
  await waitFor(() => expect(composer()).not.toBeDisabled())
  await userEvent.type(composer(), 'first question')
  await userEvent.click(screen.getByTestId('chat-send'))
  await waitFor(() => expect(host.openCalls()).toBe(1))

  await userEvent.type(composer(), 'second question')
  await userEvent.click(screen.getByTestId('chat-send'))
  await waitFor(() => expect(thread()).toHaveTextContent('second chat answer'))
  expect(host.sent).toEqual([SECOND])
  expect(host.openCalls()).toBe(2)
}

/** What the page is showing, sampled so one lucky frame cannot pass a test. */
async function sampleTitles(rounds = 20): Promise<string[]> {
  const seen = new Set<string>()
  for (let round = 0; round < rounds; round += 1) {
    await new Promise((resolve) => setTimeout(resolve, 20))
    const list = screen.queryByTestId('chat-message-list')
    const label = list?.getAttribute('aria-label')
    if (label) seen.add(label)
    else seen.add(screen.queryByTestId('chat-loading') ? '(loading)' : '(no conversation)')
  }
  return [...seen].sort()
}

/** Wait until the host stops being asked for session details. */
async function settledDetailCalls(host: Host): Promise<number> {
  // The first flow finishes about a second after it is released: the send
  // itself, one poll tick, and the rail read it paces at 400 ms. Wait for its
  // own detail read, then for the count to hold still.
  await waitFor(() => expect(host.detailCalls).toContain(FIRST))
  let last = -1
  let stable = 0
  for (let round = 0; round < 60; round += 1) {
    await new Promise((resolve) => setTimeout(resolve, 60))
    const now = host.detailCalls.length
    stable = now === last ? stable + 1 : 0
    last = now
    if (stable >= 8) break
  }
  return last
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('two sends in flight', () => {
  it('keeps the conversation the reader started second when the first send comes back late', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await twoSendsInFlight(host)

    // The first send finally gets its session. It belongs to the host — the
    // turn must still go out — but it is not the conversation on screen.
    host.releaseFirstOpen()
    await waitFor(() => expect(host.sent).toContain(FIRST))

    expect(await sampleTitles()).toEqual(['second chat'])
    expect(thread()).toHaveTextContent('second question')
    expect(thread()).not.toHaveTextContent('first question')
  })

  it('settles on one conversation instead of asking for both in a loop', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await twoSendsInFlight(host)
    host.releaseFirstOpen()
    await waitFor(() => expect(host.sent).toContain(FIRST))

    // Publishing a conversation's id and loading it after the fact used to
    // feed each other: every `session_detail` answer moved the page to the
    // other id, which asked for it again. A page that has settled stops
    // calling the host at all, and stays on the conversation it settled on.
    const settled = await settledDetailCalls(host)
    expect(await sampleTitles()).toEqual(['second chat'])
    expect(host.detailCalls.length).toBe(settled)
  })

  it('keeps streaming the visible turn when the older send finishes', async () => {
    const host = installHost({ streamSecond: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    await waitFor(() => expect(composer()).not.toBeDisabled())
    await userEvent.type(composer(), 'first question')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(host.openCalls()).toBe(1))

    await userEvent.type(composer(), 'second question')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-streaming')).toBeInTheDocument(),
    )

    // The first send comes back and finishes *behind* the turn on screen. Its
    // poll stop used to be one flag for the whole page, so the reader watched
    // an answer stop arriving because another conversation's turn had ended.
    host.releaseFirstOpen()
    await waitFor(() => expect(host.sent).toContain(FIRST))
    // Long enough for that flow to finish its send, drain the ledger and read
    // the rail it paces at 400 ms.
    await new Promise((resolve) => setTimeout(resolve, 900))

    const bubble = () => screen.getByTestId('chat-message-streaming')
    const before = (bubble().textContent ?? '').length
    expect(before).toBeGreaterThan(0)
    // Several poll ticks of the visible turn, all of them after the other flow
    // was already over.
    await new Promise((resolve) => setTimeout(resolve, 700))
    expect((bubble().textContent ?? '').length).toBeGreaterThan(before)
  })
})
