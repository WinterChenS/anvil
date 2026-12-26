// Switching the model of an open conversation must refresh the context gauge.
//
// The picker retargets the session, but the gauge kept showing the reading and
// the window of the model that was bound before the switch until the reader
// opened the conversation again. These tests pin the gauge's update, its
// identity rules across races and failures, and the absence of extra runtime
// probes.

import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { ContextUsage, SessionDetail, SessionEvent, SessionSummary } from '../../../chat/client'
import type { TauriInternals } from '../../../host/tauri'

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T | PromiseLike<T>) => void
  reject: (reason?: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve: (value: T | PromiseLike<T>) => void = () => undefined
  let reject: (reason?: unknown) => void = () => undefined
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

const SESSION_A = 'pi-a'
const SESSION_B = 'pi-b'

interface SessionConfig {
  id: string
  title: string
  model: string
  question: string
  answer: string
  running?: boolean
  agentId?: string
}

interface TestModel {
  id: string
  window?: number | null
  isDefault?: boolean
}

interface TestAgent {
  id: string
  name: string
  slug: string
  modelId: string
  /** Legacy preset label the old picker read; the catalog window must win. */
  contextWindow: string
  isDefault?: boolean
}

interface HostOptions {
  models: TestModel[]
  agents?: TestAgent[]
  sessions: SessionConfig[]
  contextByModel?: Record<string, ContextUsage | null>
  contextFor?: (
    sessionId: string,
    modelId: string,
    state: HostState,
  ) => Promise<ContextUsage | null> | ContextUsage | null
  setModelFor?: (sessionId: string, modelId: string, state: HostState) => Promise<void>
  events?: (sessionId: string, args: Record<string, unknown>, state: HostState) => SessionEvent[]
  latestSeq?: number
}

interface HostState {
  calls: { command: string; args: Record<string, unknown> }[]
  contextCalls: { sessionId: string; modelId: string }[]
  setModelCalls: { sessionId: string; modelId: string }[]
  openCalls: number
  sendCalls: number
  /** The model the ledger has stored for each session after saved switches. */
  models: Map<string, string>
  sessions: SessionConfig[]
}

function modelRow(model: TestModel, index: number) {
  return {
    runtimeId: 'pi',
    modelId: model.id,
    displayName: model.id,
    origin: 'custom',
    protocol: 'openai',
    endpoint: null,
    verified: true,
    verifiedAt: '2026-12-25T00:00:00Z',
    isDefault: model.isDefault ?? index === 0,
    enabled: true,
    updatedAt: '2026-12-25T00:00:00Z',
    hasCredential: true,
    ...(model.window !== undefined ? { contextWindow: model.window } : {}),
  }
}

function agentRow(agent: TestAgent) {
  return {
    id: agent.id,
    name: agent.name,
    avatar: 'bot-1',
    slug: agent.slug,
    description: '',
    runtimeId: 'pi',
    modelId: agent.modelId,
    isDefault: agent.isDefault ?? false,
    thinking: 'medium',
    contextWindow: agent.contextWindow,
    memory: false,
    autoCompact: true,
    systemPrompt: '',
    tools: [],
    skills: [],
    permission: 'medium',
    writableDirs: '',
    commandAllowlist: '',
    network: true,
    confirmDangerous: true,
    groupKind: 'main',
    delegatedFrom: '',
    delegationPolicy: 'auto',
    concurrency: 4,
    enabled: true,
    updatedAt: '2026-12-25T00:00:00Z',
  }
}

function catalog(options: HostOptions) {
  const agents = options.agents ?? []
  return {
    agents: agents.map(agentRow),
    runtimes: [
      {
        id: 'pi:1',
        runtimeId: 'pi',
        displayName: 'Pi Agent',
        version: '1.8.0',
        installPath: 'C://pi.CMD',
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
        health: { checkedAt: '2026-12-25T00:00:00Z', latencyMs: 5, detail: null },
        lastSeen: '2026-12-25T00:00:00Z',
        firstSeen: '2026-12-25T00:00:00Z',
        snapshotState: 'fresh',
        adapterRegistered: true,
      },
    ],
    models: options.models.map(modelRow),
    skills: [],
    tools: [],
    mcp: [],
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-12-25T00:00:00Z',
  }
}

function summaryFor(config: SessionConfig, model: string): SessionSummary {
  return {
    id: config.id,
    runtimeId: 'pi',
    title: config.title,
    status: config.running ? 'running' : 'idle',
    nativeId: `native-${config.id}`,
    model,
    projectPath: 'D:\\work\\alpha',
    ...(config.agentId ? { agentId: config.agentId } : {}),
    pinned: false,
    archived: false,
    messageCount: 2,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-25T00:00:00Z',
    updatedAt: '2026-12-25T00:00:00Z',
    preview: config.question,
  }
}

function detailFor(config: SessionConfig, model: string): SessionDetail {
  return {
    session: summaryFor(config, model),
    messages: [
      {
        id: `${config.id}:m1`,
        sessionId: config.id,
        runId: `${config.id}:r1`,
        role: 'user',
        text: config.question,
        seq: 1,
        createdAt: '2026-12-25T00:00:00Z',
      },
      {
        id: `${config.id}:m2`,
        sessionId: config.id,
        runId: `${config.id}:r1`,
        role: 'assistant',
        text: config.answer,
        seq: 2,
        createdAt: '2026-12-25T00:00:01Z',
      },
    ],
    runs: [
      {
        id: `${config.id}:r1`,
        sessionId: config.id,
        status: config.running ? 'running' : 'completed',
        startedAt: '2026-12-25T00:00:00Z',
        ...(config.running ? {} : { endedAt: '2026-12-25T00:00:01Z' }),
        prompt: config.question,
      },
    ],
  }
}

function installHost(options: HostOptions): HostState {
  const state: HostState = {
    calls: [],
    contextCalls: [],
    setModelCalls: [],
    openCalls: 0,
    sendCalls: 0,
    models: new Map(options.sessions.map((session) => [session.id, session.model])),
    sessions: options.sessions,
  }
  const snapshot = catalog(options)
  const configFor = (id: string) => options.sessions.find((session) => session.id === id)
  const modelOf = (id: string) => state.models.get(id) ?? configFor(id)?.model ?? ''

  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      const callArgs = args ?? {}
      state.calls.push({ command, args: callArgs })
      const sessionId = String(callArgs.sessionId ?? '')
      if (
        command === 'catalog_snapshot' ||
        command === 'catalog_refresh' ||
        command === 'catalog_sync_inventory' ||
        command === 'catalog_sync'
      ) {
        return snapshot
      }
      if (command === 'session_list') {
        return {
          sessions: options.sessions.map((session) => summaryFor(session, modelOf(session.id))),
          total: options.sessions.length,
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
      if (command === 'session_detail') {
        const config = configFor(sessionId)
        return config ? detailFor(config, modelOf(sessionId)) : null
      }
      if (command === 'session_latest_seq') return options.latestSeq ?? 2
      if (command === 'session_events') {
        return options.events ? options.events(sessionId, callArgs, state) : []
      }
      if (command === 'session_context') {
        const modelId = modelOf(sessionId)
        state.contextCalls.push({ sessionId, modelId })
        if (options.contextFor) return options.contextFor(sessionId, modelId, state)
        return options.contextByModel?.[modelId] ?? null
      }
      if (command === 'session_set_model') {
        const modelId = String(callArgs.model ?? '')
        state.setModelCalls.push({ sessionId, modelId })
        if (options.setModelFor) await options.setModelFor(sessionId, modelId, state)
        else state.models.set(sessionId, modelId)
        const config = configFor(sessionId)
        return config ? summaryFor(config, modelOf(sessionId)) : null
      }
      if (command === 'session_open') {
        state.openCalls += 1
        return summaryFor(
          { id: `pi-new-${state.openCalls}`, title: 'New chat', model: '', question: '', answer: '' },
          String(callArgs.model ?? ''),
        )
      }
      if (command === 'session_send') {
        state.sendCalls += 1
        return { runId: 'pi-sent:r1', status: 'completed', eventCount: 1 }
      }
      if (command === 'session_abort') return true
      if (command === 'session_context_list') return []
      return null
    },
    listen: async () => () => undefined,
    transformCallback: () => 1,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals as unknown as TauriInternals,
  })
  return state
}

