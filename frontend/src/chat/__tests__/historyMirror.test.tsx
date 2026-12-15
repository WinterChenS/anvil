// A conversation the page did not ask for is not a request to load one.
//
// `activeId` has two writers: the reader (a counted open request, `switchSeq`)
// and the chat page itself, which mirrors the session it just created or
// restored into the sidebar so the list can highlight it. The reported flicker
// during 0.1.43 was those two writers reading each other's writes: with the
// page on B and a stale `activeId = A` in the same commit, the mirror write
// scheduled B while the page loaded A, and the two then kept handing the view
// back and forth.
//
// The test drives the mirror side directly, through the documented
// `setActive` ("record which session the chat page moved to, no navigation"):
// a write that is not a counted request must not move the page. The app shell
// is not needed for that, so the page is mounted on the two providers it reads
// the conversation from.

import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { LanguageProvider } from '../../i18n/LanguageProvider'
import { ChatHistoryProvider, useChatHistory, type ChatHistory } from '../ChatHistoryProvider'
import ChatPage from '../../pages/chat/ChatPage'
import type { TauriInternals } from '../../host/tauri'
import type { SessionDetail, SessionSummary } from '../client'

const ALPHA = 'pi-a'
const BETA = 'pi-b'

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
    messageCount: 2,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-11T00:00:00Z',
    updatedAt: '2026-12-11T00:00:00Z',
    preview: '',
  }
}

/** One settled exchange, so each conversation is recognisable on screen. */
function detail(id: string): SessionDetail {
  const title = id === ALPHA ? 'Alpha chat' : 'Beta chat'
  const answer = id === ALPHA ? 'alpha answer' : 'beta answer'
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
        text: answer,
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

const catalog = {
  agents: [
    {
      id: 'default',
      name: 'Default Agent',
      runtimeId: 'pi',
      modelId: 'auto/gpt-5.6-sol',
      isDefault: true,
      updatedAt: '2026-12-11T00:00:00Z',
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
      health: { checkedAt: '2026-12-11T00:00:00Z', latencyMs: 5, detail: null },
      lastSeen: '2026-12-11T00:00:00Z',
      firstSeen: '2026-12-11T00:00:00Z',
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
      verifiedAt: '2026-12-11T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-11T00:00:00Z',
      hasCredential: true,
    },
  ],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-12-11T00:00:00Z',
}

function installHost() {
  const detailCalls: string[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      const sessionId = String(args?.sessionId ?? '')
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
      if (command === 'session_list') {
        return {
          sessions: [summary(ALPHA, 'Alpha chat'), summary(BETA, 'Beta chat')],
          total: 2,
        }
      }
      if (command === 'session_projects') return []
      if (command === 'session_detail') {
        detailCalls.push(sessionId)
        return detail(sessionId)
      }
      if (command === 'session_events') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return { detailCalls }
}

/** Reaches the shared history the page and the sidebar both read. */
let history: ChatHistory | null = null
function HistoryProbe() {
  history = useChatHistory()
  return null
}

const thread = () => screen.getByTestId('chat-thread')

beforeEach(() => {
  history = null
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('a mirrored active id', () => {
  it('does not load the conversation it names', async () => {
    const host = installHost()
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

    // Open Alpha the way a history row does: a counted request.
    await waitFor(() => expect(history).not.toBeNull())
    history!.open(ALPHA)
    await waitFor(() => expect(thread()).toHaveTextContent('alpha answer'))
    expect(host.detailCalls).toContain(ALPHA)

    // Now the other writer: an id recorded without a request. It may be the
    // publish effect's own mirror write arriving late, and it must not move
    // the page — the page would then publish Alpha again, load the stale Beta,
    // and keep alternating.
    history!.setActive(BETA)
    await new Promise((resolve) => setTimeout(resolve, 300))

    expect(host.detailCalls).not.toContain(BETA)
    expect(thread()).toHaveTextContent('alpha answer')
    expect(thread()).not.toHaveTextContent('beta answer')
  })
})
