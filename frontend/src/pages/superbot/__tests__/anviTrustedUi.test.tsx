import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { PREF_SUPERBOT_TASK_DEBUG, writeBoolPreference } from '../../../preferences/flags'
import { emptySuperbotContext, type SuperbotCommand, type SuperbotSnapshot } from '../client'

const NOW = 1_700_000_000_000

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function baseSnapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    proactiveAutoReply: false,
    idleMinutes: 60,
    busy: false,
    messages: [
      { id: 'msg-1', role: 'user', text: '打开页面看看', at: NOW + 1000 },
      { id: 'msg-2', role: 'assistant', text: '好的，我先观察页面。', at: NOW + 5000 },
    ],
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    goals: [],
    context: emptySuperbotContext(),
    capabilities: { actions: [], capabilities: [] },
    ...overrides,
  }
}

function anviWorkspace(overrides: Record<string, unknown> = {}) {
  return {
    id: 'workspace-default',
    title: 'Anvi',
    status: 'active',
    memoryFile: 'memory.md',
    updatedAt: NOW + 2000,
    plan: {
      id: 'plan-1',
      goal: 'Observe the login page and finish the task',
      status: 'active',
      steps: [
        { id: 'step-1', title: 'Observe login page', status: 'done', note: 'page reported' },
        { id: 'step-2', title: 'Finish login flow', status: 'doing', note: '' },
      ],
      createdAt: NOW,
      updatedAt: NOW + 2000,
    },
    planProgress: { total: 2, done: 1, doing: 1, todo: 0, blocked: 0, skipped: 0, percent: 50 },
    skills: [
      { path: 'skills/review/SKILL.md', name: 'Review Helper', description: 'Reviews safely.' },
    ],
    ...overrides,
  }
}

function anviSnapshot(overrides: Record<string, unknown> = {}) {
  return {
    generatedAt: NOW + 3000,
    initialized: true,
    workspaceError: null,
    latestEventSeq: 4,
    latestAuditSeq: 2,
    events: [],
    audit: [],
    auditSkipped: 0,
    browser: {
      sessionId: 'default',
      tabId: 'tab-7',
      profile: 'anvi-owned',
      url: 'https://example.test/login',
      title: 'Sign in',
      state: 'active',
      activationStatus: 'waiting_user',
      authState: 'login_detected',
      updatedAt: NOW + 2500,
    },
    workspace: anviWorkspace(),
    tasks: [
      {
        id: 'task-1',
        status: 'running',
        title: 'Observe login page',
        detail: '',
        agent: 'browser-operator',
        updatedAt: NOW + 2500,
      },
    ],
    files: [
      { path: 'notes/plan.md', bytes: 17, updatedAt: NOW + 1000 },
      { path: 'memory.md', bytes: 12, updatedAt: NOW + 1000 },
    ],
    supervisorActions: [],
    subagents: [],
    truncated: false,
    hasMore: false,
    ...overrides,
  }
}

function subagent(overrides: Record<string, unknown> = {}) {
  return {
    agentId: 'anvi-agent-1',
    role: 'researcher',
    nativeRole: 'scout',
    goalSummary: '调研竞品定价',
    state: 'running',
    runId: 'run-live',
    createdAt: NOW,
    updatedAt: NOW + 150,
    resultSummary: null,
    error: null,
    nativeState: 'running',
    model: 'fixture/deterministic-1',
    progress: {
      toolCount: 5,
      turnCount: 3,
      currentTool: 'grep',
      activityState: 'working',
      recentTools: ['read', 'grep'],
      observedAt: NOW + 160,
    },
    nativeObserved: true,
    ...overrides,
  }
}

function subagentStatusEvent(
  seq: number,
  agentId: string,
  status: string,
  overrides: Record<string, unknown> = {},
) {
  return {
    seq,
    kind: 'task_status',
    agent: 'host',
    at: NOW + seq * 10,
    taskId: null,
    sessionId: null,
    summary: 'anvi_agent',
    payload: {
      kind: 'anvi_agent',
      agentId,
      status,
      state: status,
      goalSummary: '调研竞品定价',
      updatedAt: NOW + seq * 10,
      ...overrides,
    },
    untrusted: false,
    redacted: true,
  }
}

