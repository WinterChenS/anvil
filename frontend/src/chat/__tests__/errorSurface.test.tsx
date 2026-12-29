// CHAT-ERROR-SURFACE-01: a provider failure or a pi auto-retry must be visible.
//
// Pi reports a failed model call as an assistant message with
// `stopReason: "error"`, retries it on its own, and exits 0 after
// `agent_settled`. The page used to end with no reply and no explanation.
// These tests pin down both the live card (including the 429 message), the
// retry notice while pi is retrying, and the stored failure that survives a
// reload or a switch between conversations.

import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import type { TauriInternals } from '../../host/tauri'
import type { SessionDetail, SessionEvent, SessionRun, SessionSummary } from '../client'

const SESSION = 'pi-1'
const RUN = 'pi-1:r1'
const RATE_LIMIT = '429 Too Many Requests: rate limit exceeded, retry after 5s'

function summary(
  id = SESSION,
  title = 'host test',
  status: SessionSummary['status'] = 'idle',
): SessionSummary {
  return {
    id,
    runtimeId: 'pi',
    title,
    status,
    nativeId: `native-${id}`,
    model: 'auto/gpt-5.6-sol',
    projectPath: 'D:\\project',
    pinned: false,
    archived: false,
    messageCount: 1,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-11-13T00:00:00Z',
    updatedAt: '2026-11-13T00:00:00Z',
    preview: '',
  }
}

function event(
  seq: number,
  kind: SessionEvent['kind'],
  payload: Record<string, unknown> = {},
  runId = RUN,
): SessionEvent {
  return { sessionId: SESSION, runId, seq, kind, at: '2026-11-13T00:00:00Z', payload }
}

function catalogSnapshot() {
  return {
    agents: [
      {
        id: 'default',
        name: 'Default Agent',
        runtimeId: 'pi',
        modelId: 'auto/gpt-5.6-sol',
        isDefault: true,
        updatedAt: '2026-11-13T00:00:00Z',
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
        health: { checkedAt: '2026-11-13T00:00:00Z', latencyMs: 5, detail: null },
        lastSeen: '2026-11-13T00:00:00Z',
        firstSeen: '2026-11-13T00:00:00Z',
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
        verifiedAt: '2026-11-13T00:00:00Z',
        isDefault: true,
        enabled: true,
        updatedAt: '2026-11-13T00:00:00Z',
        hasCredential: true,
      },
    ],
    skills: [],
    tools: [],
    mcp: [],
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-11-13T00:00:00Z',
  }
}

const EMPTY_RAIL = {
  turns: [],
  exec: [],
  artifacts: [],
  sources: [],
  references: [],
  browser: { state: 'unavailable', reason: 'no local page in this session' },
  outsidePaths: 0,
  empty: true,
}

function run(
  id: string,
  status: SessionRun['status'],
  error?: string,
  prompt = 'hello',
): SessionRun {
  return {
    id,
    sessionId: SESSION,
    status,
    startedAt: '2026-11-13T00:00:00Z',
    endedAt: '2026-11-13T00:00:05Z',
    ...(error ? { error } : {}),
    prompt,
  }
}

function userMessage(sessionId = SESSION, runId = RUN, text = 'hello') {
  return {
    id: `${sessionId}:m1`,
    sessionId,
    runId,
    role: 'user' as const,
    text,
    seq: 1,
    createdAt: '2026-11-13T00:00:00Z',
  }
}

function assistantMessage(sessionId = SESSION, runId = RUN, text = 'answer') {
  return {
    id: `${sessionId}:m2`,
    sessionId,
    runId,
    role: 'assistant' as const,
    text,
    seq: 2,
    createdAt: '2026-11-13T00:00:01Z',
  }
}

