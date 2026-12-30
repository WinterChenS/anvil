import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TauriInternals } from '../../../host/tauri'
import {
  ANVI_CHANGED_EVENT,
  anviUiError,
  emptyAnviUiSnapshot,
  loadAnviUiSnapshot,
  parseAnviUiSnapshot,
  sendAnviUiCommand,
  subscribeAnviChanged,
  type AnviUiCommand,
} from '../anviClient'

type EventHandler = (event: unknown) => void

interface HostOptions {
  snapshot?: unknown
  command?: (request: Record<string, unknown>) => unknown
  failSnapshot?: () => string | null
}

function installHost(options: HostOptions = {}) {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, EventHandler>()
  const listeners = new Map<string, Set<EventHandler>>()
  let callbackSeq = 0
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
      const failure = options.failSnapshot?.()
      if (failure) throw new Error(failure)
      return options.snapshot === undefined ? null : options.snapshot
    }
    if (command === 'anvi_ui_command') {
      return options.command?.((args?.request ?? {}) as Record<string, unknown>) ?? null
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
    trigger: (event: string, payload: unknown = {}) => {
      const set = listeners.get(event)
      if (!set) throw new Error(`no listener for ${event}`)
      set.forEach((callback) => callback({ event, id: 0, payload }))
    },
  }
}

function uninstallHost() {
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
}

const PLAN = {
  id: 'plan-1',
  goal: 'Observe the page and finish the task',
  status: 'doing',
  steps: [
    { id: 'step-1', title: 'Observe', status: 'done', note: 'seen' },
    { id: 'step-2', title: 'Finish', status: 'todo', note: '' },
  ],
  createdAt: 900,
  updatedAt: 1000,
}

const PLAN_PROGRESS = { total: 2, done: 1, doing: 0, todo: 1, blocked: 0, skipped: 0, percent: 50 }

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
      toolCount: 3,
      turnCount: 2,
      currentTool: 'grep',
      activityState: 'working',
      recentTools: ['read', 'grep'],
      observedAt: 990,
    },
    nativeObserved: true,
    ...overrides,
  }
}

function snapshot() {
  return {
    generatedAt: 1000,
    initialized: true,
    workspaceError: null,
    latestEventSeq: 7,
    latestAuditSeq: 2,
    events: [
      {
        seq: 1,
        kind: 'browser_page_report',
        agent: 'browser-operator',
        at: 900,
        taskId: 'task-1',
        sessionId: 'default',
        summary: 'Example login page',
        payload: { url: 'https://example.test/login', title: 'Sign in', nested: { values: [1, 2] } },
        untrusted: true,
        redacted: true,
      },
      {
        seq: 2,
        kind: 'browser_auth_required',
        agent: 'browser-operator',
        at: 950,
        taskId: null,
        sessionId: null,
        summary: 'https://example.test',
        payload: { reason: 'credentials_missing' },
        untrusted: false,
        redacted: true,
      },
    ],
    audit: [
      {
        seq: 1,
        id: 'audit-1',
        at: 900,
        agent: 'host',
        taskId: null,
        tool: 'workspace.read',
        risk: 'read',
        decision: 'allow',
        grantId: null,
        argsSummary: 'path=notes/plan.md',
        resultSummary: 'ok',
        untrustedContext: false,
      },
    ],
    auditSkipped: 1,
    browser: {
      sessionId: 'default',
      tabId: 'tab-1',
      profile: 'anvi-owned',
      url: 'https://example.test/login',
      title: 'Sign in',
      state: 'active',
      activationStatus: 'running',
      authState: 'login_detected',
      updatedAt: 950,
    },
    workspace: {
      id: 'workspace-default',
      title: 'Anvi',
      status: 'active',
      memoryFile: 'memory.md',
      updatedAt: 1000,
      plan: PLAN,
      planProgress: PLAN_PROGRESS,
      skills: [{ path: 'skills/review/SKILL.md', name: 'Review', description: 'Reviews safely.' }],
    },
    tasks: [
      {
        id: 'task-1',
        status: 'running',
        title: 'Observe login page',
        detail: 'bounded detail',
        agent: 'browser-operator',
        updatedAt: 950,
      },
    ],
    subagents: [subagent()],
    files: [{ path: 'notes/plan.md', bytes: 12, updatedAt: 950 }],
    supervisorActions: [
      { seq: 2, kind: 'ask_user_for_credentials', summary: 'https://example.test' },
    ],
    truncated: false,
    hasMore: false,
  }
}

