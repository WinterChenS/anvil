// A conversation can still have work running after its main turn is over: a
// delegated sub-agent or a background worker outlives the turn that started it.
// The history row for that conversation keeps the same spinner, driven by a
// visual-only hint that must not be confused with `runningId` (which gates the
// queued-turn drain).

import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import { ChatHistoryProvider, useChatHistory, type ChatHistory } from '../../../chat/ChatHistoryProvider'
import type { TauriInternals, WorkerInfo } from '../../../host/tauri'
import type { RailSubAgent, RailView, SessionDetail, SessionSummary } from '../../../chat/client'

const ALPHA = 'pi-a'
const BETA = 'pi-b'

const catalog = {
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
        text: `${title} answer`,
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

function railView(subagents: RailSubAgent[]): RailView {
  return {
    turns: [],
    exec: [],
    artifacts: [],
    sources: [],
    references: [],
    subagents,
    browser: { state: 'unavailable', reason: '' },
    outsidePaths: 0,
    empty: subagents.length === 0,
  }
}

function agent(status: string): RailSubAgent {
  return {
    id: 'child-1',
    name: 'scout',
    task: 'count files',
    model: 'gpt-6-astra',
    status,
    turn: 1,
    runId: `${ALPHA}:r1`,
    steps: [],
    result: '',
    error: '',
  }
}

function worker(status: string): WorkerInfo {
  return {
    id: 'worker-1',
    sessionId: ALPHA,
    agent: 'scout',
    task: 'background job',
    model: null,
    status,
    startedAt: '2026-12-11T00:00:00Z',
    elapsedMs: 0,
  }
}

let workerRows: WorkerInfo[] = []
let railAgents: Record<string, RailSubAgent[]> = {}

function installAppHost() {
  const calls: string[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      const sessionId = String(args?.sessionId ?? '')
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
      if (command === 'session_list') {
        return {
          sessions: [summary(ALPHA, 'Alpha chat'), summary(BETA, 'Beta chat')],
          total: 2,
        }
      }
      if (command === 'session_projects') return []
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'C://Users//A//Anvil', projectsRoot: 'C://Users//A//Anvil//Projects' }
      }
      if (command === 'workspace_ensure') return 'C://Users//A//Anvil'
      if (command === 'pi_subagent_status') {
        return { installed: false, canInstall: false, extensionDir: '', detail: '' }
      }
      if (command === 'session_detail') return detail(sessionId === BETA ? BETA : ALPHA)
      if (command === 'session_latest_seq') return 0
      if (command === 'session_events') return []
      if (command === 'session_context' || command === 'session_context_list') return null
      if (command === 'session_rail') return railView(railAgents[sessionId] ?? [])
      if (command === 'worker_overview') return workerRows
      return null
    },
    listen: async () => () => undefined,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals as unknown as TauriInternals,
  })
  return { calls }
}

function renderApp() {
  return render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

async function openAlpha(user: ReturnType<typeof userEvent.setup>) {
  const row = await screen.findByRole('button', { name: /Alpha chat/ })
  await user.click(row)
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  workerRows = []
  railAgents = {}
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('history activity from sub-agents and workers', () => {
  it('spins the idle conversation while a background worker runs and clears when it ends', async () => {
    const user = userEvent.setup()
    workerRows = [worker('running')]
    const host = installAppHost()
    renderApp()
    await openAlpha(user)

    await waitFor(() =>
      expect(screen.getByTestId(`chat-history-running-${ALPHA}`)).toBeInTheDocument(),
    )
    expect(screen.queryByTestId(`chat-history-running-${BETA}`)).toBeNull()

    workerRows = [worker('completed')]
    await waitFor(() => expect(screen.queryByTestId(`chat-history-running-${ALPHA}`)).toBeNull(), {
      timeout: 4000,
    })
    expect(host.calls).toContain('worker_overview')
  }, 10_000)

  it('spins the idle conversation while a sub-agent runs and clears when it finishes', async () => {
    const user = userEvent.setup()
    railAgents = { [ALPHA]: [agent('running')] }
    const host = installAppHost()
    renderApp()
    await openAlpha(user)

    await waitFor(() =>
      expect(screen.getByTestId(`chat-history-running-${ALPHA}`)).toBeInTheDocument(),
    )
    expect(screen.queryByTestId(`chat-history-running-${BETA}`)).toBeNull()

    railAgents = { [ALPHA]: [agent('completed')] }
    // Re-opening the conversation re-reads its rail.
    await user.click(screen.getByRole('button', { name: /Alpha chat/ }))
    await waitFor(() => expect(host.calls.filter((call) => call === 'session_rail').length).toBeGreaterThan(1))
    await waitFor(() => expect(screen.queryByTestId(`chat-history-running-${ALPHA}`)).toBeNull())
  })

  it('drops the activity spinner when the reader leaves the chat page', async () => {
    const user = userEvent.setup()
    workerRows = [worker('running')]
    installAppHost()
    renderApp()
    await openAlpha(user)
    await waitFor(() =>
      expect(screen.getByTestId(`chat-history-running-${ALPHA}`)).toBeInTheDocument(),
    )

    const skills = document.querySelector('a[href="/skills"]') as HTMLAnchorElement
    await user.click(skills)
    await waitFor(() => expect(screen.getByTestId('skills-page')).toBeInTheDocument())
    await waitFor(() => expect(screen.queryByTestId(`chat-history-running-${ALPHA}`)).toBeNull())
  })
})

let history: ChatHistory | null = null
function HistoryProbe() {
  history = useChatHistory()
  return null
}

describe('activity hint independence from the running turn', () => {
  it('does not set runningId and does not block the queue drain', async () => {
    const sends: string[] = []
    let releaseList: (() => void) | null = null
    const listGate = new Promise<void>((resolve) => {
      releaseList = resolve
    })
    let firstList = true
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        const sessionId = String(args?.sessionId ?? '')
        if (command === 'session_list') {
          if (firstList) {
            firstList = false
            await listGate
          }
          return { sessions: [summary(ALPHA, 'Alpha chat')], total: 1 }
        }
        if (command === 'session_projects') return []
        if (command === 'session_detail') return detail(sessionId === BETA ? BETA : ALPHA)
        if (command === 'session_latest_seq') return 0
        if (command === 'session_events') return []
        if (command === 'session_send') {
          sends.push(String(args?.text ?? ''))
          await new Promise((resolve) => setTimeout(resolve, 10))
          return { runId: `${ALPHA}:r2`, status: 'completed', eventCount: 0 }
        }
        return null
      },
      listen: async () => () => undefined,
    }
    Object.defineProperty(window, '__TAURI_INTERNALS__', {
      configurable: true,
      value: internals as unknown as TauriInternals,
    })
    window.localStorage.setItem(
      'anvil.chat.queues',
      JSON.stringify({
        [ALPHA]: [{ id: 'q1', text: 'queued follow-up', refs: [] }],
      }),
    )

    history = null
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <LanguageProvider>
          <ChatHistoryProvider>
            <HistoryProbe />
          </ChatHistoryProvider>
        </LanguageProvider>
      </MemoryRouter>,
    )
    await waitFor(() => expect(history).not.toBeNull())

    act(() => history!.setActivityId(ALPHA))
    expect(history!.activityId).toBe(ALPHA)
    expect(history!.runningId).toBeNull()

    await act(async () => {
      releaseList?.()
      await Promise.resolve()
    })
    await waitFor(() => expect(sends).toContain('queued follow-up'))
    await waitFor(() => expect(history!.runningId).toBeNull())
  })
})