function collaborationEvents(): Array<Record<string, any>> {
  return [
    {
      seq: 1,
      kind: 'browser_page_report',
      agent: 'browser-operator',
      at: NOW + 1500,
      taskId: 'task-1',
      sessionId: 'default',
      summary: 'login form text',
      payload: {
        kind: 'page_report',
        payload: {
          url: 'https://example.test/login',
          title: 'Sign in',
          textSummary: 'login form text',
          untrusted: true,
        },
      },
      untrusted: true,
      redacted: true,
    },
    {
      seq: 2,
      kind: 'browser_auth_required',
      agent: 'browser-operator',
      at: NOW + 2000,
      taskId: 'task-1',
      sessionId: 'default',
      summary: 'example.test',
      payload: {
        kind: 'auth_required',
        payload: {
          requestId: 'req-1',
          origin: 'https://example.test',
          displaySite: 'example.test',
          reason: 'credentials_missing',
          fields: [
            { key: 'account', label: 'Account', required: true, secret: false },
            { key: 'identifier', label: 'Password', required: true, secret: true },
          ],
        },
      },
      untrusted: false,
      redacted: true,
    },
    {
      seq: 3,
      kind: 'browser_question',
      agent: 'browser-operator',
      at: NOW + 3000,
      taskId: null,
      sessionId: null,
      summary: 'Choose an account?',
      payload: { payload: { question: 'Choose an account?', choices: ['Work', 'Personal'] } },
      untrusted: false,
      redacted: true,
    },
    {
      seq: 4,
      kind: 'browser_done',
      agent: 'browser-operator',
      at: NOW + 6000,
      taskId: null,
      sessionId: null,
      summary: 'Logged in and finished.',
      payload: { payload: { summary: 'Logged in and finished.' } },
      untrusted: false,
      redacted: true,
    },
  ]
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  anvi?: unknown
  anviPending?: boolean
  anviFail?: (call: number, args?: Record<string, unknown>) => string | null
  anviCommand?: (request: Record<string, unknown>) => unknown
  anviCommandFail?: (request: Record<string, unknown>) => string | null
  commandFail?: (request: SuperbotCommand) => string | null
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? baseSnapshot())
  const anviState = {
    value: options.anvi === undefined ? (anviSnapshot() as unknown) : options.anvi,
  }
  const pendingSnapshots: Array<(value: unknown) => void> = []
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, Map<number, (event: unknown) => void>>()
  let callbackSeq = 0
  let snapshotCalls = 0

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (command === 'plugin:event|listen') {
      const id = Number(args?.handler)
      const event = String(args?.event ?? '')
      const callback = callbacks.get(id)
      if (callback) {
        const set = listeners.get(event) ?? new Map<number, (event: unknown) => void>()
        set.set(id, callback)
        listeners.set(event, set)
      }
      return null
    }
    if (command === 'plugin:event|unlisten') {
      const event = String(args?.event ?? '')
      const id = Number(args?.eventId ?? args?.handler ?? 0)
      const set = listeners.get(event)
      if (set) {
        if (id > 0) set.delete(id)
        if (set.size === 0) listeners.delete(event)
      }
      return null
    }
    if (command === 'superbot_snapshot') {
      snapshotCalls += 1
      return clone(current)
    }
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      const failure = options.commandFail?.(request)
      if (failure) throw new Error(failure)
      return clone(current)
    }
    if (command === 'anvi_ui_snapshot') {
      if (options.anviFail) {
        const failure = options.anviFail(
          calls.filter((entry) => entry.command === 'anvi_ui_snapshot').length,
          args,
        )
        if (failure) throw new Error(failure)
      }
      if (options.anviPending) {
        return new Promise<unknown>((resolve) => {
          pendingSnapshots.push(resolve)
        })
      }
      return clone(anviState.value)
    }
    if (command === 'anvi_ui_command') {
      const request = (args?.request ?? {}) as Record<string, unknown>
      if (options.anviCommandFail) {
        const failure = options.anviCommandFail(request)
        if (failure) throw new Error(failure)
      }
      if (options.anviCommand) return clone(options.anviCommand(request))
      return null
    }
    if (command === 'get_preferences') {
      return { theme: 'light', systemDark: false, resolved: 'light', language: 'zh-CN' }
    }
    if (command === 'session_list') return { sessions: [], total: 0 }
    if (command === 'session_projects') return []
    if (command === 'browser_tabs') return null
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
    get state() {
      return current
    },
    setAnvi(next: unknown) {
      anviState.value = clone(next)
    },
    resolveAnvi(value?: unknown) {
      while (pendingSnapshots.length > 0) {
        const resolve = pendingSnapshots.shift()
        resolve?.(clone(value))
      }
    },
    /** Resolve only the newest pending snapshot (out-of-order answer). */
    resolveLastAnvi(value: unknown) {
      const resolve = pendingSnapshots.pop()
      resolve?.(clone(value))
    },
    /** Resolve only the next (oldest) pending snapshot. */
    resolveNextAnvi(value: unknown) {
      const resolve = pendingSnapshots.shift()
      resolve?.(clone(value))
    },
    anviCalls: () =>
      calls
        .filter((entry) => entry.command === 'anvi_ui_snapshot')
        .map((entry) => (entry.args?.request ?? {}) as Record<string, unknown>),
    anviCommandCalls: () =>
      calls
        .filter((entry) => entry.command === 'anvi_ui_command')
        .map((entry) => (entry.args?.request ?? {}) as Record<string, unknown>),
    commandCalls: () =>
      calls
        .filter((entry) => entry.command === 'superbot_command')
        .map((entry) => (entry.args?.request ?? {}) as SuperbotCommand),
    snapshotCallCount: () => snapshotCalls,
    triggerEvent(event: string, payload: unknown = {}) {
      const set = listeners.get(event)
      if (!set || set.size === 0) throw new Error(`no listener for ${event}`)
      set.forEach((callback) => callback({ event, id: 0, payload }))
    },
    listenerCount: (event: string) => listeners.get(event)?.size ?? 0,
  }
}

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

async function openSidebar() {
  const toggle = await screen.findByTestId('superbot-sidebar-toggle')
  fireEvent.click(toggle)
  return screen.findByTestId('superbot-sidebar')
}