beforeEach(() => {
  uninstallHost()
})

afterEach(() => {
  uninstallHost()
})

describe('parseAnviUiSnapshot', () => {
  it('returns safe empty defaults for an older host without the bridge', () => {
    expect(parseAnviUiSnapshot(null)).toEqual(emptyAnviUiSnapshot())
    expect(parseAnviUiSnapshot(undefined)).toEqual(emptyAnviUiSnapshot())
  })

  it('parses a full host snapshot into the validated UI contract', () => {
    const parsed = parseAnviUiSnapshot(snapshot())
    expect(parsed.initialized).toBe(true)
    expect(parsed.latestEventSeq).toBe(7)
    expect(parsed.latestAuditSeq).toBe(2)
    expect(parsed.auditSkipped).toBe(1)
    expect(parsed.events).toHaveLength(2)
    expect(parsed.events[0]).toMatchObject({
      seq: 1,
      kind: 'browser_page_report',
      agent: 'browser-operator',
      summary: 'Example login page',
      untrusted: true,
      taskId: 'task-1',
    })
    expect(parsed.events[1].taskId).toBeNull()
    expect(parsed.events[0].payload.url).toBe('https://example.test/login')
    expect(parsed.audit[0]).toMatchObject({
      id: 'audit-1',
      tool: 'workspace.read',
      risk: 'read',
      decision: 'allow',
      grantId: null,
    })
    expect(parsed.browser).toMatchObject({
      sessionId: 'default',
      tabId: 'tab-1',
      state: 'active',
      activationStatus: 'running',
      authState: 'login_detected',
    })
    expect(parsed.workspace?.plan.steps[0]).toMatchObject({ id: 'step-1', status: 'done' })
    expect(parsed.workspace?.planProgress.percent).toBe(50)
    expect(parsed.workspace?.skills[0].name).toBe('Review')
    expect(parsed.files).toEqual([{ path: 'notes/plan.md', bytes: 12, updatedAt: 950 }])
    expect(parsed.supervisorActions).toEqual([
      { seq: 2, kind: 'ask_user_for_credentials', summary: 'https://example.test' },
    ])
    expect(parsed.subagentsAvailable).toBe(true)
    expect(parsed.subagents).toHaveLength(1)
    expect(parsed.subagents[0]).toMatchObject({
      agentId: 'anvi-agent-1',
      role: 'researcher',
      nativeRole: 'scout',
      goalSummary: '调研竞品定价',
      state: 'running',
      runId: 'run-1',
      resultSummary: null,
      error: null,
      nativeState: 'running',
      model: 'fixture/deterministic-1',
      nativeObserved: true,
    })
    expect(parsed.subagents[0].progress).toEqual({
      toolCount: 3,
      turnCount: 2,
      currentTool: 'grep',
      activityState: 'working',
      recentTools: ['read', 'grep'],
      observedAt: 990,
    })
    expect(parsed.truncated).toBe(false)
    expect(parsed.hasMore).toBe(false)
  })

  it('tolerates missing optional fields with safe defaults', () => {
    const parsed = parseAnviUiSnapshot({ initialized: true })
    expect(parsed.initialized).toBe(true)
    expect(parsed.events).toEqual([])
    expect(parsed.audit).toEqual([])
    expect(parsed.files).toEqual([])
    expect(parsed.tasks).toEqual([])
    expect(parsed.subagents).toEqual([])
    expect(parsed.subagentsAvailable).toBe(false)
    expect(parsed.supervisorActions).toEqual([])
    expect(parsed.browser).toBeNull()
    expect(parsed.workspace).toBeNull()
    expect(parsed.workspaceError).toBeNull()
    expect(parsed.latestEventSeq).toBe(0)
    expect(parsed.truncated).toBe(false)
    expect(parsed.hasMore).toBe(false)
  })

  it('tolerates minimal subagent rows and null progress', () => {
    const parsed = parseAnviUiSnapshot({
      initialized: true,
      subagents: [
        {
          agentId: 'anvi-agent-2',
          role: 'worker',
          nativeRole: 'reviewer',
          state: 'starting',
          progress: null,
        },
      ],
    })
    expect(parsed.subagentsAvailable).toBe(true)
    expect(parsed.subagents).toEqual([
      {
        agentId: 'anvi-agent-2',
        role: 'worker',
        nativeRole: 'reviewer',
        goalSummary: '',
        state: 'starting',
        runId: null,
        createdAt: 0,
        updatedAt: 0,
        resultSummary: null,
        error: null,
        nativeState: null,
        model: null,
        progress: null,
        nativeObserved: false,
      },
    ])
  })

  it('rejects malformed present fields instead of trusting the object', () => {
    const base = snapshot()
    const cases: Array<[unknown, RegExp]> = [
      [[], /snapshot must be an object/],
      ['text', /snapshot must be an object/],
      [{ ...base, initialized: 'yes' }, /initialized must be a boolean/],
      [{ ...base, events: 'none' }, /snapshot\.events must be an array/],
      [
        { ...base, events: Array.from({ length: 501 }, () => base.events[0]) },
        /snapshot\.events exceeds 500 entries/,
      ],
      [{ ...base, events: [{ ...base.events[0], seq: -1 }] }, /events\[0\]\.seq/],
      [{ ...base, events: [{ ...base.events[0], kind: '' }] }, /events\[0\]\.kind/],
      [{ ...base, events: [{ ...base.events[0], payload: [] }] }, /events\[0\]\.payload/],
      [
        { ...base, events: [{ ...base.events[0], payload: { text: 'x'.repeat(17000) } }] },
        /events\[0\]\.payload exceeds/,
      ],
      [
        {
          ...base,
          events: [{ ...base.events[0], payload: { a: { b: { c: { d: { e: { f: { g: 1 } } } } } } } }],
        },
        /nested too deeply/,
      ],
      [{ ...base, audit: [{ ...base.audit[0], decision: 7 }] }, /audit\[0\]\.decision/],
      [{ ...base, files: [{ path: '../escape.md', bytes: 1, updatedAt: 1 }] }, /files\[0\]\.path/],
      [{ ...base, files: [{ path: '/abs.md', bytes: 1, updatedAt: 1 }] }, /files\[0\]\.path/],
      [{ ...base, files: [{ path: 'a\\b.md', bytes: 1, updatedAt: 1 }] }, /files\[0\]\.path/],
      [{ ...base, files: [{ path: 'notes/../x.md', bytes: 1, updatedAt: 1 }] }, /files\[0\]\.path/],
      [{ ...base, browser: { ...base.browser, activationStatus: 9 } }, /browser\.activationStatus/],
      [
        { ...base, workspace: { ...base.workspace, planProgress: { ...PLAN_PROGRESS, percent: 101 } } },
        /planProgress\.percent must be 0 to 100/,
      ],
      [
        { ...base, workspace: { ...base.workspace, plan: { ...PLAN, steps: [{ id: 'x' }] } } },
        /workspace\.plan\.steps\[0\]\.title/,
      ],
      [{ ...base, workspace: { ...base.workspace, skills: [{ path: 'x' }] } }, /skills\[0\]\.name/],
      [{ ...base, supervisorActions: [{ seq: 1, kind: 9 }] }, /supervisorActions\[0\]\.kind/],
      [{ ...base, workspaceError: 4 }, /snapshot\.workspaceError/],
      [{ ...base, subagents: 'none' }, /snapshot\.subagents must be an array/],
      [
        { ...base, subagents: Array.from({ length: 33 }, () => subagent()) },
        /snapshot\.subagents exceeds 32 entries/,
      ],
      [{ ...base, subagents: [subagent({ agentId: '' })] }, /subagents\[0\]\.agentId/],
      [{ ...base, subagents: [subagent({ state: 7 })] }, /subagents\[0\]\.state/],
      [
        { ...base, subagents: [subagent({ progress: { currentTool: 7 } })] },
        /subagents\[0\]\.progress\.currentTool/,
      ],
      [
        { ...base, subagents: [subagent({ progress: { toolCount: -1 } })] },
        /subagents\[0\]\.progress\.toolCount/,
      ],
      [
        { ...base, subagents: [subagent({ progress: { recentTools: [1] } })] },
        /subagents\[0\]\.progress\.recentTools\[0\]/,
      ],
    ]
    for (const [input, pattern] of cases) {
      expect(() => parseAnviUiSnapshot(input), JSON.stringify(input).slice(0, 120)).toThrow(pattern)
    }
  })
})