function renderChat(activeSession?: string) {
  if (activeSession) window.localStorage.setItem('anvil.chat.session', activeSession)
  return render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const ring = () => screen.getByTestId('chat-context')
const composer = () => screen.getByTestId('chat-composer') as HTMLTextAreaElement

async function pickOption(value: string) {
  await userEvent.click(screen.getByTestId('chat-model-select'))
  const menu = await screen.findByTestId('chat-model-menu')
  const row = within(menu)
    .getAllByRole('option')
    .find((option) => option.getAttribute('data-value') === value)
  if (!row) throw new Error(`the model picker does not offer ${value}`)
  await userEvent.click(row)
  await waitFor(() => expect(screen.queryByTestId('chat-model-menu')).toBeNull())
}

const pickModel = (modelId: string) => pickOption(`pi::${modelId}`)
const pickAgent = (agentId: string) => pickOption(`agent:${agentId}`)

function defaultAgents(): TestAgent[] {
  return [
    {
      id: 'default',
      name: 'Default Agent',
      slug: 'default',
      modelId: 'auto/wide',
      contextWindow: '400K',
      isDefault: true,
    },
  ]
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the context gauge follows a model switch', () => {
  it('updates window, usage and percent on an existing conversation without leaving or sending', async () => {
    const contextB = deferred<ContextUsage | null>()
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 1_000_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: 'done answer',
        },
      ],
      contextByModel: {
        'auto/a': { tokens: 50_000, contextWindow: 200_000, percent: 25 },
      },
      contextFor: (_sessionId, modelId) =>
        modelId === 'auto/b'
          ? contextB.promise
          : Promise.resolve({ tokens: 50_000, contextWindow: 200_000, percent: 25 }),
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(screen.getByTestId('chat-thread')).toHaveTextContent('done answer'))
    await waitFor(() => expect(ring().title).toContain('50,000'))
    expect(ring().getAttribute('data-percent')).toBe('25.0')
    const eventsBefore = host.calls.filter((call) => call.command === 'session_events').length
    await userEvent.type(composer(), 'keep this draft')

    await pickModel('auto/b')
    // The new window is on screen immediately; while the new reading is in
    // flight the old measurement must not be divided by the new denominator.
    await waitFor(() => expect(ring().title).toContain('1M'))
    expect(ring().title).not.toContain('200K')
    expect(ring().title).not.toContain('50,000')
    expect(ring().getAttribute('data-percent')).toBe('0.0')

    contextB.resolve({ tokens: 50_000, contextWindow: 1_000_000, percent: 5 })
    await waitFor(() => expect(ring().title).toContain('50,000'))
    expect(ring().title).toContain('1M')
    expect(ring().getAttribute('data-percent')).toBe('5.0')
    expect(screen.getByTestId('chat-toast')).toHaveTextContent('已切换模型')

    expect(host.setModelCalls).toEqual([{ sessionId: SESSION_A, modelId: 'auto/b' }])
    // One bounded re-read after the switch, not one per refresh/tick.
    expect(host.contextCalls).toEqual([
      { sessionId: SESSION_A, modelId: 'auto/a' },
      { sessionId: SESSION_A, modelId: 'auto/b' },
    ])
    expect(host.openCalls).toBe(0)
    expect(host.sendCalls).toBe(0)
    // No attach/rebuild of the turn when only the model changed.
    expect(host.calls.filter((call) => call.command === 'session_events')).toHaveLength(eventsBefore)
    // The transcript and the draft survive the switch untouched.
    expect(screen.getByTestId('chat-thread')).toHaveTextContent('keep going')
    expect(screen.getByTestId('chat-thread')).toHaveTextContent('done answer')
    expect(composer().value).toBe('keep this draft')
    expect(screen.getByTestId('chat-model-select')).toHaveAttribute('data-value', 'pi::auto/b')
  })

  it('shows the conversation bound model when an existing conversation is opened', async () => {
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 1_000_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Bound chat',
          model: 'auto/b',
          question: 'bound question',
          answer: 'bound answer',
        },
      ],
      contextByModel: {
        'auto/b': { tokens: 12_345, contextWindow: 1_000_000, percent: 1.23 },
      },
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(screen.getByTestId('chat-thread')).toHaveTextContent('bound answer'))
    // Opening the conversation adopts its stored binding instead of leaving the
    // picker on the catalog default from the blank page.
    await waitFor(() =>
      expect(screen.getByTestId('chat-model-select')).toHaveAttribute('data-value', 'pi::auto/b'),
    )
    await waitFor(() => expect(ring().title).toContain('1M'))
    await waitFor(() => expect(ring().title).toContain('12,345'))
    expect(host.contextCalls).toEqual([{ sessionId: SESSION_A, modelId: 'auto/b' }])
    expect(host.setModelCalls).toEqual([])
    expect(host.openCalls).toBe(0)
  })

  it('uses the catalog window on a blank conversation and for a named Bot', async () => {
    const host = installHost({
      models: [
        { id: 'auto/wide', window: 200_000, isDefault: true },
        { id: 'auto/huge', window: 1_000_000 },
        { id: 'auto/bot', window: 500_000 },
        { id: 'auto/silent', window: null },
      ],
      agents: [
        ...defaultAgents(),
        {
          id: 'researcher',
          name: 'Researcher Bot',
          slug: 'researcher',
          modelId: 'auto/bot',
          contextWindow: '400K',
        },
      ],
      sessions: [],
    })
    renderChat()
    await waitFor(() => expect(composer()).not.toBeDisabled())
    // The catalog's real window wins over the saved agent's old preset label.
    expect(ring().title).toContain('200K')
    expect(ring().title).not.toContain('400K')

    await pickModel('auto/huge')
    await waitFor(() => expect(ring().title).toContain('1M'))

    await pickAgent('researcher')
    await waitFor(() => expect(screen.getByTestId('chat-model-select')).toHaveAttribute('data-value', 'agent:researcher'))
    expect(ring().title).toContain('500K')
    expect(ring().title).not.toContain('400K')

    await pickModel('auto/silent')
    await waitFor(() => expect(ring().title).toContain('—'))
    expect(ring().title).not.toContain('400K')
    expect(ring().title).not.toContain('500K')
    expect(ring().title).not.toContain('200K')

    // A blank conversation has no session id, so no backend switch or probe.
    expect(host.setModelCalls).toEqual([])
    expect(host.contextCalls).toEqual([])
    expect(host.openCalls).toBe(0)
    expect(host.sendCalls).toBe(0)
  })

  it('refreshes the reading even when the new model has the same window', async () => {
    const contextB = deferred<ContextUsage | null>()
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 200_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: 'done answer',
        },
      ],
      contextFor: (_sessionId, modelId) =>
        modelId === 'auto/b'
          ? contextB.promise
          : Promise.resolve({ tokens: 50_000, contextWindow: 200_000, percent: 25 }),
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(ring().title).toContain('50,000'))
    expect(ring().getAttribute('data-percent')).toBe('25.0')

    await pickModel('auto/b')
    // Old usage is gone while the new model's reading is being taken.
    await waitFor(() => expect(ring().title).not.toContain('50,000'))
    expect(ring().getAttribute('data-percent')).toBe('0.0')

    contextB.resolve({ tokens: 80_000, contextWindow: 200_000, percent: 40 })
    await waitFor(() => expect(ring().title).toContain('80,000'))
    expect(ring().getAttribute('data-percent')).toBe('40.0')
    expect(host.contextCalls.map((call) => call.modelId)).toEqual(['auto/a', 'auto/b'])
  })

  it('drops the old reading for a model that declares no window', async () => {
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/silent', window: null },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: 'done answer',
        },
      ],
      contextByModel: {
        'auto/a': { tokens: 50_000, contextWindow: 200_000, percent: 25 },
        'auto/silent': null,
      },
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(ring().title).toContain('50,000'))

    await pickModel('auto/silent')
    await waitFor(() => expect(ring().title).toContain('—'))
    expect(ring().title).not.toContain('200K')
    expect(ring().title).not.toContain('50,000')
    expect(ring().title).not.toContain('400K')
    expect(ring().getAttribute('data-percent')).toBe('0.0')
    expect(host.contextCalls.map((call) => call.modelId)).toEqual(['auto/a', 'auto/silent'])
    expect(host.setModelCalls).toEqual([{ sessionId: SESSION_A, modelId: 'auto/silent' }])
  })

  it('falls back to the new model window when the context read fails, without retrying', async () => {
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 1_000_000 },
        { id: 'auto/c', window: 400_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: 'done answer',
        },
      ],
      contextFor: (_sessionId, modelId) => {
        if (modelId === 'auto/b') return Promise.reject(new Error('pi stats failed'))
        if (modelId === 'auto/a') {
          return { tokens: 50_000, contextWindow: 200_000, percent: 25 }
        }
        return { tokens: 20_000, contextWindow: 400_000, percent: 5 }
      },
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(ring().title).toContain('50,000'))

    await pickModel('auto/b')
    await waitFor(() => expect(ring().title).toContain('1M'))
    expect(ring().title).not.toContain('200K')
    expect(ring().title).not.toContain('50,000')
    expect(ring().getAttribute('data-percent')).toBe('0.0')
    // The success toast is still the switch's own; the read failure is a
    // fallback to the model window, not a second error on top of it.
    expect(screen.getByTestId('chat-toast')).toHaveTextContent('已切换模型')
    fireEvent.mouseEnter(screen.getByTestId('chat-context-wrap'))
    expect(screen.getByTestId('chat-context-card')).toHaveTextContent('1M')
    fireEvent.mouseLeave(screen.getByTestId('chat-context-wrap'))

    await new Promise((resolve) => window.setTimeout(resolve, 250))
    expect(host.contextCalls.map((call) => call.modelId)).toEqual(['auto/a', 'auto/b'])

    // The failed read did not wedge later switches.
    await pickModel('auto/c')
    await waitFor(() => expect(ring().title).toContain('20,000'))
    expect(ring().title).toContain('400K')
    expect(ring().getAttribute('data-percent')).toBe('5.0')
  })

  it('rolls the picker back to the bound model and shows the original error when the save is rejected', async () => {
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 1_000_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: 'done answer',
        },
      ],
      contextByModel: {
        'auto/a': { tokens: 50_000, contextWindow: 200_000, percent: 25 },
      },
      setModelFor: () => Promise.reject(new Error('session has a run in flight')),
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(ring().title).toContain('50,000'))

    await pickModel('auto/b')
    await waitFor(() => expect(screen.getByTestId('chat-toast')).toHaveTextContent('session has a run in flight'))
    expect(screen.getByTestId('chat-model-select')).toHaveAttribute('data-value', 'pi::auto/a')
    // The actual binding never changed: its measured reading stays on screen.
    expect(ring().title).toContain('200K')
    expect(ring().title).toContain('50,000')
    expect(ring().getAttribute('data-percent')).toBe('25.0')
    expect(host.setModelCalls).toEqual([{ sessionId: SESSION_A, modelId: 'auto/b' }])
    expect(host.contextCalls.map((call) => call.modelId)).toEqual(['auto/a'])
  })
})

