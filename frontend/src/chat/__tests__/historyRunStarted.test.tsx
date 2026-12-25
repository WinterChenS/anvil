// A run the host starts on its own — a scheduled fire, a DingTalk message, a
// worker report — creates a conversation the page never saw open. The sidebar
// used to list only what the initial read returned, so the new row stayed
// invisible until a manual reload or remount. The shared history provider now
// listens to `anvil://run-started` and refreshes the ledger list, without
// switching the open conversation or popping a notice.

import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../i18n/LanguageProvider'
import { ChatHistoryProvider, useChatHistory, type ChatHistory } from '../ChatHistoryProvider'
import ChatHistoryPanel from '../../pages/chat/ChatHistoryPanel'
import { RUN_STARTED_EVENT, type TauriInternals } from '../../host/tauri'
import type { SessionSummary } from '../client'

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
    messageCount: 1,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-11T00:00:00Z',
    updatedAt: '2026-12-11T00:00:00Z',
    preview: '',
  }
}

type Handler = (event: unknown) => void

/** A host whose ledger rows can change between reads and that pushes events. */
function installHistoryHost(rows: SessionSummary[]) {
  const calls: string[] = []
  const handlers = new Map<number, Handler>()
  const listeners = new Map<string, Set<number>>()
  let nextId = 0

  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (command === 'plugin:event|listen') {
        const event = String(args?.event ?? '')
        const id = Number(args?.handler ?? 0)
        const set = listeners.get(event) ?? new Set<number>()
        set.add(id)
        listeners.set(event, set)
        return id
      }
      if (command === 'plugin:event|unlisten') {
        listeners.get(String(args?.event ?? ''))?.delete(Number(args?.eventId ?? 0))
        return null
      }
      if (command === 'session_list') return { sessions: [...rows], total: rows.length }
      if (command === 'session_projects') return []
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

  const emit = (event: string, payload: unknown) => {
    for (const id of listeners.get(event) ?? []) {
      handlers.get(id)?.({ event, id, payload })
    }
  }
  return {
    calls,
    emit,
    listenersFor: (event: string) => listeners.get(event)?.size ?? 0,
    sessionListCalls: () => calls.filter((call) => call === 'session_list').length,
  }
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

function mount(path = '/chat') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <LanguageProvider>
        <ChatHistoryProvider>
          <HistoryProbe />
        </ChatHistoryProvider>
      </LanguageProvider>
    </MemoryRouter>,
  )
}

beforeEach(() => {
  history = null
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('host-originated runs refresh the history list', () => {
  it('shows a new running conversation as soon as the host announces its run', async () => {
    const rows = [summary(ALPHA, 'Alpha chat')]
    const host = installHistoryHost(rows)
    mount()

    const panel = await screen.findByTestId('chat-history')
    await waitFor(() => expect(within(panel).getByText('Alpha chat')).toBeInTheDocument())
    await waitFor(() => expect(host.listenersFor(RUN_STARTED_EVENT)).toBeGreaterThan(0))
    const before = host.sessionListCalls()
    expect(before).toBeGreaterThan(0)

    // A scheduled task or DingTalk message creates a brand-new conversation
    // and starts its turn on the host. No page interaction, no remount.
    rows.unshift(summary(BETA, 'Beta chat', 'running'))
    act(() => host.emit(RUN_STARTED_EVENT, { sessionId: BETA, runId: 'pi-b:r1' }))

    await waitFor(() => expect(within(panel).getByText('Beta chat')).toBeInTheDocument())
    expect(host.sessionListCalls()).toBeGreaterThan(before)
    expect(within(panel).getByText('Alpha chat')).toBeInTheDocument()
    // The row is running, so the shared sidebar spinner shows for it.
    expect(screen.getByTestId(`chat-history-running-${BETA}`)).toBeInTheDocument()
    // Refreshing the list must not switch the open conversation or navigate.
    expect(history!.activeId).toBeNull()
  })

  it('ignores unrelated events and cleans up its listener on unmount', async () => {
    const rows = [summary(ALPHA, 'Alpha chat')]
    const host = installHistoryHost(rows)
    const view = mount()
    await screen.findByTestId('chat-history')
    await waitFor(() => expect(within(screen.getByTestId('chat-history')).getByText('Alpha chat')).toBeInTheDocument())
    await waitFor(() => expect(host.listenersFor(RUN_STARTED_EVENT)).toBeGreaterThan(0))

    const before = host.sessionListCalls()
    act(() => host.emit('anvil://unrelated-event', { sessionId: BETA }))
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(host.sessionListCalls()).toBe(before)

    view.unmount()
    await waitFor(() => expect(host.listenersFor(RUN_STARTED_EVENT)).toBe(0))
  })

  it('does not touch the host in sample mode', async () => {
    const rows = [summary(ALPHA, 'Alpha chat')]
    const host = installHistoryHost(rows)
    mount('/chat?sample=chat')
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(host.calls).toEqual([])
    expect(host.sessionListCalls()).toBe(0)
    expect(host.listenersFor(RUN_STARTED_EVENT)).toBe(0)
  })
})