describe('loadAnviUiSnapshot', () => {
  it('fails gracefully when the page is not inside the desktop host', async () => {
    await expect(loadAnviUiSnapshot()).rejects.toThrow(/desktop host is not available/)
  })

  it('invokes the trusted snapshot command with no arguments by default', async () => {
    const host = installHost({ snapshot: snapshot() })
    const parsed = await loadAnviUiSnapshot()
    expect(parsed.workspace?.id).toBe('workspace-default')
    expect(host.calls).toEqual([{ command: 'anvi_ui_snapshot', args: {} }])
  })

  it('passes a bounded cursor request only when one is given', async () => {
    const host = installHost({ snapshot: snapshot() })
    await loadAnviUiSnapshot({ afterEventSeq: 12, afterAuditSeq: 3 })
    const call = host.calls.find((entry) => entry.command === 'anvi_ui_snapshot')
    expect(call?.args).toEqual({ request: { afterEventSeq: 12, afterAuditSeq: 3 } })
    await expect(loadAnviUiSnapshot({ afterEventSeq: -1 })).rejects.toThrow(/afterEventSeq/)
    await expect(loadAnviUiSnapshot({ afterAuditSeq: 1.5 })).rejects.toThrow(/afterAuditSeq/)
  })

  it('maps an older host null answer to safe defaults and surfaces real errors', async () => {
    installHost({ snapshot: null })
    expect(await loadAnviUiSnapshot()).toEqual(emptyAnviUiSnapshot())

    installHost({ snapshot: snapshot(), failSnapshot: () => 'snapshot bridge offline' })
    await expect(loadAnviUiSnapshot()).rejects.toThrow(/snapshot bridge offline/)

    installHost({ snapshot: { initialized: 'nope' } })
    await expect(loadAnviUiSnapshot()).rejects.toThrow(/initialized must be a boolean/)
  })
})