describe('races around model switches and context reads', () => {
  it('ignores stale statistics from earlier models that arrive late', async () => {
    const pending: { modelId: string; reading: Deferred<ContextUsage | null> }[] = []
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 1_000_000 },
        { id: 'auto/c', window: 400_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: 'done answer',
        },
      ],
      contextFor: (_sessionId, modelId) => {
        const reading = deferred<ContextUsage | null>()
        pending.push({ modelId, reading })
        return reading.promise
      },
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(host.contextCalls).toHaveLength(1))
    const aReading = pending.find((entry) => entry.modelId === 'auto/a')!

    await pickModel('auto/b')
    await waitFor(() => expect(host.contextCalls).toHaveLength(2))
    const bReading = pending.find((entry) => entry.modelId === 'auto/b')!

    await pickModel('auto/c')
    await waitFor(() => expect(host.contextCalls).toHaveLength(3))
    const cReading = pending.find((entry) => entry.modelId === 'auto/c')!

    cReading.reading.resolve({ tokens: 20_000, contextWindow: 400_000, percent: 5 })
    await waitFor(() => expect(ring().title).toContain('20,000'))
    expect(ring().title).toContain('400K')
    expect(ring().getAttribute('data-percent')).toBe('5.0')

    // The older model readings land after the latest one. They belong to
    // models that are no longer bound and must not overwrite the gauge.
    bReading.reading.resolve({ tokens: 50_000, contextWindow: 1_000_000, percent: 5 })
    aReading.reading.resolve({ tokens: 50_000, contextWindow: 200_000, percent: 25 })
    await new Promise((resolve) => window.setTimeout(resolve, 120))
    expect(ring().title).toContain('20,000')
    expect(ring().title).toContain('400K')
    expect(ring().title).not.toContain('1M')
    expect(ring().title).not.toContain('200K')
    expect(ring().getAttribute('data-percent')).toBe('5.0')
    expect(screen.getByTestId('chat-model-select')).toHaveAttribute('data-value', 'pi::auto/c')
  })

  it('keeps rapid A→B→C switches in order so the last pick is what the session saves', async () => {
    const saves: { modelId: string; resolve: () => void }[] = []
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 1_000_000 },
        { id: 'auto/c', window: 400_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: 'done answer',
        },
      ],
      contextByModel: {
        'auto/a': { tokens: 50_000, contextWindow: 200_000, percent: 25 },
        'auto/b': { tokens: 60_000, contextWindow: 1_000_000, percent: 6 },
        'auto/c': { tokens: 30_000, contextWindow: 400_000, percent: 7.5 },
      },
      setModelFor: (_sessionId, modelId, state) =>
        new Promise<void>((resolve) => {
          saves.push({
            modelId,
            resolve: () => {
              state.models.set(SESSION_A, modelId)
              resolve()
            },
          })
        }),
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(ring().title).toContain('50,000'))

    await pickModel('auto/b')
    await waitFor(() => expect(saves).toHaveLength(1))
    await pickModel('auto/c')
    await new Promise((resolve) => window.setTimeout(resolve, 40))
    if (saves.length > 1) {
      // A host/UI that sends both saves at once: answer the second one first,
      // then the first one, which would overwrite the final selection.
      saves[1].resolve()
      await waitFor(() => expect(screen.getByTestId('chat-toast')).toHaveTextContent('已切换模型'))
      saves[0].resolve()
    } else {
      // A serialized switcher: finish B, then send C.
      saves[0].resolve()
      await waitFor(() => expect(saves).toHaveLength(2))
      saves[1].resolve()
    }
    await waitFor(() => expect(screen.getByTestId('chat-model-select')).toHaveAttribute('data-value', 'pi::auto/c'))
    await waitFor(() => expect(ring().title).toContain('30,000'))
    expect(ring().title).toContain('400K')
    expect(ring().getAttribute('data-percent')).toBe('7.5')
    expect([...host.models.values()]).toEqual(['auto/c'])
    expect(saves.map((entry) => entry.modelId)).toEqual(['auto/b', 'auto/c'])
    expect(host.contextCalls[host.contextCalls.length - 1]).toEqual({
      sessionId: SESSION_A,
      modelId: 'auto/c',
    })
  })

  it('does not let a late reading or save from one conversation paint on the conversation opened next', async () => {
    const aReading = deferred<ContextUsage | null>()
    const saves: { modelId: string; resolve: () => void }[] = []
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 400_000 },
        { id: 'auto/c', window: 1_000_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Alpha chat',
          model: 'auto/a',
          question: 'alpha question',
          answer: 'alpha answer',
        },
        {
          id: SESSION_B,
          title: 'Beta chat',
          model: 'auto/b',
          question: 'beta question',
          answer: 'beta answer',
        },
      ],
      contextFor: (sessionId) => {
        if (sessionId === SESSION_B) {
          return { tokens: 10_000, contextWindow: 400_000, percent: 2.5 }
        }
        return aReading.promise
      },
      setModelFor: (sessionId, modelId, state) =>
        new Promise<void>((resolve) => {
          saves.push({
            modelId,
            resolve: () => {
              state.models.set(sessionId, modelId)
              resolve()
            },
          })
        }),
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(screen.getByTestId('chat-thread')).toHaveTextContent('alpha answer'))
    await waitFor(() => expect(host.contextCalls).toHaveLength(1))

    await pickModel('auto/c')
    await waitFor(() => expect(saves).toHaveLength(1))
    // The reader leaves for Beta before Alpha's save (and old reading) answer.
    await userEvent.click(screen.getByRole('button', { name: /Beta chat/ }))
    await waitFor(() => expect(screen.getByTestId('chat-thread')).toHaveTextContent('beta answer'))
    await waitFor(() => expect(ring().title).toContain('10,000'))
    expect(ring().title).toContain('400K')
    expect(ring().getAttribute('data-percent')).toBe('2.5')

    saves[0].resolve()
    aReading.resolve({ tokens: 50_000, contextWindow: 200_000, percent: 25 })
    await new Promise((resolve) => window.setTimeout(resolve, 150))
    // Beta keeps its own window and reading; neither Alpha's late measurement
    // nor its late save result is painted here.
    expect(ring().title).toContain('10,000')
    expect(ring().title).toContain('400K')
    expect(ring().title).not.toContain('200K')
    expect(ring().title).not.toContain('99,000')
    expect(ring().getAttribute('data-percent')).toBe('2.5')
    expect(host.contextCalls.some((call) => call.sessionId === SESSION_A && call.modelId === 'auto/c')).toBe(false)
  })

  it('ignores a late reading and save after the reader starts a new conversation', async () => {
    const aReading = deferred<ContextUsage | null>()
    const saves: { modelId: string; resolve: () => void }[] = []
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/c', window: 1_000_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Alpha chat',
          model: 'auto/a',
          question: 'alpha question',
          answer: 'alpha answer',
        },
      ],
      contextFor: (sessionId, modelId) => {
        if (sessionId === SESSION_A && modelId === 'auto/a') return aReading.promise
        return { tokens: 9_000, contextWindow: 1_000_000, percent: 0.9 }
      },
      setModelFor: (sessionId, modelId, state) =>
        new Promise<void>((resolve) => {
          saves.push({
            modelId,
            resolve: () => {
              state.models.set(sessionId, modelId)
              resolve()
            },
          })
        }),
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(screen.getByTestId('chat-thread')).toHaveTextContent('alpha answer'))
    await waitFor(() => expect(host.contextCalls).toHaveLength(1))

    await pickModel('auto/c')
    await waitFor(() => expect(saves).toHaveLength(1))
    await userEvent.click(screen.getByTestId('chat-history-new'))
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    expect(screen.queryByTestId('chat-message-user')).toBeNull()
    await waitFor(() => expect(ring().title).toContain('1M'))
    expect(ring().title).not.toContain('50,000')

    saves[0].resolve()
    aReading.resolve({ tokens: 50_000, contextWindow: 200_000, percent: 25 })
    await new Promise((resolve) => window.setTimeout(resolve, 150))
    expect(ring().title).toContain('1M')
    expect(ring().title).not.toContain('200K')
    expect(ring().title).not.toContain('50,000')
    expect(host.contextCalls).toHaveLength(1)
  })
})