async function openTab(testId: string) {
  await openSidebar()
  const user = userEvent.setup()
  await user.click(screen.getByTestId(`superbot-side-tab-${testId}`))
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('collaboration timeline cards', () => {
  it('keeps collaboration/process cards out of the main timeline by default while the Activity panel keeps them', async () => {
    const events = collaborationEvents()
    events.push(
      {
        seq: 5,
        kind: 'browser_blocked',
        agent: 'browser-operator',
        at: NOW + 3500,
        taskId: 'task-1',
        sessionId: 'default',
        summary: 'login blocked',
        payload: { payload: { reason: 'credentials_missing' } },
        untrusted: false,
        redacted: true,
      },
      {
        seq: 6,
        kind: 'task_status',
        agent: 'anvi-supervisor',
        at: NOW + 3600,
        taskId: 'task-1',
        sessionId: 'default',
        summary: 'task running',
        payload: { payload: { status: 'running' } },
        untrusted: false,
        redacted: true,
      },
      {
        seq: 7,
        kind: 'workspace_change',
        agent: 'anvi-supervisor',
        at: NOW + 3700,
        taskId: null,
        sessionId: null,
        summary: 'workspace updated',
        payload: { payload: { path: 'notes/plan.md' } },
        untrusted: false,
        redacted: true,
      },
      {
        seq: 8,
        kind: 'audit',
        agent: 'browser-operator',
        at: NOW + 3800,
        taskId: 'task-1',
        sessionId: 'default',
        summary: 'browser.act',
        payload: { payload: { tool: 'browser.act' } },
        untrusted: false,
        redacted: true,
      },
      {
        seq: 9,
        kind: 'tool_call',
        agent: 'browser-operator',
        at: NOW + 3900,
        taskId: 'task-1',
        sessionId: 'default',
        summary: 'search tool',
        payload: { payload: { tool: 'search' } },
        untrusted: false,
        redacted: true,
      },
      {
        seq: 10,
        kind: 'tool_result',
        agent: 'browser-operator',
        at: NOW + 4000,
        taskId: 'task-1',
        sessionId: 'default',
        summary: 'search done',
        payload: { payload: { ok: true } },
        untrusted: false,
        redacted: true,
      },
    )
    installHost({
      snapshot: baseSnapshot({
        approvals: [
          {
            id: 'ap-live',
            title: '确认动作',
            preview: '确认执行',
            expiresAt: NOW + 300_000,
            anchorMessageId: 'msg-2',
            createdAt: NOW + 2500,
          },
        ],
      }),
      anvi: anviSnapshot({ events, latestEventSeq: 10 }),
    })
    const { container } = renderAt()
    await screen.findByTestId('superbot-message-msg-1')
    expect(screen.getByTestId('superbot-message-msg-2')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-approval-ap-live')).toBeInTheDocument()
    expect(window.localStorage.getItem(PREF_SUPERBOT_TASK_DEBUG)).toBeNull()

    for (const seq of [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]) {
      expect(screen.queryByTestId(`superbot-collab-event-${seq}`)).toBeNull()
    }
    expect(container.querySelector('[data-role="collab"]')).toBeNull()

    // Switching the preference on the Settings page reaches the mounted Anvi
    // timeline through the preference event.
    act(() => {
      writeBoolPreference(PREF_SUPERBOT_TASK_DEBUG, true)
    })
    expect(await screen.findByTestId('superbot-collab-event-1')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-collab-event-5')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-collab-event-10')).toBeInTheDocument()

    act(() => {
      writeBoolPreference(PREF_SUPERBOT_TASK_DEBUG, false)
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-collab-event-1')).toBeNull())
    expect(screen.getByTestId('superbot-approval-ap-live')).toBeInTheDocument()

    // The right-hand Activity panel still lists every persisted event.
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-events')
    for (const seq of [1, 5, 6, 7, 8, 9, 10]) {
      expect(screen.getByTestId(`superbot-anvi-event-${seq}`)).toBeInTheDocument()
    }
  })

  it('shows the empty welcome instead of a blank stream when only hidden process events exist', async () => {
    installHost({
      snapshot: baseSnapshot({ messages: [] }),
      anvi: anviSnapshot({ events: collaborationEvents(), latestEventSeq: 4 }),
    })
    renderAt()
    await screen.findByTestId('superbot-timeline-empty')
    expect(screen.queryByTestId('superbot-collab-event-1')).toBeNull()

    act(() => {
      writeBoolPreference(PREF_SUPERBOT_TASK_DEBUG, true)
    })
    expect(await screen.findByTestId('superbot-collab-event-1')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-timeline-empty')).toBeNull()
  })

  it('renders page report, auth negotiation, question and done cards chronologically with safe detail', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const events = collaborationEvents()
    events[1].payload.payload = {
      ...events[1].payload.payload,
      message: '<img src=x onerror=alert(1)> synthetic page text',
    }
    installHost({
      anvi: anviSnapshot({ events, latestEventSeq: 4 }),
    })
    const { container } = renderAt()
    await screen.findByTestId('superbot-messages')
    await waitFor(() => expect(screen.getByTestId('superbot-collab-event-1')).toBeInTheDocument())

    const items = Array.from(
      container.querySelectorAll('[data-timeline-key]'),
    ).map((node) => node.getAttribute('data-timeline-key'))
    expect(items).toEqual([
      'message:msg-1',
      'collab:1',
      'collab:2',
      'collab:3',
      'message:msg-2',
      'collab:4',
    ])

    const pageCard = screen.getByTestId('superbot-collab-event-1')
    expect(pageCard).toHaveTextContent('页面观察')
    expect(pageCard).toHaveTextContent('login form text')
    expect(pageCard).toHaveTextContent('Sign in')
    expect(pageCard).toHaveTextContent('https://example.test/login')
    expect(screen.getByTestId('superbot-collab-untrusted-1')).toHaveTextContent('来自网页（不可信）')
    expect(pageCard).not.toHaveTextContent('browser-operator')

    const authCard = screen.getByTestId('superbot-collab-event-2')
    expect(authCard).toHaveTextContent('example.test')
    expect(authCard).toHaveTextContent('等待首次提供登录凭证')
    expect(authCard).toHaveTextContent('synthetic page text')
    expect(container.querySelector('img')).toBeNull()
    expect(authCard.querySelector('[data-testid="superbot-collab-untrusted-2"]')).toBeNull()

    const questionCard = screen.getByTestId('superbot-collab-event-3')
    expect(questionCard).toHaveTextContent('Choose an account?')
    expect(questionCard).toHaveTextContent('Work, Personal')

    const doneCard = screen.getByTestId('superbot-collab-event-4')
    expect(doneCard).toHaveTextContent('Logged in and finished.')
  })

  it('ignores chat and unknown kinds and bounds the inline cards to the newest 50', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const raw: Array<Record<string, any>> = Array.from({ length: 60 }, (_, index) => ({
      seq: index + 1,
      kind: 'browser_page_report',
      agent: 'browser-operator',
      at: NOW + 100 + index * 10,
      taskId: null,
      sessionId: null,
      summary: `page ${index + 1}`,
      payload: { payload: { textSummary: `page ${index + 1}` } },
      untrusted: false,
      redacted: true,
    }))
    raw.push(
      {
        ...raw[0],
        seq: 61,
        kind: 'chat_note',
        payload: { summary: 'mystery chat note' },
        summary: 'mystery chat note',
      },
      {
        ...raw[0],
        seq: 62,
        kind: 'user_message',
        payload: { summary: 'duplicate user text' },
        summary: 'duplicate user text',
      },
    )
    installHost({ anvi: anviSnapshot({ events: raw, latestEventSeq: 62 }) })
    renderAt()
    await screen.findByTestId('superbot-messages')
    await waitFor(() => expect(screen.getByTestId('superbot-collab-event-11')).toBeInTheDocument())
    expect(screen.queryByTestId('superbot-collab-event-10')).toBeNull()
    expect(screen.queryByTestId('superbot-collab-event-60')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-collab-event-61')).toBeNull()
    expect(screen.queryByTestId('superbot-collab-event-62')).toBeNull()
    expect(document.body.textContent ?? '').not.toContain('mystery chat note')
    expect(document.body.textContent ?? '').not.toContain('duplicate user text')
  })

  it('filters high-frequency browser_observation progress cards from the chat timeline but keeps them in audit', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const events = collaborationEvents()
    events.push({
      seq: 5,
      kind: 'browser_observation',
      agent: 'browser-operator',
      at: NOW + 4000,
      taskId: 'task-1',
      sessionId: 'default',
      summary: 'browser snapshot ok',
      payload: {
        kind: 'progress',
        payload: {
          detail: 'browser snapshot ok',
          url: 'https://example.test/page',
          title: 'Example page',
        },
      },
      untrusted: false,
      redacted: true,
    })
    installHost({ anvi: anviSnapshot({ events, latestEventSeq: 5 }) })
    renderAt()
    await screen.findByTestId('superbot-messages')
    await waitFor(() => expect(screen.getByTestId('superbot-collab-event-1')).toBeInTheDocument())
    // The meaningful page report stays inline; the progress mirror is filtered.
    expect(screen.getByTestId('superbot-collab-event-1')).toHaveTextContent('页面观察')
    expect(screen.queryByTestId('superbot-collab-event-5')).toBeNull()
    expect(document.body.textContent ?? '').not.toContain('browser snapshot ok')
    // The audit tab still lists the persisted progress event.
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-events')
    expect(screen.getByTestId('superbot-anvi-event-5')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-anvi-event-5')).toHaveTextContent('页面变化')
  })

  it('stays unchanged when an older host has no Anvi snapshot bridge', async () => {
    installHost({ anvi: null })
    const { container } = renderAt()
    await screen.findByTestId('superbot-messages')
    expect(container.querySelector('[data-role="collab"]')).toBeNull()
    expect(screen.getByTestId('superbot-message-msg-1')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-message-msg-2')).toBeInTheDocument()
  })
})

describe('workspace panel', () => {
  it('shows loading, not-initialized and error-with-retry states without crashing', async () => {
    const host = installHost({ anviPending: true })
    renderAt()
    await openTab('workspace')
    expect(screen.getByTestId('superbot-anvi-loading')).toHaveTextContent('正在读取')
    await act(async () => {
      host.resolveAnvi(anviSnapshot({ initialized: false, workspace: null, browser: null, files: [], tasks: [] }))
    })
    expect(screen.getByTestId('superbot-anvi-workspace-empty')).toHaveTextContent('还没有初始化')
    expect(screen.queryByTestId('superbot-anvi-browser')).toBeNull()

    cleanup()
    installHost({
      anvi: anviSnapshot(),
      anviFail: (call) => (call <= 2 ? 'workspace read failed' : null),
    })
    renderAt()
    await openTab('workspace')
    expect(await screen.findByTestId('superbot-anvi-error')).toHaveTextContent('workspace read failed')
    await userEvent.setup().click(screen.getByTestId('superbot-anvi-retry'))
    expect(await screen.findByTestId('superbot-anvi-workspace-head')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-anvi-error')).toBeNull()
  })

  it('renders workspace head, plan progress, steps, files, skills and read-only browser state', async () => {
    installHost({
      snapshot: baseSnapshot({ enabled: true }),
      anvi: anviSnapshot(),
    })
    renderAt()
    await openTab('workspace')
    await screen.findByTestId('superbot-anvi-workspace-head')
    expect(screen.getByTestId('superbot-anvi-workspace-head')).toHaveTextContent('Anvi')
    expect(screen.getByTestId('superbot-anvi-workspace-head')).toHaveTextContent('workspace-default')
    expect(screen.getByTestId('superbot-anvi-workspace-status')).toHaveTextContent('使用中')
    expect(screen.getByTestId('superbot-anvi-plan-goal')).toHaveTextContent(
      'Observe the login page and finish the task',
    )
    expect(screen.getByTestId('superbot-anvi-plan-progress')).toHaveTextContent('已完成 1/2（50%）')
    expect(screen.getByTestId('superbot-anvi-plan-bar')).toHaveAttribute('aria-valuenow', '50')
    expect(screen.getByTestId('superbot-anvi-plan-step-step-1')).toHaveTextContent('Observe login page')
    expect(screen.getByTestId('superbot-anvi-plan-step-step-1')).toHaveTextContent('已完成')
    expect(screen.getByTestId('superbot-anvi-plan-step-step-1')).toHaveTextContent('page reported')
    expect(screen.getByTestId('superbot-anvi-plan-step-step-2')).toHaveTextContent('进行中')
    expect(screen.getByTestId('superbot-anvi-files-count')).toHaveTextContent('共 2 个文件')
    expect(screen.getByTestId('superbot-anvi-file-0')).toHaveTextContent('notes/plan.md')
    expect(screen.getByTestId('superbot-anvi-file-1')).toHaveTextContent('memory.md')
    expect(screen.getByTestId('superbot-anvi-skills')).toHaveTextContent('Review Helper')
    expect(screen.getByTestId('superbot-anvi-skills')).toHaveTextContent('Reviews safely.')
    expect(screen.getByTestId('superbot-anvi-browser-session')).toHaveTextContent('default')
    expect(screen.getByTestId('superbot-anvi-browser-tab')).toHaveTextContent('tab-7')
    expect(screen.getByTestId('superbot-anvi-browser-url')).toHaveTextContent(
      'https://example.test/login',
    )
    expect(screen.getByTestId('superbot-anvi-browser-activation')).toHaveTextContent('等待你')
    expect(screen.getByTestId('superbot-anvi-browser-auth')).toHaveTextContent('检测到登录页')
    expect(screen.getByTestId('superbot-anvi-browser-state')).toHaveTextContent('正常')
  })

  it('shows empty plan and truncated hints and read-only browser absence', async () => {
    installHost({
      anvi: anviSnapshot({
        workspace: anviWorkspace({
          plan: { id: 'plan-1', goal: '', status: 'active', steps: [], createdAt: 0, updatedAt: 0 },
          planProgress: { total: 0, done: 0, doing: 0, todo: 0, blocked: 0, skipped: 0, percent: 0 },
          skills: [],
        }),
        browser: null,
        files: [],
        truncated: true,
      }),
    })
    renderAt()
    await openTab('workspace')
    await screen.findByTestId('superbot-anvi-plan-empty')
    expect(screen.getByTestId('superbot-anvi-plan-empty')).toHaveTextContent('还没有计划步骤')
    expect(screen.getByTestId('superbot-anvi-files-empty')).toHaveTextContent('还没有工作区文件')
    expect(screen.getByTestId('superbot-anvi-browser-none')).toHaveTextContent(
      '还没有 Anvi 浏览器会话',
    )
    expect(screen.getByTestId('superbot-anvi-truncated')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-anvi-skills')).toBeNull()
  })

  it('reads, edits and saves a workspace file and keeps the draft when a save fails', async () => {
    const host = installHost({
      anvi: anviSnapshot(),
      anviCommandFail: (request) =>
        request.action === 'workspace.write' && request.content === 'will fail'
          ? 'anvi ui command: workspace.write: path or request is not allowed'
          : null,
      anviCommand: (request) => {
        if (request.action === 'workspace.read') {
          return {
            ok: true,
            action: 'workspace.read',
            path: request.path,
            content: 'line one\nline two',
            bytes: 17,
            truncated: false,
            limit: 32768,
          }
        }
        if (request.action === 'workspace.write') {
          return {
            ok: true,
            action: 'workspace.write',
            path: request.path,
            bytes: String(request.content).length,
            eventSeq: 5,
            auditId: 'audit-5',
          }
        }
        return null
      },
    })
    const user = userEvent.setup()
    const { container } = renderAt()
    await openTab('workspace')
    await screen.findByTestId('superbot-anvi-file-0')
    await user.click(screen.getByTestId('superbot-anvi-file-0'))
    const editor = (await screen.findByTestId('superbot-anvi-editor')) as HTMLTextAreaElement
    expect(editor.value).toBe('line one\nline two')
    expect(container.querySelector('[data-testid="superbot-anvi-editor-truncated"]')).toBeNull()
    expect(screen.getByTestId('superbot-anvi-save')).toBeDisabled()

    await user.clear(editor)
    await user.type(editor, 'updated plan text')
    expect(screen.getByTestId('superbot-anvi-save')).toBeEnabled()
    const beforeRefresh = host.anviCalls().length
    await user.click(screen.getByTestId('superbot-anvi-save'))
    await screen.findByTestId('superbot-anvi-editor-saved')
    expect(screen.getByTestId('superbot-anvi-editor-saved')).toHaveTextContent('notes/plan.md')
    expect(host.anviCommandCalls()).toContainEqual({
      action: 'workspace.write',
      path: 'notes/plan.md',
      content: 'updated plan text',
    })
    await waitFor(() => expect(host.anviCalls().length).toBeGreaterThan(beforeRefresh))

    // A failing save keeps the edited draft and surfaces the static host error.
    await user.clear(editor)
    await user.type(editor, 'will fail')
    await user.click(screen.getByTestId('superbot-anvi-save'))
    expect(await screen.findByTestId('superbot-anvi-editor-error')).toHaveTextContent(
      'path or request is not allowed',
    )
    expect(editor.value).toBe('will fail')
    expect(screen.queryByTestId('superbot-anvi-editor-saved')).toBeNull()
  })

  it('blocks saving a truncated preview and surfaces read failures', async () => {
    installHost({
      anvi: anviSnapshot(),
      anviCommand: (request) => {
        if (request.action === 'workspace.read') {
          if (request.path === 'memory.md') {
            throw new Error('anvi ui command: workspace.read: workspace operation failed')
          }
          return {
            ok: true,
            action: 'workspace.read',
            path: request.path,
            content: 'x'.repeat(20),
            bytes: 40000,
            truncated: true,
            limit: 32768,
          }
        }
        return null
      },
    })
    const user = userEvent.setup()
    renderAt()
    await openTab('workspace')
    await screen.findByTestId('superbot-anvi-file-0')
    await user.click(screen.getByTestId('superbot-anvi-file-0'))
    await screen.findByTestId('superbot-anvi-editor-truncated')
    expect(screen.getByTestId('superbot-anvi-editor')).toBeDisabled()
    expect(screen.getByTestId('superbot-anvi-save')).toBeDisabled()

    await user.click(screen.getByTestId('superbot-anvi-editor-close'))
    await user.click(screen.getByTestId('superbot-anvi-file-1'))
    await screen.findByTestId('superbot-anvi-editor-error')
    expect(screen.getByTestId('superbot-anvi-editor-error')).toHaveTextContent('workspace operation failed')
    expect(screen.queryByTestId('superbot-anvi-editor')).toBeNull()
  })

  it('opens the existing browser pane from the browser section without touching active_tab', async () => {
    const host = installHost({ anvi: anviSnapshot() })
    renderAt()
    await openTab('workspace')
    await screen.findByTestId('superbot-anvi-browser-open')
    const user = userEvent.setup()
    await user.click(screen.getByTestId('superbot-anvi-browser-open'))
    expect(await screen.findByTestId('superbot-browser-pane')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    expect(host.calls.some((call) => call.command === 'browser_tab_select')).toBe(false)
    expect(host.calls.some((call) => call.command === 'browser_action')).toBe(false)
  })
})

describe('audit and collaboration panel', () => {
  it('lists events newest first with kind, agent, summary, untrusted flag, actions and audit records', async () => {
    const events = collaborationEvents()
    events.push({
      seq: 5,
      kind: 'task_status',
      agent: 'host',
      at: NOW + 7000,
      taskId: 'task-1',
      sessionId: 'default',
      summary: 'task running',
      payload: { summary: 'task running' },
      untrusted: false,
      redacted: true,
    })
    const host = installHost({
      anvi: anviSnapshot({
        events,
        latestEventSeq: 5,
        audit: [
          {
            seq: 1,
            id: 'audit-1',
            at: NOW + 1000,
            agent: 'anvi',
            taskId: 'task-1',
            tool: 'workspace.read',
            risk: 'read',
            decision: 'allow',
            grantId: null,
            argsSummary: 'path=notes/plan.md',
            resultSummary: 'read ok',
            untrustedContext: false,
          },
          {
            seq: 2,
            id: 'audit-2',
            at: NOW + 2000,
            agent: 'host',
            taskId: null,
            tool: 'browser.act',
            risk: 'write',
            decision: 'require_approval',
            grantId: 'grant-7',
            argsSummary: 'action=click ref=r2',
            resultSummary: 'awaiting approval',
            untrustedContext: true,
          },
        ],
        latestAuditSeq: 2,
        auditSkipped: 3,
        supervisorActions: [
          { seq: 2, kind: 'ask_user_for_credentials', summary: 'example.test' },
        ],
        truncated: true,
        hasMore: true,
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-events')

    const rows = within(screen.getByTestId('superbot-anvi-events'))
      .getAllByRole('listitem')
      .map((row) => row.getAttribute('data-testid'))
    expect(rows).toEqual([
      'superbot-anvi-event-5',
      'superbot-anvi-event-4',
      'superbot-anvi-event-3',
      'superbot-anvi-event-2',
      'superbot-anvi-event-1',
    ])
    expect(screen.getByTestId('superbot-anvi-event-1')).toHaveTextContent('页面观察')
    expect(screen.getByTestId('superbot-anvi-event-1')).toHaveTextContent('browser-operator')
    expect(screen.getByTestId('superbot-anvi-event-1')).toHaveTextContent('login form text')
    expect(screen.getByTestId('superbot-anvi-event-1')).toHaveTextContent('来自网页（不可信）')
    expect(screen.getByTestId('superbot-anvi-event-2')).toHaveTextContent('等待首次提供登录凭证')
    expect(screen.getByTestId('superbot-anvi-event-3')).toHaveTextContent('Choose an account?')
    expect(screen.getByTestId('superbot-anvi-event-4')).toHaveTextContent('Logged in and finished.')
    expect(screen.getByTestId('superbot-anvi-event-5')).toHaveTextContent('任务状态')

    expect(screen.getByTestId('superbot-anvi-actions')).toHaveTextContent('请求登录凭证')
    expect(screen.getByTestId('superbot-anvi-actions')).toHaveTextContent('example.test')

    const auditRows = within(screen.getByTestId('superbot-anvi-audit-list'))
      .getAllByRole('listitem')
      .map((row) => row.getAttribute('data-testid'))
    expect(auditRows).toEqual(['superbot-anvi-audit-2', 'superbot-anvi-audit-1'])
    expect(screen.getByTestId('superbot-anvi-audit-1')).toHaveTextContent('workspace.read')
    expect(screen.getByTestId('superbot-anvi-audit-1')).toHaveTextContent('只读')
    expect(screen.getByTestId('superbot-anvi-audit-1')).toHaveTextContent('允许')
    expect(screen.getByTestId('superbot-anvi-audit-1')).toHaveTextContent('path=notes/plan.md')
    expect(screen.getByTestId('superbot-anvi-audit-2')).toHaveTextContent('browser.act')
    expect(screen.getByTestId('superbot-anvi-audit-2')).toHaveTextContent('写入')
    expect(screen.getByTestId('superbot-anvi-audit-2')).toHaveTextContent('需要审批')
    expect(screen.getByTestId('superbot-anvi-audit-grant-2')).toHaveTextContent('授权 grant-7')
    expect(screen.getByTestId('superbot-anvi-audit-2')).toHaveTextContent('awaiting approval')
    expect(screen.getByTestId('superbot-anvi-audit-2')).toHaveTextContent('来自网页（不可信）')
    expect(screen.getByTestId('superbot-anvi-audit-skipped')).toHaveTextContent('已跳过 3 行')
    expect(screen.getByTestId('superbot-anvi-truncated')).toBeInTheDocument()

    const before = host.anviCalls().length
    await user.click(screen.getByTestId('superbot-anvi-refresh'))
    await waitFor(() => expect(host.anviCalls().length).toBeGreaterThan(before))
  })

  it('shows empty states, skips empty actions and bounds the panel lists', async () => {
    const events = Array.from({ length: 60 }, (_, index) => ({
      seq: index + 1,
      kind: 'plan_updated',
      agent: 'host',
      at: NOW + index,
      taskId: null,
      sessionId: null,
      summary: `plan step ${index + 1}`,
      payload: { summary: `plan step ${index + 1}` },
      untrusted: false,
      redacted: true,
    }))
    const audit = Array.from({ length: 55 }, (_, index) => ({
      seq: index + 1,
      id: `audit-${index + 1}`,
      at: NOW + index,
      agent: 'host',
      taskId: null,
      tool: 'browser.act',
      risk: 'read',
      decision: 'allow',
      grantId: null,
      argsSummary: `args ${index + 1}`,
      resultSummary: 'ok',
      untrustedContext: false,
    }))
    installHost({
      anvi: anviSnapshot({
        events,
        latestEventSeq: 60,
        audit,
        latestAuditSeq: 55,
        supervisorActions: [],
      }),
    })
    renderAt()
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-events')
    expect(screen.getByTestId('superbot-anvi-events-more')).toHaveTextContent('还有 10 条')
    expect(
      within(screen.getByTestId('superbot-anvi-events')).getAllByRole('listitem'),
    ).toHaveLength(50)
    expect(screen.getByTestId('superbot-anvi-audit-more')).toHaveTextContent('还有 5 条')
    expect(
      within(screen.getByTestId('superbot-anvi-audit-list')).getAllByRole('listitem'),
    ).toHaveLength(50)
    expect(screen.queryByTestId('superbot-anvi-actions')).toBeNull()
    expect(screen.queryByTestId('superbot-anvi-audit-skipped')).toBeNull()
  })

  it('shows event/audit empty states for a fresh workspace', async () => {
    installHost({ anvi: anviSnapshot({ events: [], audit: [], supervisorActions: [] }) })
    renderAt()
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-events-empty')
    expect(screen.getByTestId('superbot-anvi-events-empty')).toHaveTextContent('还没有协作事件')
    expect(screen.getByTestId('superbot-anvi-audit-empty')).toHaveTextContent('还没有审计记录')
  })

  it('reuses superbot_command for continue/stop and the existing approvals tab', async () => {
    const host = installHost({ anvi: anviSnapshot({ events: [], audit: [] }) })
    const user = userEvent.setup()
    renderAt()
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-continue')
    const actions = () => host.commandCalls().filter((command) => command.type !== 'visible')
    await user.click(screen.getByTestId('superbot-anvi-continue'))
    await waitFor(() => expect(actions()).toHaveLength(1))
    expect(actions()[0]).toEqual({
      type: 'send',
      text: '请继续处理当前任务；如果需要，重新规划后继续。',
    })
    await user.click(screen.getByTestId('superbot-anvi-stop'))
    await waitFor(() => expect(actions()).toHaveLength(2))
    expect(actions()[1]).toEqual({ type: 'stop' })

    await user.click(screen.getByTestId('superbot-anvi-open-approvals'))
    expect(await screen.findByTestId('superbot-side-approvals')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-side-tab-approvals')).toHaveAttribute('aria-selected', 'true')
  })

  it('disables continue/stop when Anvi is disabled and shows command failures', async () => {
    installHost({
      snapshot: baseSnapshot({ enabled: false }),
      anvi: anviSnapshot({ events: [], audit: [] }),
    })
    renderAt()
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-continue')
    expect(screen.getByTestId('superbot-anvi-continue')).toBeDisabled()
    expect(screen.getByTestId('superbot-anvi-stop')).toBeDisabled()

    cleanup()
    installHost({
      anvi: anviSnapshot({ events: [], audit: [] }),
      commandFail: () => 'superbot: send rejected',
    })
    renderAt()
    await openTab('audit')
    await screen.findByTestId('superbot-anvi-continue')
    await userEvent.setup().click(screen.getByTestId('superbot-anvi-continue'))
    expect(await screen.findByTestId('superbot-anvi-action-error')).toHaveTextContent(
      'superbot: send rejected',
    )
  })
})

describe('subagent process view and auto-open', () => {
  it('shows live subagent progress, process rows, result and error without raw ids', async () => {
    const events = [
      subagentStatusEvent(11, 'anvi-agent-1', 'running'),
      subagentStatusEvent(12, 'anvi-agent-2', 'completed', {
        goalSummary: '整理结论',
        resultSummary: '三条结论已整理',
      }),
      {
        seq: 13,
        kind: 'agent_message',
        agent: 'host',
        at: NOW + 130,
        taskId: null,
        sessionId: null,
        summary: '子代理结果（agentId=anvi-agent-2）：三条结论已整理',
        payload: {
          agentId: 'anvi-agent-2',
          kind: 'reply',
          summary: '子代理结果（agentId=anvi-agent-2）：三条结论已整理',
        },
        untrusted: false,
        redacted: true,
      },
      subagentStatusEvent(14, 'anvi-agent-3', 'failed', {
        goalSummary: '核对数据',
        error: '子代理失败：超时',
      }),
    ]
    installHost({
      anvi: anviSnapshot({
        events,
        subagents: [
          subagent(),
          subagent({
            agentId: 'anvi-agent-2',
            role: 'worker',
            nativeRole: 'reviewer',
            goalSummary: '整理结论',
            state: 'completed',
            runId: 'run-done',
            updatedAt: NOW + 200,
            resultSummary: '三条结论已整理',
            nativeState: 'completed',
            progress: null,
          }),
          subagent({
            agentId: 'anvi-agent-3',
            role: 'worker',
            nativeRole: 'reviewer',
            goalSummary: '核对数据',
            state: 'failed',
            runId: 'run-fail',
            updatedAt: NOW + 50,
            error: '子代理失败：超时',
            nativeState: null,
            model: null,
            progress: null,
            nativeObserved: false,
          }),
        ],
      }),
    })
    renderAt()
    const sidebar = await screen.findByTestId('superbot-sidebar')
    expect(screen.getByTestId('superbot-side-tab-agents')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveTextContent('1')
    const panel = await within(sidebar).findByTestId('superbot-side-agents')
    expect(within(panel).getByTestId('superbot-agents-count')).toHaveTextContent(
      '1 个运行中 · 共 3 个',
    )

    const list = within(panel).getByTestId('superbot-agents-list')
    expect(Array.from(list.children).map((node) => node.getAttribute('data-testid'))).toEqual([
      'superbot-agent-anvi-agent-1',
      'superbot-agent-anvi-agent-2',
      'superbot-agent-anvi-agent-3',
    ])

    const running = within(panel).getByTestId('superbot-agent-anvi-agent-1')
    expect(running).toHaveAttribute('data-active', 'true')
    expect(running).toHaveAttribute('data-status', 'running')
    expect(within(panel).getByTestId('superbot-agent-status-anvi-agent-1')).toHaveTextContent('运行中')
    expect(running).toHaveTextContent('调研')
    expect(running).toHaveTextContent('原生角色 scout')
    expect(within(panel).getByTestId('superbot-agent-model-anvi-agent-1')).toHaveTextContent(
      'fixture/deterministic-1',
    )
    const progress = within(panel).getByTestId('superbot-agent-progress-anvi-agent-1')
    expect(progress).toHaveTextContent('5 次工具调用 · 3 轮 · 工作中')
    expect(progress).toHaveTextContent('当前工具：grep')
    expect(progress).toHaveTextContent('最近工具：read · grep')
    expect(within(panel).queryByTestId('superbot-agent-waiting-anvi-agent-1')).toBeNull()
    expect(within(panel).getByTestId('superbot-agent-event-anvi-agent-1-11')).toHaveTextContent(
      '运行中',
    )
    expect(within(panel).getByTestId('superbot-agent-event-anvi-agent-1-11')).toHaveTextContent(
      '调研竞品定价',
    )

    const completed = within(panel).getByTestId('superbot-agent-anvi-agent-2')
    expect(completed).toHaveAttribute('data-active', 'false')
    expect(within(panel).getByTestId('superbot-agent-status-anvi-agent-2')).toHaveTextContent('已完成')
    expect(within(panel).getByTestId('superbot-agent-result-anvi-agent-2')).toHaveTextContent(
      '三条结论已整理',
    )
    expect(within(panel).getByTestId('superbot-agent-event-anvi-agent-2-12')).toHaveTextContent(
      '已完成',
    )
    expect(within(panel).getByTestId('superbot-agent-event-anvi-agent-2-12')).toHaveTextContent(
      '三条结论已整理',
    )
    expect(within(panel).queryByTestId('superbot-agent-event-anvi-agent-2-13')).toBeNull()

    expect(within(panel).getByTestId('superbot-agent-status-anvi-agent-3')).toHaveTextContent('失败')
    expect(within(panel).getByTestId('superbot-agent-error-anvi-agent-3')).toHaveTextContent(
      '子代理失败：超时',
    )
    expect(within(panel).getByTestId('superbot-agent-event-anvi-agent-3-14')).toHaveTextContent('失败')
    expect(panel.textContent ?? '').not.toContain('agentId=')
  })

  it('updates an active subagent row to failed with its error live on invalidation', async () => {
    const host = installHost({ anvi: anviSnapshot({ subagents: [subagent()] }) })
    renderAt()
    const sidebar = await screen.findByTestId('superbot-sidebar')
    expect(screen.getByTestId('superbot-side-tab-agents')).toHaveAttribute('aria-selected', 'true')
    const panel = await within(sidebar).findByTestId('superbot-side-agents')
    expect(within(panel).getByTestId('superbot-agent-status-anvi-agent-1')).toHaveTextContent('运行中')
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveTextContent('1')

    host.setAnvi(
      anviSnapshot({
        generatedAt: NOW + 5000,
        subagents: [
          subagent({
            state: 'failed',
            nativeState: 'failed',
            updatedAt: NOW + 4500,
            error: '原生子代理权限不足',
            progress: null,
          }),
        ],
      }),
    )
    const before = host.anviCalls().length
    await act(async () => {
      host.triggerEvent('anvil://anvi-changed', { sessionId: 'default', kind: 'agents' })
    })
    await waitFor(() => expect(host.anviCalls().length).toBeGreaterThan(before))
    await waitFor(() =>
      expect(within(panel).getByTestId('superbot-agent-status-anvi-agent-1')).toHaveTextContent('失败'),
    )
    expect(within(panel).getByTestId('superbot-agent-error-anvi-agent-1')).toHaveTextContent(
      '原生子代理权限不足',
    )
    expect(screen.queryByTestId('superbot-side-tab-agents-count')).toBeNull()
    // The same agent id never re-opens or changes the tab again after a manual move.
    await userEvent.setup().click(screen.getByTestId('superbot-side-tab-goals'))
    host.setAnvi(
      anviSnapshot({
        generatedAt: NOW + 6000,
        subagents: [
          subagent({
            state: 'completed',
            nativeState: 'completed',
            updatedAt: NOW + 5500,
            resultSummary: '三条结论已整理',
            progress: null,
          }),
        ],
      }),
    )
    await act(async () => {
      host.triggerEvent('anvil://anvi-changed', { sessionId: 'default', kind: 'agents' })
    })
    await waitFor(() => expect(host.anviCalls().length).toBeGreaterThan(before + 1))
    expect(screen.getByTestId('superbot-side-tab-goals')).toHaveAttribute('aria-selected', 'true')
  })

  it('auto-opens the agents tab once per new active subagent and never on terminal-only rows', async () => {
    const host = installHost({ anviPending: true })
    renderAt()
    await screen.findByTestId('superbot-page')
    await waitFor(() => expect(host.listenerCount('anvil://anvi-changed')).toBeGreaterThan(0))
    // Initial useAnviUi read + the refresh-triggered read both stay pending.
    await waitFor(() => expect(host.anviCalls().length).toBe(2))
    const refreshAnvi = async (next: unknown) => {
      const before = host.anviCalls().length
      await act(async () => {
        host.triggerEvent('anvil://anvi-changed', {})
      })
      await waitFor(() => expect(host.anviCalls().length).toBe(before + 1))
      await act(async () => {
        host.resolveAnvi(next)
      })
    }

    // Terminal-only history never opens the sidebar.
    await act(async () => {
      host.resolveAnvi(
        anviSnapshot({
          subagents: [
            subagent({
              agentId: 'anvi-agent-0',
              state: 'completed',
              nativeState: 'completed',
              progress: null,
              resultSummary: '旧结果',
            }),
          ],
        }),
      )
    })
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()

    // A new running subagent opens the sidebar on the agents tab with a badge.
    await refreshAnvi(anviSnapshot({ subagents: [subagent()] }))
    await screen.findByTestId('superbot-sidebar')
    expect(screen.getByTestId('superbot-side-tab-agents')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveTextContent('1')

    // A manual tab change is not overridden by further snapshots for the same agent.
    await userEvent.setup().click(screen.getByTestId('superbot-side-tab-goals'))
    expect(screen.getByTestId('superbot-side-tab-goals')).toHaveAttribute('aria-selected', 'true')
    await refreshAnvi(
      anviSnapshot({ generatedAt: NOW + 1000, subagents: [subagent({ updatedAt: NOW + 400 })] }),
    )
    expect(screen.getByTestId('superbot-side-tab-goals')).toHaveAttribute('aria-selected', 'true')
    expect(screen.queryByTestId('superbot-side-agents')).toBeNull()

    // A manual collapse stays collapsed for the same agent id.
    fireEvent.click(screen.getByTestId('superbot-sidebar-toggle'))
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    await refreshAnvi(
      anviSnapshot({ generatedAt: NOW + 2000, subagents: [subagent({ updatedAt: NOW + 500 })] }),
    )
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()

    // A second, newly active subagent opens the sidebar again on the agents tab.
    await refreshAnvi(
      anviSnapshot({
        generatedAt: NOW + 3000,
        subagents: [
          subagent({ updatedAt: NOW + 500 }),
          subagent({ agentId: 'anvi-agent-2', runId: 'run-live-2', goalSummary: '整理结论' }),
        ],
      }),
    )
    await screen.findByTestId('superbot-sidebar')
    expect(screen.getByTestId('superbot-side-tab-agents')).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveTextContent('2')
  })

  it('keeps an open browser pane and shows the agents tab once it closes', async () => {
    const host = installHost({ anviPending: true })
    renderAt()
    await screen.findByTestId('superbot-page')
    await waitFor(() => expect(host.listenerCount('anvil://browser-show')).toBe(1))
    await waitFor(() => expect(host.anviCalls().length).toBe(2))
    await act(async () => {
      host.triggerEvent('anvil://browser-show', {
        url: 'https://example.test/page',
        tabId: 'tab-9',
      })
    })
    await screen.findByTestId('superbot-browser-pane')
    await act(async () => {
      host.resolveAnvi(anviSnapshot({ subagents: [subagent()] }))
    })
    // The auto-open never closes or replaces the browser pane.
    expect(screen.getByTestId('superbot-browser-pane')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    fireEvent.click(screen.getByTestId('superbot-browser-close'))
    const sidebar = await screen.findByTestId('superbot-sidebar')
    expect(screen.getByTestId('superbot-side-tab-agents')).toHaveAttribute('aria-selected', 'true')
    expect(within(sidebar).getByTestId('superbot-side-agents')).toBeInTheDocument()
  })
})

describe('sidebar tabs, refresh lifecycle and privacy', () => {
  it('exposes workspace/audit as accessible tabs and moves to them with arrow keys', async () => {
    installHost({ anvi: anviSnapshot() })
    renderAt()
    const sidebar = await openSidebar()
    const memoryTab = screen.getByTestId('superbot-side-tab-memory')
    expect(memoryTab).toHaveAttribute('role', 'tab')
    expect(memoryTab).toHaveAttribute('aria-controls', 'sb-side-panel-memory')
    const user = userEvent.setup()
    memoryTab.focus()
    await user.keyboard('{ArrowRight}')
    const workspaceTab = screen.getByTestId('superbot-side-tab-workspace')
    expect(workspaceTab).toHaveAttribute('aria-selected', 'true')
    expect(workspaceTab).toHaveFocus()
    expect(await screen.findByTestId('superbot-side-workspace')).toBeInTheDocument()
    const panel = sidebar.querySelector('[role="tabpanel"]')
    expect(panel).toHaveAttribute('aria-labelledby', 'sb-side-tab-workspace')
    await user.keyboard('{ArrowRight}')
    const agentsTab = screen.getByTestId('superbot-side-tab-agents')
    expect(agentsTab).toHaveAttribute('aria-selected', 'true')
    expect(agentsTab).toHaveFocus()
    expect(await screen.findByTestId('superbot-side-agents')).toBeInTheDocument()
    await user.keyboard('{ArrowRight}')
    expect(screen.getByTestId('superbot-side-tab-audit')).toHaveAttribute('aria-selected', 'true')
    expect(await screen.findByTestId('superbot-side-audit')).toBeInTheDocument()
  })

  it('refreshes on anvil://anvi-changed and superbot-changed, ignores stale answers and cleans up listeners', async () => {
    const host = installHost({ anviPending: true })
    const { unmount } = renderAt()
    await screen.findByTestId('superbot-page')
    await waitFor(() => expect(host.anviCalls().length).toBeGreaterThan(0))
    await act(async () => {
      host.resolveAnvi(anviSnapshot({ workspace: anviWorkspace({ title: 'First' }) }))
    })
    await openSidebar()
    await userEvent.setup().click(screen.getByTestId('superbot-side-tab-workspace'))
    expect(await screen.findByTestId('superbot-anvi-workspace-head')).toHaveTextContent('First')

    // Two refreshes in flight: the newer answer wins even if the older arrives last.
    const before = host.anviCalls().length
    await act(async () => {
      host.triggerEvent('anvil://anvi-changed', { sessionId: 'default', kind: 'progress' })
      host.triggerEvent('anvil://anvi-changed', { sessionId: 'default', kind: 'progress' })
    })
    await waitFor(() => expect(host.anviCalls().length).toBe(before + 2))
    await act(async () => {
      host.resolveLastAnvi(anviSnapshot({ workspace: anviWorkspace({ title: 'Newest' }) }))
    })
    await waitFor(() =>
      expect(screen.getByTestId('superbot-anvi-workspace-head')).toHaveTextContent('Newest'),
    )
    await act(async () => {
      host.resolveNextAnvi(anviSnapshot({ workspace: anviWorkspace({ title: 'Stale older' }) }))
    })
    expect(screen.getByTestId('superbot-anvi-workspace-head')).toHaveTextContent('Newest')
    expect(screen.getByTestId('superbot-anvi-workspace-head')).not.toHaveTextContent('Stale older')

    // superbot-changed also refreshes the Anvi snapshot.
    const after = host.anviCalls().length
    await act(async () => {
      host.triggerEvent('anvil://superbot-changed', { changed: true })
    })
    await waitFor(() => expect(host.anviCalls().length).toBeGreaterThan(after))
    unmount()
    expect(host.listenerCount('anvil://anvi-changed')).toBe(0)
  })

  it('keeps snapshot data out of localStorage and never renders injected HTML', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    const sentinel = 'qa-arch06-display-only-sentinel-77'
    const events = collaborationEvents()
    events[0].payload.payload = {
      ...events[0].payload.payload,
      summary: `<script>window.__pwned = true</script> ${sentinel}`,
    }
    events[0].summary = sentinel
    installHost({ anvi: anviSnapshot({ events }) })
    const { container } = renderAt()
    await screen.findByTestId('superbot-messages')
    await waitFor(() => expect(screen.getByTestId('superbot-collab-event-1')).toBeInTheDocument())
    expect(screen.getByTestId('superbot-collab-summary-1')).toHaveTextContent(sentinel)
    expect(container.querySelector('script')).toBeNull()
    expect((window as unknown as { __pwned?: boolean }).__pwned).toBeUndefined()
    await openSidebar()
    await userEvent.setup().click(screen.getByTestId('superbot-side-tab-audit'))
    await screen.findByTestId('superbot-anvi-events')
    const stored = Object.keys(window.localStorage)
      .map((key) => `${key}=${window.localStorage.getItem(key) ?? ''}`)
      .join('|')
    expect(stored).not.toContain(sentinel)
    expect(stored).not.toContain('browser_page_report')
    expect(container.querySelector('script')).toBeNull()
  })
})
