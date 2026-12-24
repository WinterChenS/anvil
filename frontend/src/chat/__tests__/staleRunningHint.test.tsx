// A hint left behind when the turn ended while the chat page was away.
//
// The chat page sets `runningId` between sending and the first ledger read, and
// the sidebar spins that row from the hint. The hint used to be cleared only by
// the same ChatPage mount that set it: leaving /chat unmounted the page, the
// host finished the run, and returning found an idle ledger plus a hint nobody
// owned — a spinner that never went away. The provider now owns the hint
// lifecycle (including the send->ledger race guard), and the chat page clears a
// stale hint it finds on an idle view.

import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../i18n/LanguageProvider'
import { ChatHistoryProvider, useChatHistory, type ChatHistory } from '../ChatHistoryProvider'
import ChatHistoryPanel from '../../pages/chat/ChatHistoryPanel'
import ChatPage from '../../pages/chat/ChatPage'
import type { TauriInternals } from '../../host/tauri'
import type { SessionDetail, SessionSummary } from '../client'

const ALPHA = 'pi-a'
const BETA = 'pi-b'

function summary(
  id: string,
  title: string,
  status: SessionSummary['status'] = 'idle',
): SessionSummary {
  return {
    id,
    runtimeId: 'pi',
    title,
    status,
    nativeId: `native-${id}`,
    model: 'auto/gpt-5.6-sol',
    projectPath: 'D:\\work\\alpha',
    pinned: false,
    archived: false,
    messageCount: 2,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-11T00:00:00Z',
    updatedAt: '2026-12-11T00:00:00Z',
    preview: '',
  }
}

function detail(id: string): SessionDetail {
  const title = id === ALPHA ? 'Alpha chat' : 'Beta chat'
  return {
    session: { ...summary(id, title), messageCount: 2 },
    messages: [
      {
        id: `${id}:m1`,
        sessionId: id,
        runId: `${id}:r1`,
        role: 'user',
        text: `${title} question`,
        seq: 1,
        createdAt: '2026-12-11T00:00:00Z',
      },
      {
        id: `${id}:m2`,
        sessionId: id,
        runId: `${id}:r1`,
        role: 'assistant',
        text: id === ALPHA ? 'alpha answer' : 'beta answer',
        seq: 2,
        createdAt: '2026-12-11T00:00:01Z',
      },
    ],
    runs: [
      {
        id: `${id}:r1`,
        sessionId: id,
        status: 'completed',
        startedAt: '2026-12-11T00:00:00Z',
        endedAt: '2026-12-11T00:00:01Z',
        prompt: `${title} question`,
      },
    ],
  }
}

/**
 * A ledger whose rows the test can change between reads.
 *
 * `total` can lie above the page length to model an incomplete first page.
 */
function installHistoryHost(rows: SessionSummary[], total = rows.length) {
  const calls: string[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      const sessionId = String(args?.sessionId ?? '')
      if (command === 'session_list') return { sessions: rows, total }
      if (command === 'session_projects') return []
      if (command === 'session_detail') return detail(sessionId === BETA ? BETA : ALPHA)
      if (command === 'session_events') return []
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
        return {
          agents: [],
          runtimes: [],
          models: [],
          skills: [],
          tools: [],
          mcp: [],
          syncs: [],
          adapterFailures: [],
          scannedAt: '2026-12-11T00:00:00Z',
        }
      }
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return { calls }
}

let history: ChatHistory | null = null
function HistoryProbe() {
  history = useChatHistory()
  if (!history) return null
  return (
    <ChatHistoryPanel
      sample={false}
      live={{
        sessions: history.sessions,
        projects: history.projects,
        activeId: history.activeId,
        runningId: history.runningId,
        activityId: history.activityId,
        onOpen: vi.fn(),
        onNew: vi.fn(),
        onRename: vi.fn(),
        onPin: vi.fn(),
        onArchive: vi.fn(),
        onDelete: vi.fn(),
        onFork: vi.fn(),
        onCompact: vi.fn(),
      }}
    />
  )
}

