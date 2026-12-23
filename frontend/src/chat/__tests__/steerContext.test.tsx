// A steer is part of the transcript's record, including the attachments that
// joined the live turn. The ledger stores the resolved context on both the
// `user_steer` event and the hidden steered user row; the page renders the
// event and its chips once, never the hidden row a second time.

import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import type { TauriInternals } from '../../host/tauri'
import type { ResolvedRef, SessionDetail, SessionEvent, SessionSummary } from '../client'
import { buildTurnParts } from '../useChatSession'

const SESSION = 'pi-steer'
const RUN = `${SESSION}:r1`
const CONTEXT: ResolvedRef = {
  kind: 'file',
  path: '/work/uploads/spec.txt',
  label: 'spec.txt',
  bytes: 42,
  chars: 12,
  truncated: false,
  outsideRoot: false,
}

function summary(): SessionSummary {
  return {
    id: SESSION,
    runtimeId: 'pi',
    title: 'steer context',
    status: 'idle',
    nativeId: 'native-steer',
    model: 'auto/gpt-5.6-sol',
    projectPath: '/work',
    pinned: false,
    archived: false,
    messageCount: 3,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-23T00:00:00Z',
    updatedAt: '2026-12-23T00:00:02Z',
    preview: '已查看',
  }
}

function detail(withContext: boolean): SessionDetail {
  return {
    session: summary(),
    messages: [
      {
        id: `${SESSION}:m1`,
        sessionId: SESSION,
        runId: RUN,
        role: 'user',
        text: '请分析项目',
        seq: 1,
        createdAt: '2026-12-23T00:00:00Z',
      },
      {
        id: `${SESSION}:m2`,
        sessionId: SESSION,
        runId: RUN,
        role: 'user',
        text: '请查看附件',
        seq: 2,
        createdAt: '2026-12-23T00:00:01Z',
        meta: withContext ? { steer: true, context: [CONTEXT] } : { steer: true },
      },
      {
        id: `${SESSION}:m3`,
        sessionId: SESSION,
        runId: RUN,
        role: 'assistant',
        text: '已查看',
        seq: 3,
        createdAt: '2026-12-23T00:00:02Z',
      },
    ],
    runs: [
      {
        id: RUN,
        sessionId: SESSION,
        status: 'completed',
        startedAt: '2026-12-23T00:00:00Z',
        endedAt: '2026-12-23T00:00:02Z',
        prompt: '请分析项目',
      },
    ],
  }
}

function events(withContext: boolean): SessionEvent[] {
  return [
    { sessionId: SESSION, runId: RUN, seq: 1, kind: 'turn_started', at: '2026-12-23T00:00:00Z', payload: { prompt: '请分析项目' } },
    {
      sessionId: SESSION,
      runId: RUN,
      seq: 2,
      kind: 'user_steer',
      at: '2026-12-23T00:00:01Z',
      payload: withContext
        ? { text: '请查看附件', context: [CONTEXT] }
        : { text: '请查看附件' },
    },
    { sessionId: SESSION, runId: RUN, seq: 3, kind: 'text_delta', at: '2026-12-23T00:00:02Z', payload: { delta: '已查看' } },
    { sessionId: SESSION, runId: RUN, seq: 4, kind: 'turn_completed', at: '2026-12-23T00:00:02Z', payload: { status: 'completed' } },
  ]
}

const catalog = {
  agents: [
    {
      id: 'default',
      name: 'Default Agent',
      runtimeId: 'pi',
      modelId: 'auto/gpt-5.6-sol',
      isDefault: true,
      updatedAt: '2026-12-23T00:00:00Z',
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
      health: { checkedAt: '2026-12-23T00:00:00Z', latencyMs: 5, detail: null },
      lastSeen: '2026-12-23T00:00:00Z',
      firstSeen: '2026-12-23T00:00:00Z',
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
      verifiedAt: '2026-12-23T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-23T00:00:00Z',
      hasCredential: true,
    },
  ],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-12-23T00:00:00Z',
}

function installHost(withContext: boolean) {
  const internals = {
    invoke: async (command: string) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
      if (command === 'session_list') return { sessions: [summary()], total: 1 }
      if (command === 'session_projects') return []
      if (command === 'session_detail') return detail(withContext)
      if (command === 'session_events') return events(withContext)
      if (command === 'session_context') return null
      if (command === 'session_rail') return null
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

beforeEach(() => {
  window.localStorage.clear()
  window.localStorage.setItem('anvil.chat.session', SESSION)
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('a steer with attachments', () => {
  it('buildTurnParts keeps the resolved context on the steer part', () => {
    const withContext = buildTurnParts(events(true))
    const steer = withContext.find((part) => part.kind === 'steer')
    expect(steer).toMatchObject({ kind: 'steer', text: '请查看附件', context: [CONTEXT] })

    const plain = buildTurnParts(events(false))
    const plainSteer = plain.find((part) => part.kind === 'steer')
    expect(plainSteer).toMatchObject({ kind: 'steer', text: '请查看附件' })
    expect((plainSteer as { context?: unknown }).context).toBeUndefined()
  })

  it('renders the context chips inside the single steer note', async () => {
    installHost(true)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const note = await screen.findByTestId('chat-steer-note')
    expect(note).toHaveTextContent('请查看附件')
    expect(note).toHaveTextContent('spec.txt')
    expect(note.querySelector('[data-testid="chat-context-chips"]')).not.toBeNull()
    // The hidden steered user row is not drawn a second time.
    expect(screen.getAllByText('请查看附件')).toHaveLength(1)
    expect(screen.getAllByTestId('chat-message-user')).toHaveLength(1)
    expect(screen.getByText('已查看')).toBeInTheDocument()
  })

  it('leaves old text-only steers without chips', async () => {
    installHost(false)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const note = await screen.findByTestId('chat-steer-note')
    expect(note).toHaveTextContent('请查看附件')
    expect(note.querySelector('[data-testid="chat-context-chips"]')).toBeNull()
    expect(screen.queryByTestId('chat-context-chips')).toBeNull()
    await waitFor(() => expect(screen.getByText('已查看')).toBeInTheDocument())
  })
})