describe('the streaming guard survives model switches', () => {
  it('keeps the running turn on its bound model window and does not probe on stream ticks', async () => {
    const host = installHost({
      models: [
        { id: 'auto/a', window: 200_000, isDefault: true },
        { id: 'auto/b', window: 1_000_000 },
      ],
      agents: defaultAgents(),
      sessions: [
        {
          id: SESSION_A,
          title: 'Live chat',
          model: 'auto/a',
          question: 'keep going',
          answer: '',
          running: true,
        },
      ],
      contextByModel: {
        'auto/a': null,
      },
      latestSeq: 2,
      events: (sessionId, args) => {
        if (sessionId !== SESSION_A) return []
        const after = Number(args.afterSeq ?? 0)
        const rows: SessionEvent[] = [
          {
            sessionId: SESSION_A,
            runId: `${SESSION_A}:r1`,
            seq: 1,
            kind: 'turn_started',
            at: '2026-12-25T00:00:00Z',
            payload: { prompt: 'keep going' },
          },
          {
            sessionId: SESSION_A,
            runId: `${SESSION_A}:r1`,
            seq: 2,
            kind: 'usage',
            at: '2026-12-25T00:00:01Z',
            payload: { usage: { cacheRead: 0, input: 100, output: 20 } },
          },
        ]
        const runId = typeof args.runId === 'string' ? args.runId : ''
        return rows.filter((row) => row.seq > after && (!runId || row.runId === runId))
      },
    })
    renderChat(SESSION_A)
    await waitFor(() => expect(ring().title).toContain('120'))
    expect(ring().title).toContain('200K')
    expect(ring().title).not.toContain('400K')

    await pickModel('auto/b')
    for (let round = 0; round < 4; round += 1) {
      await new Promise((resolve) => window.setTimeout(resolve, 150))
    }
    // The turn still belongs to the model the session was bound to; the new
    // picker pick is not bound while a turn runs and its window must not be
    // lent to the last usage report.
    expect(screen.getByTestId('chat-model-select')).toHaveAttribute('data-value', 'pi::auto/b')
    expect(ring().title).toContain('120')
    expect(ring().title).toContain('200K')
    expect(ring().title).not.toContain('1M')
    expect(host.setModelCalls).toEqual([])
    expect(host.contextCalls).toHaveLength(1)
    fireEvent.mouseEnter(screen.getByTestId('chat-context-wrap'))
    expect(screen.getByTestId('chat-context-live')).toHaveTextContent('生成中')
  })
})