function mountHistory() {
  return render(
    <MemoryRouter initialEntries={['/chat']}>
      <LanguageProvider>
        <ChatHistoryProvider>
          <HistoryProbe />
        </ChatHistoryProvider>
      </LanguageProvider>
    </MemoryRouter>,
  )
}

/** Let the provider's first list read and any hint read settle. */
async function flush() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(0)
  })
}

beforeEach(() => {
  history = null
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the running hint lifecycle', () => {
  it('clears a stale hint after returning to an idle conversation', async () => {
    vi.useFakeTimers()
    const host = installHistoryHost([summary(ALPHA, 'Alpha chat')])
    mountHistory()
    await flush()
    expect(history!.sessions).toHaveLength(1)

    // The reader left mid-turn; the provider still carries the hint when the
    // turn ends away from the chat page.
    act(() => history!.setRunningId(ALPHA))
    expect(history!.runningId).toBe(ALPHA)
    expect(screen.getByTestId(`chat-history-running-${ALPHA}`)).toBeInTheDocument()

    // The immediate read still sees the row idle; that alone is not proof the
    // turn ended, because `session_send` may not have written `running` yet.
    await flush()
    expect(host.calls.filter((call) => call === 'session_list').length).toBeGreaterThan(1)
    expect(history!.runningId).toBe(ALPHA)
    expect(screen.getByTestId(`chat-history-running-${ALPHA}`)).toBeInTheDocument()

    // After the grace window the idle row is conclusive and the spinner goes.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000)
    })
    expect(history!.runningId).toBeNull()
    expect(screen.queryByTestId(`chat-history-running-${ALPHA}`)).toBeNull()
  })

  it('keeps a hint whose ledger row is running past the grace window', async () => {
    vi.useFakeTimers()
    const rows = [summary(ALPHA, 'Alpha chat', 'running')]
    installHistoryHost(rows)
    mountHistory()
    await flush()

    act(() => history!.setRunningId(ALPHA))
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000)
    })
    expect(history!.runningId).toBe(ALPHA)
    expect(screen.getByTestId(`chat-history-running-${ALPHA}`)).toBeInTheDocument()

    // The host finishes the run: once the row is idle the hint clears without
    // waiting another grace window, because the row was already seen running.
    rows[0] = summary(ALPHA, 'Alpha chat', 'idle')
    await act(async () => {
      await history!.refresh()
    })
    expect(history!.runningId).toBeNull()
    expect(screen.queryByTestId(`chat-history-running-${ALPHA}`)).toBeNull()
  })

  it('does not clear a fresh hint on a read that still shows the row missing', async () => {
    vi.useFakeTimers()
    const rows = [summary(BETA, 'Beta chat')]
    installHistoryHost(rows)
    mountHistory()
    await flush()

    act(() => history!.setRunningId(ALPHA))
    await flush()
    // A new session's row may not be in the complete list yet; the first read
    // must not drop the spinner before the grace window.
    expect(history!.runningId).toBe(ALPHA)

    await act(async () => {
      await history!.refresh()
    })
    expect(history!.runningId).toBe(ALPHA)

    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000)
    })
    expect(history!.runningId).toBeNull()
  })

  it('clears a stale hint as soon as the idle chat page sees it', async () => {
    installHistoryHost([summary(ALPHA, 'Alpha chat'), summary(BETA, 'Beta chat')])
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <LanguageProvider>
          <ChatHistoryProvider>
            <HistoryProbe />
            <ChatPage />
          </ChatHistoryProvider>
        </LanguageProvider>
      </MemoryRouter>,
    )
    await waitFor(() => expect(history).not.toBeNull())
    await waitFor(() => expect(history!.sessions).toHaveLength(2))

    // Returning to an idle page after the turn ended elsewhere: no local
    // `hintedRun` ref exists on this mount, but the stale hint must still go.
    act(() => history!.setRunningId(ALPHA))
    await waitFor(() => expect(history!.runningId).toBeNull())
    expect(screen.queryByTestId(`chat-history-running-${ALPHA}`)).toBeNull()
  })
})