function conversationHost(options: {
  sessions?: () => SessionSummary[]
  ledger?: (afterSeq: number) => SessionEvent[]
  detail?: (sessionId: string) => SessionDetail
  send?: (sessionId: string, text: string) => unknown
  abort?: () => unknown
}) {
  const calls: string[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (command === 'catalog_snapshot' || command === 'catalog_refresh' || command === 'catalog_sync') {
        return catalogSnapshot()
      }
      if (command === 'pi_subagent_status' || command === 'pi_subagent_install') return null
      if (command === 'session_list') {
        const sessions = options.sessions?.() ?? [summary()]
        return { sessions, total: sessions.length }
      }
      if (command === 'session_projects') {
        return [
          {
            path: 'D:////project',
            name: 'project',
            sessionCount: 1,
            lastUpdated: '2026-11-13T00:00:00Z',
          },
        ]
      }
      if (command === 'session_rail') return EMPTY_RAIL
      if (command === 'session_events') {
        const after = Number((args as { afterSeq?: number } | undefined)?.afterSeq ?? 0)
        return (options.ledger?.(after) ?? []).filter((row) => row.seq > after)
      }
      if (command === 'session_detail') {
        const sessionId = String((args as { sessionId?: string } | undefined)?.sessionId ?? SESSION)
        return options.detail?.(sessionId) ?? {
          session: summary(sessionId),
          messages: [],
          runs: [],
        }
      }
      if (command === 'session_open') {
        return summary(SESSION, 'host test')
      }
      if (command === 'session_send') {
        const sendArgs = args as { sessionId?: string; text?: string } | undefined
        return options.send
          ? options.send(String(sendArgs?.sessionId ?? SESSION), String(sendArgs?.text ?? ''))
          : new Promise(() => {})
      }
      if (command === 'session_abort') return options.abort ? options.abort() : true
      if (command === 'session_approve') return null
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return { calls }
}

async function send(text: string) {
  const composer = screen.getByTestId('chat-composer')
  await waitFor(() => expect(composer).not.toBeDisabled())
  await userEvent.type(composer, text)
  await userEvent.click(screen.getByTestId('chat-send'))
}

function openChat() {
  render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('a provider failure stays on screen', () => {
  it('keeps the 429 failure when the terminal ledger row wins the send race', async () => {
    const ledger = [
      event(1, 'turn_started', { prompt: 'hello' }),
      event(2, 'unknown', {
        type: 'auto_retry',
        phase: 'start',
        attempt: 1,
        maxAttempts: 3,
        message: RATE_LIMIT,
      }),
      event(3, 'unknown', {
        type: 'auto_retry',
        phase: 'end',
        success: false,
        attempt: 3,
        finalError: RATE_LIMIT,
      }),
      event(4, 'turn_completed', { status: 'failed', error: RATE_LIMIT }),
    ]
    const detail: SessionDetail = {
      session: { ...summary(SESSION, 'host test', 'failed'), messageCount: 1 },
      messages: [userMessage()],
      runs: [run(RUN, 'failed', RATE_LIMIT)],
    }
    conversationHost({
      ledger: () => ledger,
      detail: () => detail,
      // The command never answers: only the ledger's terminal row can end
      // this turn, and its failed payload must still reach the page.
      send: () => new Promise(() => {}),
    })
    openChat()
    await send('hello')

    const card = await screen.findByTestId('chat-live-failure')
    expect(card).toHaveTextContent(RATE_LIMIT)
    expect(card).toHaveTextContent('本轮未能完成')
    // The stored run is the same failure: it must not stack a second card
    // behind the live one.
    await waitFor(() => expect(screen.queryByTestId('chat-live-retry')).toBeNull())
    expect(screen.queryByTestId('chat-run-failure')).toBeNull()
    expect(screen.getAllByTestId('chat-live-failure')).toHaveLength(1)
  })

  it('shows the retry notice with attempt/max and the provider reason, then hides it on success', async () => {
    const ledger: SessionEvent[] = [
      event(1, 'turn_started', { prompt: 'hello' }),
      event(2, 'text_delta', { delta: 'partial ' }),
      event(3, 'unknown', {
        type: 'auto_retry',
        phase: 'start',
        attempt: 1,
        maxAttempts: 3,
        message: RATE_LIMIT,
      }),
    ]
    let finished = false
    conversationHost({
      ledger: () => ledger,
      detail: () => ({
        session: summary(SESSION, 'host test', finished ? 'idle' : 'running'),
        messages: finished ? [userMessage(), assistantMessage(SESSION, RUN, 'final answer')] : [userMessage()],
        runs: [run(RUN, finished ? 'completed' : 'running')],
      }),
      send: () => new Promise(() => {}),
    })
    openChat()
    await send('hello')

    const notice = await screen.findByTestId('chat-live-retry')
    expect(notice).toHaveTextContent('正在重试（1/3）')
    expect(notice).toHaveTextContent(RATE_LIMIT)

    // The retry succeeds: the notice goes away and the answer lands.
    ledger.push(
      event(4, 'unknown', { type: 'auto_retry', phase: 'end', success: true, attempt: 1 }),
      event(5, 'text_delta', { delta: 'final answer' }),
      event(6, 'turn_completed', { status: 'completed' }),
    )
    finished = true

    await waitFor(() => expect(screen.queryByTestId('chat-live-retry')).toBeNull(), {
      timeout: 3000,
    })
    await waitFor(
      () => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('final answer'),
      { timeout: 3000 },
    )
    expect(screen.queryByTestId('chat-live-failure')).toBeNull()
    expect(screen.queryByTestId('chat-run-failure')).toBeNull()
  })

  it('shows the final provider error when retries are exhausted', async () => {
    const finalError = '429 Too Many Requests: retries exhausted'
    const ledger = [
      event(1, 'turn_started', { prompt: 'hello' }),
      event(2, 'text_delta', { delta: 'partial ' }),
      event(3, 'unknown', {
        type: 'auto_retry',
        phase: 'start',
        attempt: 3,
        maxAttempts: 3,
        message: finalError,
      }),
      event(4, 'unknown', {
        type: 'auto_retry',
        phase: 'end',
        success: false,
        attempt: 3,
        finalError,
      }),
      event(5, 'turn_completed', { status: 'failed', error: finalError }),
    ]
    conversationHost({
      ledger: () => ledger,
      detail: () => ({
        session: { ...summary(SESSION, 'host test', 'failed'), messageCount: 1 },
        messages: [userMessage()],
        runs: [run(RUN, 'failed', finalError)],
      }),
      send: () => new Promise(() => {}),
    })
    openChat()
    await send('hello')

    const card = await screen.findByTestId('chat-live-failure')
    expect(card).toHaveTextContent(finalError)
    await waitFor(() => expect(screen.queryByTestId('chat-live-retry')).toBeNull())
    // The abandoned partial stream is gone; only the exception is left.
    expect(card.closest('[data-testid="chat-message-list"]')?.textContent).not.toContain('partial')
  })

  it('does not show a failure card when the reader stops the turn', async () => {
    const ledger: SessionEvent[] = [event(1, 'turn_started', { prompt: 'hello' })]
    let aborted = false
    conversationHost({
      ledger: () => ledger,
      detail: () => ({
        session: summary(SESSION, 'host test', aborted ? 'idle' : 'running'),
        messages: [userMessage()],
        runs: [run(RUN, aborted ? 'aborted' : 'running')],
      }),
      send: () => new Promise(() => {}),
      abort: () => {
        aborted = true
        ledger.push(event(2, 'aborted', { reason: 'user' }))
        return true
      },
    })
    openChat()
    await send('hello')
    const action = screen.getByTestId('chat-send')
    await waitFor(() => expect(action).toHaveAttribute('data-mode', 'stop'))
    await userEvent.click(action)

    await waitFor(() => expect(screen.getByTestId('chat-send')).toHaveAttribute('data-mode', 'send'), {
      timeout: 3000,
    })
    expect(screen.queryByTestId('chat-live-failure')).toBeNull()
    expect(screen.queryByTestId('chat-run-failure')).toBeNull()
  })
})

describe('a stored failure stays visible after reload and switching', () => {
  it('renders the failed run error from session detail with no assistant message', async () => {
    const detail: SessionDetail = {
      session: { ...summary(SESSION, 'Alpha chat', 'failed'), messageCount: 1 },
      messages: [userMessage(SESSION, RUN, 'read the report')],
      runs: [run(RUN, 'failed', RATE_LIMIT, 'read the report')],
    }
    conversationHost({
      sessions: () => [{ ...summary(SESSION, 'Alpha chat', 'failed'), messageCount: 1 }],
      ledger: () => [],
      detail: () => detail,
    })
    window.localStorage.setItem('anvil.chat.session', SESSION)
    openChat()

    const card = await screen.findByTestId('chat-run-failure')
    expect(card).toHaveTextContent(RATE_LIMIT)
    expect(card).toHaveTextContent('本轮未能完成')
    expect(screen.queryByTestId('chat-live-failure')).toBeNull()
    expect(screen.getAllByTestId('chat-run-failure')).toHaveLength(1)
  })

  it('keeps the stored failure card across a switch away and back', async () => {
    const alpha = 'pi-a'
    const beta = 'pi-b'
    const alphaRun = 'pi-a:r1'
    const betaRun = 'pi-b:r1'
    const alphaDetail: SessionDetail = {
      session: { ...summary(alpha, 'Alpha chat', 'failed'), messageCount: 1 },
      messages: [userMessage(alpha, alphaRun, 'alpha prompt')],
      runs: [run(alphaRun, 'failed', RATE_LIMIT, 'alpha prompt')],
    }
    const betaDetail: SessionDetail = {
      session: { ...summary(beta, 'Beta chat'), messageCount: 2 },
      messages: [userMessage(beta, betaRun, 'beta prompt'), assistantMessage(beta, betaRun, 'beta answer')],
      runs: [run(betaRun, 'completed', undefined, 'beta prompt')],
    }
    const sessions = () => [
      { ...summary(alpha, 'Alpha chat', 'failed'), messageCount: 1 },
      { ...summary(beta, 'Beta chat'), messageCount: 2 },
    ]
    conversationHost({
      sessions,
      ledger: () => [],
      detail: (id) => (id === beta ? betaDetail : alphaDetail),
    })
    window.localStorage.setItem('anvil.chat.session', alpha)
    openChat()

    await screen.findByTestId('chat-run-failure')
    const panel = await screen.findByTestId('chat-history')
    await userEvent.click(await within(panel).findByText('Beta chat'))
    await waitFor(
      () => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('beta answer'),
      { timeout: 3000 },
    )
    expect(screen.queryByTestId('chat-run-failure')).toBeNull()

    await userEvent.click(within(panel).getByText('Alpha chat'))
    const card = await screen.findByTestId('chat-run-failure')
    expect(card).toHaveTextContent(RATE_LIMIT)
    expect(screen.queryByTestId('chat-live-failure')).toBeNull()
    expect(screen.getAllByTestId('chat-run-failure')).toHaveLength(1)
  })
})