describe('sendAnviUiCommand', () => {
  it('validates commands locally before touching the host', async () => {
    const host = installHost({ command: () => ({ ok: true, action: 'workspace.list', files: [] }) })
    const invalid: unknown[] = [
      { action: 'approval.decide', id: 'ap-1', approve: true },
      { action: 'credential.submit', values: {} },
      { action: 'workspace.read', path: 'a.md', extra: 1 },
      { action: 'workspace.read' },
      { action: 'workspace.read', path: '' },
      { action: 'workspace.write', path: 'a.md', content: 12 },
      { action: 'workspace.write', path: 'a.md', content: 'x'.repeat(32769) },
      { action: 'workspace.list', path: 'a.md' },
      [],
    ]
    for (const command of invalid) {
      await expect(
        sendAnviUiCommand(command as unknown as AnviUiCommand),
        JSON.stringify(command).slice(0, 80),
      ).rejects.toThrow(/anvi ui command:/)
    }
    expect(host.calls).toHaveLength(0)
  })

  it('rejects when the desktop host is unavailable', async () => {
    await expect(sendAnviUiCommand({ action: 'workspace.list' })).rejects.toThrow(
      /desktop host is not available/,
    )
  })

  it('sends and parses workspace.list, read, write and plan.get results', async () => {
    const host = installHost({
      command: (request) => {
        if (request.action === 'workspace.list') {
          return { ok: true, action: 'workspace.list', files: snapshot().files, truncated: false }
        }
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
            eventSeq: 9,
            auditId: 'audit-9',
          }
        }
        return { ok: true, action: 'plan.get', plan: PLAN, planProgress: PLAN_PROGRESS, truncated: false }
      },
    })
    const list = await sendAnviUiCommand({ action: 'workspace.list' })
    expect(list).toMatchObject({ ok: true, action: 'workspace.list', truncated: false })
    if (list.action === 'workspace.list') expect(list.files[0].path).toBe('notes/plan.md')

    const read = await sendAnviUiCommand({ action: 'workspace.read', path: 'notes/plan.md' })
    expect(read).toEqual({
      ok: true,
      action: 'workspace.read',
      path: 'notes/plan.md',
      content: 'line one\nline two',
      bytes: 17,
      truncated: false,
      limit: 32768,
    })

    const write = await sendAnviUiCommand({
      action: 'workspace.write',
      path: 'notes/plan.md',
      content: 'saved text',
    })
    expect(write).toEqual({
      ok: true,
      action: 'workspace.write',
      path: 'notes/plan.md',
      bytes: 10,
      eventSeq: 9,
      auditId: 'audit-9',
    })

    const plan = await sendAnviUiCommand({ action: 'plan.get' })
    expect(plan).toMatchObject({ ok: true, action: 'plan.get', truncated: false })
    if (plan.action === 'plan.get') expect(plan.planProgress.percent).toBe(50)

    const calls = host.calls.filter((entry) => entry.command === 'anvi_ui_command')
    expect(calls.map((entry) => entry.args)).toEqual([
      { request: { action: 'workspace.list' } },
      { request: { action: 'workspace.read', path: 'notes/plan.md' } },
      { request: { action: 'workspace.write', path: 'notes/plan.md', content: 'saved text' } },
      { request: { action: 'plan.get' } },
    ])
  })

  it('rejects mismatched, failed or missing host answers', async () => {
    installHost({ command: () => ({ ok: true, action: 'workspace.write', path: 'a.md' }) })
    await expect(sendAnviUiCommand({ action: 'workspace.read', path: 'a.md' })).rejects.toThrow(
      /different action/,
    )

    installHost({ command: () => ({ ok: false }) })
    await expect(sendAnviUiCommand({ action: 'workspace.list' })).rejects.toThrow(
      /command did not succeed/,
    )

    installHost({ command: () => null })
    await expect(sendAnviUiCommand({ action: 'workspace.list' })).rejects.toThrow(
      /returned no command result/,
    )

    installHost({
      command: () => ({ ok: true, action: 'workspace.read', path: 'a.md', content: 'x', bytes: 1 }),
    })
    await expect(sendAnviUiCommand({ action: 'workspace.read', path: 'a.md' })).rejects.toThrow(
      /truncated must be a boolean/,
    )

    installHost({
      command: () => {
        throw new Error('anvi ui command: workspace.write: path or request is not allowed')
      },
    })
    await expect(
      sendAnviUiCommand({ action: 'workspace.write', path: '../x.md', content: 'x' }),
    ).rejects.toThrow(/path or request is not allowed/)
  })
})

describe('subscribeAnviChanged and error clipping', () => {
  it('subscribes to the Anvi invalidation event and unsubscribes cleanly', async () => {
    const host = installHost({ snapshot: snapshot() })
    const listener = vi.fn()
    const unsubscribe = await subscribeAnviChanged(listener)
    expect(host.listenerCount(ANVI_CHANGED_EVENT)).toBe(1)
    host.trigger(ANVI_CHANGED_EVENT, { ignored: true })
    expect(listener).toHaveBeenCalledTimes(1)
    unsubscribe()
    expect(host.listenerCount(ANVI_CHANGED_EVENT)).toBe(0)
  })

  it('clips error text to 200 characters without leaking the rest', () => {
    const long = 'anvi ui snapshot: ' + 'x'.repeat(500)
    const clipped = anviUiError(new Error(long))
    expect(clipped.length).toBeLessThanOrEqual(200)
    expect(clipped.endsWith('…')).toBe(true)
    expect(anviUiError('plain failure')).toBe('plain failure')
  })
})
