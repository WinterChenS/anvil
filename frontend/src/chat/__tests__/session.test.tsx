import { act, cleanup, configure, fireEvent, getConfig, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../App'
import type { TauriInternals } from '../../host/tauri'
import {
  describeSessionError,
  latestSeq,
  mergeDeltaText,
  type BrowserTabInfo,
  type RailView,
  type SessionDetail,
  type SessionEvent,
  type SessionSummary,
} from '../client'
import { parkHandoff } from '../../meetings/handoff'

const SKILL_PATH = 'C:/Users/Administrator/.pi/skills/code-review'

function event(seq: number, kind: SessionEvent['kind'], payload: Record<string, unknown> = {}): SessionEvent {
  return { sessionId: 'pi-1', runId: 'pi-1:r1', seq, kind, at: '2026-11-13T00:00:00Z', payload }
}

/** Open a composer listbox and click the option carrying this value. */
async function pickMenu(triggerId: string, menuId: string, value: string) {
  await userEvent.click(screen.getByTestId(triggerId))
  const menu = await screen.findByTestId(menuId)
  const option = within(menu)
    .getAllByRole('option')
    .find((row) => row.getAttribute('data-value') === value)
  if (!option) throw new Error(`no option "${value}" in ${menuId}`)
  await userEvent.click(option)
}

describe('session wire helpers', () => {
  it('merges only text deltas and keeps the order of the batch', () => {
    const batch = [
      event(1, 'turn_started', { prompt: 'hi' }),
      event(2, 'text_delta', { delta: 'o' }),
      event(3, 'text_delta', { delta: 'k' }),
      event(4, 'usage', { totalTokens: 3 }),
    ]
    expect(mergeDeltaText(batch, '')).toBe('ok')
    // A second batch appends: polling must never re-emit what it already had.
    expect(mergeDeltaText([event(5, 'text_delta', { delta: '!' })], 'ok')).toBe('ok!')
    expect(mergeDeltaText([], 'ok')).toBe('ok')
  })

  it('resumes after the highest sequence number, not the last row', () => {
    expect(latestSeq([event(2, 'text_delta'), event(7, 'usage'), event(3, 'text_delta')], 0)).toBe(7)
    expect(latestSeq([], 9)).toBe(9)
  })

  it('unwraps the host error shape and leaves anything else alone', () => {
    expect(describeSessionError('{"code":"rejected","message":"session is archived"}')).toBe(
      'rejected: session is archived',
    )
    expect(describeSessionError('boom')).toBe('boom')
    expect(describeSessionError(new Error('boom'))).toBe('boom')
    expect(describeSessionError(undefined)).toBe('undefined')
  })
})

function summary(): SessionSummary {
  return {
    id: 'pi-1',
    runtimeId: 'pi',
    title: 'host test',
    status: 'idle',
    nativeId: 'native-1',
    model: 'auto/gpt-5.6-sol',
    projectPath: 'D:\\project',
    pinned: false,
    archived: false,
    messageCount: 2,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-11-13T00:00:00Z',
    updatedAt: '2026-11-13T00:00:00Z',
    preview: 'ok',
  }
}

function detail(text: string): SessionDetail {
  return {
    session: { ...summary(), messageCount: 2 },
    messages: [
      {
        id: 'pi-1:m1',
        sessionId: 'pi-1',
        runId: 'pi-1:r1',
        role: 'user',
        text: 'Reply with exactly: ok',
        seq: 1,
        createdAt: '2026-11-13T00:00:00Z',
      },
      {
        id: 'pi-1:m2',
        sessionId: 'pi-1',
        runId: 'pi-1:r1',
        role: 'assistant',
        text,
        seq: 2,
        createdAt: '2026-11-13T00:00:01Z',
      },
    ],
    runs: [
      {
        id: 'pi-1:r1',
        sessionId: 'pi-1',
        status: 'completed',
        startedAt: '2026-11-13T00:00:00Z',
        endedAt: '2026-11-13T00:00:01Z',
        prompt: 'Reply with exactly: ok',
      },
    ],
  }
}

interface Host {
  calls: string[]
  aborted: () => boolean
  /** Arguments the host received for a command, when the test cares. */
  args: (command: string) => unknown
}

function catalogSnapshot(withExtra: boolean, runtimeStatus = 'available') {
  const models = [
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
    {
      runtimeId: 'pi',
      modelId: 'auto/still-off',
      displayName: 'Never enabled',
      origin: 'discovered',
      protocol: 'openai',
      endpoint: null as unknown as string,
      verified: false,
      verifiedAt: null as unknown as string,
      isDefault: false,
      enabled: false,
      updatedAt: '2026-11-13T00:00:00Z',
      hasCredential: false,
    },
  ]
  if (withExtra) {
    models.push({
      runtimeId: 'pi',
      modelId: 'auto/glm-5.3-flash',
      displayName: 'Gateway GLM',
      origin: 'runtime',
      protocol: 'openai',
      endpoint: null as unknown as string,
      verified: false,
      verifiedAt: null as unknown as string,
      isDefault: false,
      enabled: true,
      updatedAt: '2026-11-13T00:00:00Z',
      hasCredential: false,
    })
  }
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
        status: runtimeStatus,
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
    models,
    skills: [],
    tools: [],
    mcp: [],
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-11-13T00:00:00Z',
  }
}

function installHost(
  options: {
    /** What `pi_subagent_status` answers; `null` means "no host answer". */
    subagent?: Record<string, unknown> | null
    /** What `pi_subagent_install` answers. */
    install?: Record<string, unknown>
    /** Leave `session_send` unanswered, so only the page's own state is visible. */
    hangSend?: boolean
    /** With `hangSend`, still put the turn's terminal event in the ledger. */
    terminalInLedger?: boolean
    /** Delay the terminal row so the warm rail read starts first. */
    terminalAfterMs?: number
    /** Leave `session_rail` unanswered, as a huge session can appear to. */
    hangRail?: boolean
    /** Hold compaction long enough for the running card to be asserted. */
    compactDelay?: number
    /** What `session_detail` returns after a compaction. */
    detailAfterCompact?: SessionDetail
    /** Answer compaction as a no-op, the way pi does for a small session. */
    compactSkipped?: boolean
    /** Status the catalog reports for pi, e.g. 'unauthenticated'. */
    runtimeStatus?: string
  } = {},
): Host {
  const calls: string[] = []
  const lastArgs = new Map<string, unknown>()
  let abortCalled = false
  let rescanned = false
  let compacted = false
  let startedAt = Date.now()
  const unboundProjects = new Set<string>()
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (args) lastArgs.set(command, args)
      if (command === 'pi_subagent_status') return options.subagent ?? null
      if (command === 'pi_subagent_install') return options.install ?? null
      if (command === 'catalog_refresh' || command === 'catalog_sync') {
        // A model that only exists after the manual sync: the picker must be
        // rebuilt from the re-read, not from the startup snapshot.
        rescanned = true
        return catalogSnapshot(rescanned, options.runtimeStatus)
      }
      if (command === 'catalog_snapshot') return catalogSnapshot(rescanned, options.runtimeStatus)
      if (command === 'session_list') {
        // Two sessions in two directories: the history panel must group them by
        // the project index rather than list them flat.
        return {
          sessions: [
            { ...summary(), id: 'pi-a', title: 'Alpha chat', projectPath: 'D:////work////alpha' },
            { ...summary(), id: 'pi-b', title: 'Beta chat', projectPath: 'D:////work////beta' },
          ],
          total: 2,
        }
      }
      if (command === 'session_unbind_project') {
        const path = String(args?.path ?? '')
        unboundProjects.add(path)
        return 1
      }
      if (command === 'session_projects') {
        return [
          { path: 'D:////work////alpha', name: 'alpha', sessionCount: 1, lastUpdated: '2026-11-13T00:00:00Z' },
          { path: 'D:////work////beta', name: 'beta', sessionCount: 1, lastUpdated: '2026-11-13T00:00:00Z' },
        ].filter((project) => !unboundProjects.has(project.path))
      }
      if (command === 'session_fork') {
        return { ...summary(), id: 'pi-a-branch', title: 'Alpha chat · branch', parentId: 'pi-a', branchAt: 2 }
      }
      if (command === 'session_compact') {
        if (options.compactDelay) {
          await new Promise((resolve) => setTimeout(resolve, options.compactDelay))
        }
        compacted = true
        if (options.compactSkipped) {
          return { collapsed: 0, kept: 2, summarySeq: 2, skipped: true }
        }
        return { collapsed: 4, kept: 6, summarySeq: 1 }
      }
      if (command === 'session_context_list') {
        return [
          { path: 'D:/work/alpha/src/main.rs', relative: 'src/main.rs', kind: 'file', bytes: 120 },
          { path: 'D:/work/alpha/src', relative: 'src/', kind: 'dir', bytes: 0 },
        ]
      }
      if (command === 'session_approve') return null
      if (command === 'session_open') return { ...summary(), messageCount: 0 }
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'C:////Users////A////Anvil', projectsRoot: 'C:////Users////A////Anvil////Projects' }
      }
      if (command === 'workspace_ensure') return String(args?.path ?? '')
      if (command === 'workspace_pick') return 'D:////picked////folder'
      if (command === 'workspace_pick_file') return 'D:////picked////folder////spec.txt'
      if (command === 'workspace_pick_files') {
        // Two paths in one answer: the composer must attach both, not one.
        return ['D:/picked/folder/spec.txt', 'D:/picked/folder/plan.md']
      }
      if (command === 'workspace_create') return `${String(args?.name ?? '')} (created)`
      if (command === 'session_events') {
        const terminalReady =
          options.terminalInLedger &&
          (!options.terminalAfterMs || Date.now() - startedAt >= options.terminalAfterMs)
        return [
          event(1, 'turn_started', { prompt: 'Reply with exactly: ok' }),
          event(2, 'text_delta', { delta: 'o' }),
          event(3, 'text_delta', { delta: 'k' }),
          ...(terminalReady ? [event(4, 'turn_completed', { status: 'completed' })] : []),
        ]
      }
      if (command === 'session_rail') {
        if (options.hangRail) await new Promise(() => {})
        return null
      }
      if (command === 'session_steer') return true
      if (command === 'session_send') {
        startedAt = Date.now()
        if (options.hangSend) {
          // Never answers: whatever the page shows now came from its own state,
          // not from reading the ledger back after the turn.
          await new Promise(() => {})
        }
        // Long enough for the poll to run at least once, short enough to keep
        // the test fast.
        await new Promise((resolve) => setTimeout(resolve, 200))
        return { runId: 'pi-1:r1', status: 'completed', eventCount: 6 }
      }
      if (command === 'session_detail') {
        return compacted && options.detailAfterCompact
          ? options.detailAfterCompact
          : detail('ok')
      }
      if (command === 'session_abort') {
        abortCalled = true
        return true
      }
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return { calls, aborted: () => abortCalled, args: (command) => lastArgs.get(command) }
}

function clearHost() {
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  clearHost()
})

// A turn is not finished when `session_send` answers. The page still finishes
// its ledger poll (one 120 ms tick), waits for the warm-rail read it paces at
// 400 ms, and only then writes the stored answer into the transcript. With the
// 600 ms the host double spends inside `session_send`, a settled answer lands
// ~850 ms after the click, so an assertion waiting for the finished turn had
// under 200 ms left inside testing-library's 1 s default budget and lost that
// race as soon as the host was busy: slowing the double by 1.5x reproduces the
// failures (`Unable to find role="heading" and name "结论"`, `Unable to find an
// element by: [data-testid="chat-message-agent"]`) on unchanged production code.
//
// The waits themselves are event-based and stay bounded; only the budget they
// run in is raised, and only while this file runs. A global bump would hide the
// same missing margin in every suite.
//
// The per-test budget needs the same treatment: a case here drives a turn from
// click to settled answer, so its duration is that ~850 ms plus every keystroke
// `userEvent` types and every render in between. Measured on this host, idle
// `runs /compact through the runtime` takes 1.3 s and the deny/cancel loop 2.1 s;
// on a host that is also running other agents' builds they reached 5.0 s and hit
// vitest's 5 s default (an `Error: Test timed out in 5000ms`, never an assertion).
const PREVIOUS_ASYNC_BUDGET_MS = getConfig().asyncUtilTimeout
vi.setConfig({ testTimeout: 20_000 })

beforeAll(() => {
  // A turn lands after the stand-in sleeps for the send, plus the page's ledger
  // poll and its rail warm-up, so the budget is about waiting for a round, not
  // about finding an element. 10s covers a four-core box with no GPU (measured
  // 5.2s for `/compact` there) while a real regression still fails quickly.
  configure({ asyncUtilTimeout: 10_000 })
})

afterAll(() => {
  configure({ asyncUtilTimeout: PREVIOUS_ASYNC_BUDGET_MS })
})

/** Catalog plus a session: enough to drive the composer's Skill pickers. */
function installInventoryHost(
  extra: Array<{ runtimeId: string; name: string; path: string }> = [],
): Host {
  const calls: string[] = []
  const lastArgs = new Map<string, unknown>()
  const skill = (runtimeId: string, name: string, path: string) => ({
    runtimeId,
    name,
    description: `${name} skill`,
    root: path.replace(/\/[^/]+$/, ''),
    path,
    state: 'ready',
    reason: null as string | null,
    updatedAt: '2026-11-13T00:00:00Z',
  })
  const skills = [skill('pi', 'code-review', SKILL_PATH), ...extra.map((row) => skill(row.runtimeId, row.name, row.path))]
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (args) lastArgs.set(command, args)
      // The page mounts, reads the snapshot, then re-reads it after the
      // inventory sync. Every one of those replies must carry the skills, or
      // the last reply (which the store adopts) blanks the list.
      if (
        command === 'catalog_snapshot' ||
        command === 'catalog_refresh' ||
        command === 'catalog_sync_inventory' ||
        command === 'catalog_sync'
      ) {
        return { ...catalogSnapshot(false), skills }
      }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      if (command === 'session_context_list') {
        return [
          { path: 'D:/work/alpha/src/main.rs', relative: 'src/main.rs', kind: 'file', bytes: 120 },
        ]
      }
      if (command === 'session_open') return { ...summary(), messageCount: 0 }
      if (command === 'session_events') return [event(1, 'turn_started', { prompt: 'first turn' })]
      if (command === 'session_send') {
        await new Promise((resolve) => setTimeout(resolve, 200))
        return { runId: 'pi-1:r1', status: 'completed', eventCount: 1 }
      }
      if (command === 'session_detail') return detail('done')
      if (command === 'session_abort') return true
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return { calls, aborted: () => false, args: (command) => lastArgs.get(command) }
}

describe('chat live session', () => {
  /// The report that started this: pi is installed, its version reads fine, and
  /// the composer still said 「未启用模型」 because discovery could not find a
  /// credential file. pi authenticates itself at startup (auth.json, a provider
  /// `apiKey`, an env var), so "no credential file found" must not withhold its
  /// models — that turned a working install into an unusable one.
  it('offers the models of a runtime whose credential file it could not find', async () => {
    installHost({ runtimeStatus: 'unauthenticated' })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const picker = () => screen.getByTestId('chat-model-select')
    await waitFor(() => expect(picker()).not.toBeDisabled())
    // 「未启用模型」 is the panel that replaced the thread.
    expect(screen.queryByTestId('chat-connecting')).toBeNull()

    await userEvent.click(picker())
    const menu = await screen.findByTestId('chat-model-menu')
    expect(menu).toHaveTextContent('Gateway Sol')
  })

  it('refreshes the model list from the picker and shows what the sync found', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const picker = () => screen.getByTestId('chat-model-select')
    await waitFor(() => expect(picker()).not.toBeDisabled())
    const openPicker = async () => {
      await userEvent.click(picker())
      return screen.findByTestId('chat-model-menu')
    }
    const menu = await openPicker()
    expect(menu).not.toHaveTextContent('auto/glm-5.3-flash')

    // The refresh lives at the top-right of the open model menu — not in the
    // composer bar — and re-reads the installed runtime instead of rescanning.
    const sync = within(menu).getByTestId('chat-models-sync')
    expect(sync).toHaveAccessibleName('同步模型列表')
    await userEvent.click(sync)

    await waitFor(() => expect(host.calls).toContain('catalog_sync'))
    expect(host.args('catalog_sync')).toMatchObject({ runtimeId: 'pi' })
    // The click did not close the menu, so the refreshed list is on screen.
    await waitFor(() => expect(menu).toHaveTextContent('auto/glm-5.3-flash'))
  })

  it('offers only enabled models, grouped with the agents that bind them', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const picker = () => screen.getByTestId('chat-model-select')
    await waitFor(() => expect(picker()).not.toBeDisabled())
    await userEvent.click(picker())
    const menu = await screen.findByTestId('chat-model-menu')

    // The default agent is derived from the default model, so it is always
    // there and always first.
    expect(menu).toHaveTextContent('默认 Bot')
    expect(menu).toHaveTextContent('pi · auto/gpt-5.6-sol')

    // A model the user never turned on stays out of the picker: discovery
    // reports the machine, not the choice.
    expect(menu).not.toHaveTextContent('auto/still-off')
  })

  it('sends a real turn through the host and renders the stored reply', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    // The model already on the machine is offered, and the page does not
    // pretend to have a conversation before one exists.
    expect(screen.getByTestId('chat-model-select')).toHaveTextContent('auto/gpt-5.6-sol')
    expect(screen.getByTestId('chat-project-trigger')).toBeInTheDocument()

    await userEvent.type(composer, 'Reply with exactly: ok')
    await userEvent.click(screen.getByTestId('chat-send'))

    await waitFor(() => expect(host.calls).toContain('session_send'))
    expect(host.calls).toContain('session_open')
    expect(screen.getByTestId('chat-message-user')).toHaveTextContent('Reply with exactly: ok')

    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok'), {
      timeout: 3000,
    })
    // The composer is usable again once the turn closed.
    await waitFor(() => expect(screen.getByTestId('chat-send')).toBeDisabled())
    expect(host.aborted()).toBe(false)
  })

  it('copies either bubble from its own hover button', async () => {
    const writeText = vi.fn(async () => undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'remember this')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok'))

    const userCopy = within(screen.getByTestId('chat-message-user')).getByTestId('chat-message-copy')
    const agentCopy = within(screen.getByTestId('chat-message-agent')).getByTestId('chat-message-copy')
    expect(userCopy).toHaveAttribute('aria-label', '复制')
    expect(agentCopy).toHaveAttribute('data-role', 'agent')
    const shownUserText = userCopy.closest('.chat-body-with-copy')?.querySelector('.chat-bubble')?.textContent ?? ''
    expect(shownUserText).toBeTruthy()
    await userEvent.click(userCopy)
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(shownUserText))
    await userEvent.click(agentCopy)
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('ok'))
  })

  it('lights the composer while a turn runs and clears it when the answer lands', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    const form = screen.getByTestId('chat-composer-form')
    await waitFor(() => expect(composer).not.toBeDisabled())
    expect(form).toHaveAttribute('data-working', 'false')
    await userEvent.type(composer, 'light up')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(form).toHaveAttribute('data-working', 'true'))
    expect(form).toHaveClass('is-working')
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok'), {
      timeout: 3000,
    })
    await waitFor(() => expect(form).toHaveAttribute('data-working', 'false'))
    expect(form).not.toHaveClass('is-working')
  })

  it('merges send and stop into one button that follows the draft and run state', async () => {
    const host = installHost({ hangSend: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    const action = () => screen.getByTestId('chat-send')
    await waitFor(() => expect(composer).not.toBeDisabled())

    // Empty field: the send button is icon-only, named 发送 for accessibility,
    // but there is nothing to send yet.
    expect(action()).toHaveAttribute('data-mode', 'send')
    expect(action()).toBeDisabled()
    expect(action()).toHaveAccessibleName('发送')
    expect(action()).not.toHaveTextContent('发送')

    await userEvent.type(composer, 'first turn')
    expect(action()).toHaveAttribute('data-mode', 'send')
    expect(action()).toBeEnabled()

    // Once the turn starts the field is cleared, so the same button becomes 停止.
    await userEvent.click(action())
    await waitFor(() => expect(action()).toHaveAttribute('data-mode', 'stop'))
    expect(action()).toBeEnabled()
    expect(action()).toHaveAccessibleName('停止')
    expect(action()).not.toHaveTextContent('停止')

    // A draft typed mid-run wins: it queues instead of stopping, and the
    // tooltip says so. After that send clears the field, stop comes back.
    await userEvent.type(composer, 'queued turn')
    expect(action()).toHaveAttribute('data-mode', 'send')
    expect(action()).toHaveAttribute('title', '排队发送（Enter · Shift+Enter 换行）')
    await userEvent.click(action())
    await waitFor(() => expect(screen.getAllByTestId('chat-queue-item')).toHaveLength(1))
    await waitFor(() => expect(action()).toHaveAttribute('data-mode', 'stop'))

    await userEvent.click(action())
    await waitFor(() => expect(host.aborted()).toBe(true))
  })

  it('carries the queued attachments through when steering the running turn', async () => {
    const host = installHost({ hangSend: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'first turn')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByTestId('chat-composer-form')).toHaveAttribute('data-working', 'true'))

    await userEvent.click(screen.getByTestId('chat-composer-plus'))
    await userEvent.click(screen.getByTestId('chat-add-file'))
    await waitFor(() => expect(screen.getByTestId('chat-attachments')).toHaveTextContent('[文件1]'))
    await userEvent.type(composer, 'also read this')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getAllByTestId('chat-queue-item')).toHaveLength(1))

    await userEvent.click(screen.getByTestId('chat-queue-steer'))
    await waitFor(() => {
      expect(host.calls).toContain('session_steer')
    })
    const args = host.args('session_steer') as {
      text?: string
      context?: { kind: string; path: string; label?: string }[]
    }
    expect(args.text).toContain('[文件1]')
    expect(args.text).toContain('also read this')
    expect(args.context?.map((ref) => [ref.kind, ref.path, ref.label])).toContainEqual([
      'file',
      'D:/picked/folder/spec.txt',
      '[文件1]',
    ])
    await waitFor(() => expect(screen.queryByTestId('chat-queue-item')).toBeNull())
  })

  it('runs /compact through the runtime and keeps the original messages', async () => {
    const compactedDetail = detail('ok')
    compactedDetail.messages = [
      ...compactedDetail.messages,
      {
        id: 'pi-1:m3',
        sessionId: 'pi-1',
        role: 'system',
        text: 'context compacted',
        seq: 3,
        createdAt: '2026-11-13T00:00:02Z',
        meta: { compaction: 'done', collapsed: 4, kept: 2, nativeContext: 'compacted' },
      },
    ]
    const host = installHost({ compactDelay: 300, detailAfterCompact: compactedDetail })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'first turn')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok'))

    await userEvent.type(composer, '/compact 保留接口决策{enter}')
    const running = await screen.findByTestId('chat-compacting')
    expect(running).toHaveTextContent('压缩上下文中')
    expect(host.args('session_compact')).toMatchObject({
      sessionId: 'pi-1',
      keepLast: 2,
      instructions: '保留接口决策',
    })

    await waitFor(() => expect(screen.queryByTestId('chat-compacting')).toBeNull())
    // The original turn is still there, and only a marker was appended where
    // the command ran. The compacted context belongs to the runtime, not to the
    // reader's transcript.
    expect(screen.getByText('Reply with exactly: ok')).toBeInTheDocument()
    expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok')
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-compact-done')).toBeInTheDocument(),
    )
    expect(screen.queryByTestId('chat-message-compacted')).toBeNull()
  })

  it('queues a message sent while compaction is running and sends it afterwards', async () => {
    const compactedDetail = detail('ok')
    const host = installHost({ compactDelay: 400, detailAfterCompact: compactedDetail })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'first turn')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok'))

    await userEvent.type(composer, '/compact{enter}')
    await screen.findByTestId('chat-compacting')
    expect(host.calls.filter((command) => command === 'session_send')).toHaveLength(1)

    await userEvent.type(composer, 'queued during compaction')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getAllByTestId('chat-queue-item')).toHaveLength(1))
    expect(screen.getByTestId('chat-queue-item')).toHaveTextContent('queued during compaction')
    // Compaction still owns the session; sending now would race its rewrite.
    expect(host.calls.filter((command) => command === 'session_send')).toHaveLength(1)

    await waitFor(() => expect(screen.queryByTestId('chat-compacting')).toBeNull(), {
      timeout: 3000,
    })
    await waitFor(() => {
      expect(host.args('session_send')).toMatchObject({ text: 'queued during compaction' })
    }, { timeout: 3000 })
    expect(host.calls.filter((command) => command === 'session_send')).toHaveLength(2)
    await waitFor(() => expect(screen.queryByTestId('chat-queue-item')).toBeNull())
  })

  it('reports a no-op compaction as "nothing to compact" instead of a failure', async () => {
    // pi refuses a manual compaction while the context is below its retention
    // budget. The command still ran, so the page must say so and keep every
    // message — it used to render a red failure banner for this.
    const skippedDetail = detail('ok')
    skippedDetail.messages = [
      ...skippedDetail.messages,
      {
        id: 'pi-1:m9',
        sessionId: 'pi-1',
        role: 'system',
        text: 'compaction skipped: too_small',
        seq: 9,
        createdAt: '2026-11-13T00:00:00Z',
        meta: { compaction: 'skipped', reason: 'too_small', kept: 2 },
      },
    ]
    installHost({ compactSkipped: true, detailAfterCompact: skippedDetail })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'first turn')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok'))

    await userEvent.type(composer, '/compact{enter}')
    const card = await screen.findByTestId('chat-message-compact-skipped')
    expect(card).toHaveTextContent('无需压缩')
    expect(card).toHaveTextContent('当前上下文还不到需要压缩的体量')
    // The transcript is intact: a skip never folds messages.
    expect(screen.getAllByTestId('chat-message-user').length).toBeGreaterThan(0)
    expect(screen.getAllByTestId('chat-message-agent').length).toBeGreaterThan(0)
  })

  it('clears the transcript when a new conversation is started', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'first turn')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toBeInTheDocument())

    // "New conversation" used to bounce back: the page re-published the id it
    // was still holding, the sidebar selected it again, and the blank page
    // came back filled with the previous transcript.
    await userEvent.click(screen.getByTestId('chat-history-new'))

    await waitFor(() => expect(screen.getByTestId('chat-project-trigger')).toBeInTheDocument())
    expect(screen.queryByTestId('chat-message-agent')).toBeNull()
    expect(screen.queryByTestId('chat-message-user')).toBeNull()
  })
})

describe('coming back to the conversation', () => {
  /** A session whose last run is still going when the page opens. */
  function installRunningHost(): Host {
    const calls: string[] = []
    const lastArgs = new Map<string, unknown>()
    let polls = 0
    let finished = false
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push(command)
        if (args) lastArgs.set(command, args)
        if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
          return catalogSnapshot(false)
        }
        if (command === 'session_list') {
          return { sessions: [{ ...summary(), status: finished ? 'idle' : 'running' }], total: 1 }
        }
        if (command === 'session_projects') {
          return [
            { path: 'D:////project', name: 'project', sessionCount: 1, lastUpdated: '2026-11-13T00:00:00Z' },
          ]
        }
        if (command === 'session_events') {
          polls += 1
          // The first read is the ledger tail the page reattaches from; the
          // turn then runs for a few ticks and reports itself finished.
          if (polls === 1) {
            // Everything this turn did before the page came back: it reasoned,
            // ran a command, and started writing an answer.
            return [
              event(1, 'turn_started', { prompt: 'long task' }),
              event(2, 'thinking', { delta: '先看目录' }),
              event(3, 'tool_call', { tool: 'bash', args: 'ls' }),
              event(4, 'tool_result', { tool: 'bash', ok: true, output: 'start.bat' }),
              event(5, 'text_delta', { delta: 'half ' }),
            ]
          }
          if (polls < 6) return []
          finished = true
          return [event(6, 'turn_completed', { status: 'completed' })]
        }
        if (command === 'session_detail') {
          return {
            ...detail('half done'),
            runs: [
              {
                id: 'pi-1:r1',
                sessionId: 'pi-1',
                status: finished ? ('completed' as const) : ('running' as const),
                startedAt: new Date(Date.now() - 4000).toISOString(),
                prompt: 'long task',
              },
            ],
          }
        }
        if (command === 'session_rail') {
          return {
            turns: [],
            exec: [],
            artifacts: [],
            sources: [],
            references: [],
            browser: { state: 'unavailable', reason: 'no local page in this session' },
            outsidePaths: 0,
            empty: true,
          }
        }
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    return { calls, aborted: () => false, args: (command) => lastArgs.get(command) }
  }

  it('reopens the conversation the reader left, instead of a blank page', async () => {
    const host = installHost()
    window.localStorage.setItem('anvil.chat.session', 'pi-a')
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    await waitFor(() => expect(host.args('session_detail')).toMatchObject({ sessionId: 'pi-a' }))
    // The stored transcript is on screen again, not the empty state.
    expect(await screen.findByTestId('chat-message-agent')).toHaveTextContent('ok')
    // The workspace chip belongs to the blank page only: a real conversation
    // hides it above the field.
    expect(screen.queryByTestId('chat-project-trigger')).toBeNull()
  })

  it('offers a button back to the live tail once the reader scrolls away', async () => {
    installHost()
    window.localStorage.setItem('anvil.chat.session', 'pi-a')
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const thread = await screen.findByTestId('chat-thread')
    await waitFor(() => expect(thread.querySelector('[data-testid="chat-message-user"]')).not.toBeNull())

    Object.defineProperty(thread, 'clientHeight', { configurable: true, value: 400 })
    Object.defineProperty(thread, 'scrollHeight', { configurable: true, value: 2000 })
    thread.scrollTop = 0
    fireEvent.scroll(thread)

    const jump = await screen.findByTestId('chat-scroll-bottom')
    expect(jump).toHaveAttribute('aria-label', '回到最新')
    fireEvent.click(jump)
    expect(thread.scrollTop).toBe(1600)
    await waitFor(() => expect(screen.queryByTestId('chat-scroll-bottom')).toBeNull())
  })

  it('opens a fresh conversation for a meeting handoff instead of reusing the last one', async () => {
    installHost()
    window.localStorage.setItem('anvil.chat.session', 'pi-a')
    parkHandoff({
      meetingId: 'mtg-1',
      title: '产品周会',
      version: 1,
      path: 'C:/meetings/mtg-1/transcripts/v1.md',
      prompt: '根据附件中的会议转写，按会议 Skill 整理纪要。',
    })
    render(
      <MemoryRouter initialEntries={['/chat?meetingHandoff=1']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const composer = await screen.findByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    // The handoff fills the new draft, but the remembered session is gone:
    // otherwise the provider re-adopts it and the old transcript comes back.
    await waitFor(() =>
      expect((composer as HTMLTextAreaElement).value).toContain('根据附件中的会议转写'),
    )
    expect(screen.queryByTestId('chat-message-user')).toBeNull()
    expect(window.localStorage.getItem('anvil.chat.session')).toBeNull()
  })

  it('follows a run that is still going instead of showing a stopped turn', async () => {
    const host = installRunningHost()
    window.localStorage.setItem('anvil.chat.session', 'pi-1')
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    // The page was away while the host kept writing this turn: it reattaches
    // and shows it as still generating rather than as a conversation that
    // stopped after the prompt.
    const bubble = await screen.findByTestId('chat-message-streaming')
    // The name no longer carries a "generating" badge beside it: the live
    // bubble itself and the typing dots say the turn is still running.
    expect(bubble.querySelector('.chat-agent-head')?.querySelector('.chat-badge')).toBeNull()
    // The fixture's ledger already carries this run's assistant message while
    // the run is still marked running. The streaming bubble owns that run —
    // there must be no second, "settled" copy of it beside the generating one.
    expect(screen.queryByTestId('chat-message-agent')).toBeNull()
    // Resume, not restart: the tool call this turn already produced is rebuilt
    // from the ledger, and the text the runtime wrote is still on screen. The
    // reasoning burst is over by now, so its live ticker is gone rather than
    // leaving a stale copy of the transcript.
    expect(bubble).toHaveTextContent('half')
    expect(bubble.querySelector('[data-testid="chat-live-thinking"]')).toBeNull()
    expect(bubble.querySelector('[data-testid="chat-live-tool"]')).not.toBeNull()
    const blocks = Array.from(
      bubble.querySelectorAll<HTMLElement>('[data-testid="chat-live-thinking"], [data-testid="chat-activity-thinking"], [data-testid="chat-live-tool"], [data-testid="chat-live-text"]'),
    )
    expect(blocks.map((block) => block.dataset.testid)).toEqual([
      'chat-activity-thinking',
      'chat-live-tool',
      'chat-live-text',
    ])

    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('half done'), {
      timeout: 3000,
    })
    // The reload that swaps the streamed bubble for the stored message lands a
    // moment before the turn is marked idle, so wait for both.
    await waitFor(() => expect(screen.queryByTestId('chat-message-streaming')).toBeNull())
    expect(screen.queryByTestId('chat-live-failure')).toBeNull()
    expect(host.calls.filter((call) => call === 'session_list').length).toBeGreaterThan(1)
  })

  /** A conversation whose last turn died before it could answer. */
  function installInterruptedHost(): Host {
    const calls: string[] = []
    const lastArgs = new Map<string, unknown>()
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push(command)
        if (args) lastArgs.set(command, args)
        if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
          return catalogSnapshot(false)
        }
        if (command === 'session_list') {
          return { sessions: [{ ...summary(), status: 'failed' }], total: 1 }
        }
        if (command === 'session_projects') {
          return [
            { path: 'D:////project', name: 'project', sessionCount: 1, lastUpdated: '2026-11-13T00:00:00Z' },
          ]
        }
        if (command === 'session_events') {
          // Everything the turn did before the runtime exited: it reasoned, ran
          // a command, and never produced a word of answer.
          return [
            event(1, 'turn_started', { prompt: 'read the report' }),
            event(2, 'thinking', { delta: '先看目录' }),
            event(3, 'tool_call', { tool: 'bash', args: 'ls' }),
            event(4, 'tool_result', { tool: 'bash', ok: true, output: 'a.txt' }),
            // The runtime compacted its own context mid-turn...
            event(5, 'compacted', { phase: 'start', reason: 'threshold' }),
            event(6, 'compacted', {
              phase: 'end',
              reason: 'threshold',
              tokensBefore: 120_000,
              tokensAfter: 40_000,
            }),
            // ...and then the model's output ran out before it wrote anything.
            event(7, 'message_completed', { text: '', finalText: '', stopReason: 'length' }),
            event(8, 'turn_completed', { status: 'failed', error: 'process exited during the run' }),
          ]
        }
        if (command === 'session_detail') {
          return {
            session: { ...summary(), status: 'failed', messageCount: 1 },
            messages: [
              {
                id: 'pi-1:m1',
                sessionId: 'pi-1',
                runId: 'pi-1:r1',
                role: 'user' as const,
                text: 'read the report',
                seq: 1,
                createdAt: '2026-11-13T00:00:00Z',
              },
            ],
            runs: [
              {
                id: 'pi-1:r1',
                sessionId: 'pi-1',
                status: 'failed' as const,
                startedAt: '2026-11-13T00:00:00Z',
                endedAt: '2026-11-13T00:00:05Z',
                error: 'process exited during the run',
                prompt: 'read the report',
              },
            ],
          }
        }
        if (command === 'session_rail') {
          return {
            turns: [],
            exec: [],
            artifacts: [],
            sources: [],
            references: [],
            browser: { state: 'unavailable', reason: 'no local page in this session' },
            outsidePaths: 0,
            empty: true,
          }
        }
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    return { calls, aborted: () => false, args: (command) => lastArgs.get(command) }
  }

  it('keeps the thinking and tool cards of a turn that died before answering', async () => {
    // The host only writes an assistant message when the turn produced text, so
    // an interrupted run has none. Its thinking and tool cards are still in the
    // ledger; hanging them under an answer that never arrived dropped the whole
    // record from the transcript.
    installInterruptedHost()
    window.localStorage.setItem('anvil.chat.session', 'pi-1')
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    // The turn failed after one successful call. Its reasoning stays as a
    // collapsed row in the transcript, no longer as a live-only ticker.
    const tool = await screen.findByTestId('chat-activity-tool')
    expect(tool).toHaveTextContent('运行')
    expect(screen.getByTestId('chat-activity-thinking')).toBeInTheDocument()
    expect(screen.queryByTestId('chat-live-thinking')).toBeNull()
    // The row exists to carry those steps; it holds no answer, so there is no
    // prose block and nothing to copy.
    const row = screen.getByTestId('chat-message-agent')
    expect(row.querySelector('.chat-prose')).toBeNull()
    expect(within(row).queryByTestId('chat-message-copy')).toBeNull()
    // The runtime compacted its own context mid-turn, and the row says where.
    expect(within(row).getByTestId('chat-compact-auto')).toHaveTextContent('上下文已自动压缩')
    // The model stopped at its output limit; the transcript says so instead of
    // leaving an unexplained end.
    expect(within(row).getByTestId('chat-message-note')).toHaveTextContent('被截断')
  })

})

describe('the shell sidebar', () => {
  it('lists conversations while another page is open', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/settings']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    // The list used to render only on `/chat`, so leaving the conversation hid
    // every other conversation with it.
    const panel = await screen.findByTestId('chat-history')
    expect(await within(panel).findByText('Alpha chat')).toBeInTheDocument()
    expect(within(panel).getByText('Beta chat')).toBeInTheDocument()
  })

  it('starts a new conversation from the 对话 nav entry', async () => {
    const user = userEvent.setup()
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const panel = await screen.findByTestId('chat-history')
    await user.click(await within(panel).findByText('Alpha chat'))
    await waitFor(() =>
      expect(host.args('session_detail')).toMatchObject({ sessionId: 'pi-a' }),
    )
    await waitFor(() => expect(screen.queryByTestId('chat-project-trigger')).toBeNull())

    // The nav entry means "start a conversation". Clicking it used to reopen the
    // last session, which looked like a dead button when that session was
    // already on screen; resuming belongs to the history list.
    await user.click(screen.getByRole('link', { name: '对话' }))
    await waitFor(() => expect(screen.getByTestId('chat-project-trigger')).toBeInTheDocument())
  })

  it('lets the chat header drag the window on macOS', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const page = await screen.findByTestId('chat-page')
    // `deep` is Tauri's subtree drag region: the header background drags the
    // window, while its links/buttons block it automatically.
    expect(page.querySelector('.chat-header')).toHaveAttribute(
      'data-tauri-drag-region',
      'deep',
    )
  })

  it('opens a conversation from another page', async () => {
    const user = userEvent.setup()
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/settings']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const panel = await screen.findByTestId('chat-history')
    await user.click(await within(panel).findByText('Alpha chat'))

    // The row lives in the shell, so opening it has to move the window to the
    // chat route as well — a list that only highlighted would leave the reader
    // on the settings page.
    expect(await screen.findByTestId('chat-page')).toBeInTheDocument()
    await waitFor(() =>
      expect(host.args('session_detail')).toMatchObject({ sessionId: 'pi-a' }),
    )
  })
})

describe('chat history grouping', () => {
  async function openHistory() {
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await userEvent.click(screen.getByRole('button', { name: '历史会话' }))
    // The drawer is the panel under test: the page also carries a static
    // history column, and two identical panels would make every query ambiguous.
    return within(screen.getByRole('dialog', { name: '历史会话' })).getByTestId('chat-history')
  }

  it('groups the live rows by the project index instead of listing them flat', async () => {
    installHost()
    const panel = await openHistory()

    await waitFor(() => expect(panel).toHaveTextContent('Alpha chat'))
    const labels = within(panel).getAllByTestId('chat-history-live-project')
    expect(labels).toHaveLength(2)
    expect(labels[0]).toHaveTextContent('alpha')
    // The count was noise next to the folder name; the header now keeps only
    // the name and reveals its one action on hover.
    expect(labels[0]).not.toHaveTextContent('个会话')
    expect(within(labels[0]).getByTestId('chat-history-project-new')).toHaveAttribute(
      'aria-label',
      '在 alpha 中新建会话',
    )
    expect(labels[1]).toHaveTextContent('beta')
  })

  it('folds a live project folder from its header and restores its conversations', async () => {
    installHost()
    const panel = await openHistory()
    await waitFor(() => expect(panel).toHaveTextContent('Alpha chat'))

    const alpha = within(panel)
      .getAllByTestId('chat-history-live-project')
      .find((label) => label.getAttribute('data-project-path') === 'D:////work////alpha') as HTMLElement
    const toggle = within(alpha).getByTestId('chat-history-project-toggle')
    expect(toggle).toHaveAttribute('aria-expanded', 'true')

    await userEvent.click(toggle)
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(within(panel).queryByText('Alpha chat')).toBeNull()
    // Folding one folder leaves the other project and its rows alone.
    expect(within(panel).getByText('Beta chat')).toBeInTheDocument()
    expect(JSON.parse(window.localStorage.getItem('anvil.chat.collapsedProjects') ?? '[]')).toContain(
      'D:////work////alpha',
    )

    await userEvent.click(toggle)
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
    expect(within(panel).getByText('Alpha chat')).toBeInTheDocument()
  })

  it('opens a new conversation in a project from its right-click menu', async () => {
    installHost()
    const panel = await openHistory()
    const alpha = within(panel)
      .getAllByTestId('chat-history-live-project')
      .find((label) => label.getAttribute('data-project-path') === 'D:////work////alpha') as HTMLElement
    fireEvent.contextMenu(alpha)
    const menu = await screen.findByTestId('chat-history-project-menu')
    expect(menu).toHaveTextContent('新建对话')
    await userEvent.click(within(menu).getByTestId('chat-history-project-menu-new'))
    await waitFor(() =>
      expect(screen.getByTestId('chat-project-trigger')).toHaveTextContent('alpha'),
    )
  })

  it('opens the same row menu from the conversation title right-click', async () => {
    installHost()
    const panel = await openHistory()
    await waitFor(() => expect(panel).toHaveTextContent('Alpha chat'))
    const title = within(panel).getByText('Alpha chat')
    fireEvent.contextMenu(title)
    const menu = await screen.findByTestId('chat-history-action-menu')
    expect(menu).toHaveTextContent('分支会话')
    expect(menu).toHaveTextContent('删除')
  })

  it('starts a new conversation in the project whose + was clicked', async () => {
    installHost()
    const panel = await openHistory()

    const alpha = within(panel)
      .getAllByTestId('chat-history-live-project')
      .find((label) => label.getAttribute('data-project-path') === 'D:////work////alpha')
    expect(alpha).toBeTruthy()
    await userEvent.click(within(alpha as HTMLElement).getByTestId('chat-history-project-new'))

    // A new chat is a state of the chat page; its project chip carries the
    // folder that was clicked, so the next send is filed there.
    await waitFor(() =>
      expect(screen.getByTestId('chat-project-trigger')).toHaveTextContent('alpha'),
    )
  })

  it('lists stored sessions in the shell sidebar and opens one from there', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())

    // The sidebar is the history the user sees without opening a drawer. It
    // used to be rendered with sample data only, so a real conversation never
    // showed up there.
    const panel = screen.getByTestId('chat-history')
    await waitFor(() => expect(within(panel).getByText('Alpha chat')).toBeInTheDocument())
    expect(within(panel).getByText('Beta chat')).toBeInTheDocument()

    await userEvent.click(within(panel).getByText('Alpha chat'))
    await waitFor(() => expect(host.args('session_detail')).toMatchObject({ sessionId: 'pi-a' }))
  })

  it('re-reads the list after a turn so the sidebar gains the new session', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    const before = host.calls.filter((call) => call === 'session_list').length

    const composer = screen.getByTestId('chat-composer')
    await userEvent.type(composer, 'hi')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() =>
      expect(host.calls.filter((call) => call === 'session_list').length).toBeGreaterThan(before),
    )
  })

  it('branches and compacts a session from its row menu', async () => {
    const host = installHost()
    const panel = await openHistory()
    await waitFor(() => expect(panel).toHaveTextContent('Alpha chat'))

    const row = within(panel)
      .getByText('Alpha chat')
      .closest('.chat-history-row')
    expect(row).not.toBeNull()
    await userEvent.click(within(row as HTMLElement).getByLabelText('会话操作'))
    await userEvent.click(within(screen.getByTestId('chat-history-action-menu')).getByText('分支会话'))
    await waitFor(() => expect(host.calls).toContain('session_fork'))
    expect(host.args('session_fork')).toMatchObject({ sessionId: 'pi-a' })

    // The branch is selected by the host's reply, and the panel stays usable.
    await waitFor(() => expect(host.calls).toContain('session_detail'))
    await userEvent.click(within(row as HTMLElement).getByLabelText('会话操作'))
    await userEvent.click(within(screen.getByTestId('chat-history-action-menu')).getByText('压缩上下文'))
    await waitFor(() => expect(host.calls).toContain('session_compact'))
    // The last exchange stays verbatim. It used to be six, which on a short
    // conversation is "nothing to compact" — the action did nothing and said
    // nothing, so it read as broken.
    expect(host.args('session_compact')).toMatchObject({ sessionId: 'pi-a', keepLast: 2 })
  })
})

function installToolHost(options: {
  fail?: boolean
  thinking?: boolean
  /** Two reasoning bursts with a tool call between them. */
  interleave?: boolean
  answer?: string
} = {}): Host {
  const calls: string[] = []
  const lastArgs = new Map<string, unknown>()
  let polls = 0
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (args) lastArgs.set(command, args)
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalogSnapshot(false)
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_open') return { ...summary(), messageCount: 0 }
      if (command === 'session_events') {
        // Serve the batch to a poll that starts from the beginning of the
        // ledger, not to "the first call": a poll left over from a previous
        // test must not swallow this test's batch.
        polls += 1
        const after = Number((args as { afterSeq?: number } | undefined)?.afterSeq ?? 0)
        if (after > 0) return []
        if (options.interleave) {
          // Text, reasoning, a tool call, then more text: the order a real turn
          // produces when the model narrates before and after acting.
          return [
            event(1, 'turn_started', { prompt: 'run it' }),
            event(2, 'text_delta', { delta: '先说明一下。' }),
            event(3, 'thinking', { delta: '看看目录' }),
            event(4, 'tool_call', { tool: 'command', args: 'echo anvil' }),
            event(5, 'tool_result', { tool: 'command', ok: true, output: 'anvil' }),
            event(6, 'text_delta', { delta: '结论是用 start.bat 启动。' }),
            // The shape pi really writes: `input`/`output`, no `inputTokens`.
            event(7, 'usage', { usage: { input: 1200, output: 80, cacheRead: 0, totalTokens: 1280 } }),
          ]
        }
        return [
          event(1, 'turn_started', { prompt: 'run it' }),
          event(2, 'tool_call', { tool: 'command', args: 'echo anvil' }),
          event(3, 'tool_result', { tool: 'command', ok: true, output: 'anvil' }),
          {
            sessionId: 'pi-1',
            runId: 'pi-1:r1',
            seq: 4,
            kind: 'approval_request' as const,
            at: '2026-11-13T00:00:00Z',
            payload: {
              id: 'pi-1:a1-0',
              sessionId: 'pi-1',
              runId: 'pi-1:r1',
              kind: 'read_outside_project',
              title: '读取项目之外的路径',
              detail: 'D:/outside/notes.txt',
              createdAt: '2026-11-13T00:00:00Z',
            },
          },
          ...(options.thinking
            ? [event(5, 'thinking', { delta: '先读文件再回答' })]
            : []),
        ]
      }
      if (command === 'session_send') {
        await new Promise((resolve) => setTimeout(resolve, 600))
        if (options.fail) {
          return {
            runId: 'pi-1:r1',
            status: 'failed',
            error: 'gateway unavailable',
            eventCount: 4,
          }
        }
        return { runId: 'pi-1:r1', status: 'completed', eventCount: 4 }
      }
      if (command === 'session_abort') return true
      if (command === 'session_detail') return detail(options.answer ?? 'done')
      if (command === 'session_approve') return null
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return { calls, aborted: () => false, args: (command) => lastArgs.get(command) }
}

/** Host whose poll stops before the turn's tail is written, like the real one. */
function installReplayHost(): Host {
  const calls: string[] = []
  const lastArgs = new Map<string, unknown>()
  let turns = 0
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (args) lastArgs.set(command, args)
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalogSnapshot(false)
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_open') return { ...summary(), messageCount: 0 }
      if (command === 'session_events') {
        // Turn one's rows only become readable after the turn resolved, which
        // is what a poll that stops with the turn leaves behind.
        if (turns === 0) return []
        return [event(1, 'text_delta', { delta: '第一轮的回答' })]
      }
      if (command === 'session_send') {
        const turn = turns
        turns += 1
        await new Promise((resolve) => setTimeout(resolve, turn === 0 ? 40 : 500))
        return { runId: `pi-1:r${turn + 1}`, status: 'completed', eventCount: 1 }
      }
      if (command === 'session_abort') return true
      if (command === 'session_detail') return detail(turns >= 2 ? '第二轮的回答' : '第一轮的回答')
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return { calls, aborted: () => false, args: (command) => lastArgs.get(command) }
}

describe('each turn only shows its own output', () => {
  it('does not replay the previous answer into the next turn', async () => {
    const host = installReplayHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const send = async (text: string) => {
      const composer = screen.getByTestId('chat-composer')
      await waitFor(() => expect(composer).not.toBeDisabled())
      await userEvent.clear(composer)
      await userEvent.type(composer, text)
      await userEvent.click(screen.getByTestId('chat-send'))
    }

    await send('first')
    await waitFor(() =>
      expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('第一轮的回答'),
    )

    await send('second')
    await screen.findByTestId('chat-message-streaming')
    // Turn one's rows are readable in the ledger now, and every poll serves them
    // again. Wait for the polls themselves rather than for 320 ms of wall clock:
    // the assertion means "several reads happened and none of them replayed turn
    // one", which stays true on a loaded host only if the wait tracks the reads.
    const reads = () => host.calls.filter((call) => call === 'session_events').length
    const readsBefore = reads()
    await waitFor(() => expect(reads()).toBeGreaterThanOrEqual(readsBefore + 2))
    // Re-queried: the bubble that must not carry turn one's words is the one on
    // screen now, not a node captured before the polls ran.
    const streaming = screen.getByTestId('chat-message-streaming')
    expect(within(streaming).queryByText(/第一轮的回答/)).toBeNull()

    // Let the turn finish: a poll still running after the test would read the
    // *next* test's host and eat its first batch.
    await waitFor(
      () => expect(screen.queryByTestId('chat-message-streaming')).toBeNull(),
      { timeout: 4000 },
    )
  })
})

describe('chat context and approvals', () => {
  async function sendOnce(text: string) {
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, text)
    await userEvent.click(screen.getByTestId('chat-send'))
  }

  it('runs a new conversation in the workspace chosen in the project dialog', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    // The chip is the way in: it names the directory the next turn will use.
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)

    const current = await screen.findByTestId('workspace-current')
    expect(current).toHaveTextContent('默认工作区')

    const rows = screen.getAllByTestId('workspace-option')
    const alpha = rows.find((row) => (row.dataset.path ?? '').includes('alpha'))
    expect(alpha).toBeDefined()
    await userEvent.click(alpha!)
    await waitFor(() => expect(trigger).toHaveTextContent('alpha'))
    // A successful switch closes the dialog so the chip shows the new project.
    await waitFor(() => expect(screen.queryByTestId('workspace-current')).toBeNull())

    await sendOnce('hello')

    // The directory travels with the session: this is what puts the
    // conversation under that project in the sidebar.
    await waitFor(() => expect(host.args('session_open')).toMatchObject({ cwd: alpha!.dataset.path }))
  })

  it('detaches the project from the next conversation without touching the folder', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const chip = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(chip).not.toBeDisabled())
    expect(chip).toHaveTextContent('默认工作区')

    await userEvent.click(screen.getByTestId('chat-project-detach'))

    // The chip goes back to "no project"; nothing on disk is asked about.
    await waitFor(() => expect(chip).toHaveTextContent('无项目'))
    expect(screen.getByTestId('chat-toast')).toHaveTextContent('已取消项目关联')
    expect(host.calls).not.toContain('workspace_pick')
    expect(host.calls).not.toContain('workspace_pick_file')

    await sendOnce('hello')
    // A conversation without a project runs in its own directory: the host is
    // told nothing rather than told to use the default workspace.
    await waitFor(() => {
      const open = host.args('session_open') as { cwd?: string } | undefined
      expect(open?.cwd ?? '').toBe('')
    })
  })

  it('keeps the project chip off an open conversation and detaches from the history row', async () => {
    const host = installHost()
    window.localStorage.setItem('anvil.chat.session', 'pi-a')
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    // The conversation is filed under a project, but the composer belongs to
    // the conversation: the chip is the blank page's, not a per-turn label.
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    expect(screen.queryByTestId('chat-project-trigger')).toBeNull()
    expect(screen.queryByTestId('chat-project-bound')).toBeNull()

    // Changing the grouping lives on the row that shows it.
    await userEvent.click(screen.getByTestId('chat-history-actions-pi-a'))
    const menu = await screen.findByTestId('chat-history-action-menu')
    await userEvent.click(within(menu).getByText('取消项目'))

    // Only the grouping key changes; the conversation stays where it is.
    await waitFor(() =>
      expect(host.args('session_set_project')).toMatchObject({ path: '' }),
    )
    expect(await screen.findByTestId('chat-history-notice')).toHaveTextContent('已取消项目关联')
  })

  it('turns the browse button into a real folder pick and switches to it', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)

    await userEvent.click(screen.getByTestId('workspace-browse'))
    await waitFor(() => expect(host.calls).toContain('workspace_pick'))
    await waitFor(() => expect(trigger).toHaveTextContent('folder'))
  })

  it('dismisses the inline new-project field when clicking outside it', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)

    const toggle = screen.getByTestId('workspace-new')
    expect(screen.queryByTestId('workspace-name')).toBeNull()
    await userEvent.click(toggle)
    expect(screen.getByTestId('workspace-name')).toBeTruthy()
    expect(toggle.getAttribute('aria-expanded')).toBe('true')

    // A pointer press on other dialog content closes just the popover.
    await userEvent.click(screen.getByTestId('workspace-current'))
    expect(screen.queryByTestId('workspace-name')).toBeNull()
    expect(toggle.getAttribute('aria-expanded')).toBe('false')
  })

  it('creates a project from the inline field and switches to it', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)

    await userEvent.click(screen.getByTestId('workspace-new'))
    const input = screen.getByTestId('workspace-name')
    await userEvent.type(input, 'demo{Enter}')
    await waitFor(() => expect(host.calls).toContain('workspace_create'))
    expect(host.args('workspace_create')).toMatchObject({ name: 'demo' })
    await waitFor(() => expect(trigger).toHaveTextContent('demo'))
  })

  it('offers folder and file pickers from the + menu', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)

    await userEvent.click(screen.getByTestId('workspace-new'))
    expect(screen.getByTestId('workspace-add-folder')).toBeTruthy()
    expect(screen.getByTestId('workspace-add-file')).toBeTruthy()

    await userEvent.click(screen.getByTestId('workspace-add-file'))
    await waitFor(() => expect(host.calls).toContain('workspace_pick_file'))
    // The parent directory of the chosen file becomes the workspace.
    await waitFor(() => expect(trigger).toHaveTextContent('folder'))
    await waitFor(() => expect(screen.queryByTestId('workspace-current')).toBeNull())
  })

  it('closes the project dialog when the backdrop is pressed', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)
    expect(screen.getByTestId('workspace-current')).toBeTruthy()

    const backdrop = document.querySelector('.chat-backdrop') as HTMLElement
    await userEvent.click(backdrop)
    await waitFor(() => expect(screen.queryByTestId('workspace-current')).toBeNull())
  })

  it('removes a workspace binding after explaining that local files stay', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)

    const alphaRow = (await screen.findAllByTestId('workspace-option-row')).find((row) =>
      (row.dataset.path ?? '').includes('alpha'),
    )
    expect(alphaRow).toBeDefined()
    await userEvent.click(within(alphaRow!).getByTestId('workspace-delete'))

    const confirm = await screen.findByRole('alertdialog')
    expect(confirm).toHaveTextContent('不会删除本地文件')
    await userEvent.click(within(confirm).getByTestId('workspace-delete-confirm'))

    await waitFor(() => expect(host.calls).toContain('session_unbind_project'))
    expect(String((host.args('session_unbind_project') as { path?: string }).path)).toContain(
      'alpha',
    )
    await waitFor(() => {
      expect(
        screen
          .queryAllByTestId('workspace-option')
          .some((row) => (row.dataset.path ?? '').includes('alpha')),
      ).toBe(false)
    })
    expect(screen.queryByRole('alertdialog')).toBeNull()
  })

  it('can promote the current directory to the default workspace', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = await screen.findByTestId('chat-project-trigger')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)

    const rows = screen.getAllByTestId('workspace-option')
    const alpha = rows.find((row) => (row.dataset.path ?? '').includes('alpha'))
    await userEvent.click(alpha!)
    await waitFor(() => expect(screen.queryByTestId('workspace-current')).toBeNull())

    await userEvent.click(trigger)
    const setDefault = await screen.findByTestId('workspace-set-default')
    await userEvent.click(setDefault)
    await waitFor(() => expect(host.calls).toContain('workspace_ensure'))
    // The chip shows the "default" label now; the chosen directory is persisted.
    await waitFor(() =>
      expect(window.localStorage.getItem('anvil.chat.defaultWorkspace')).toBe(alpha!.dataset.path),
    )
    await waitFor(() => expect(trigger).toHaveTextContent('默认工作区'))
  })

  it('offers project files for @ and sends the chosen ones as context', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    // A session has to exist before the host knows which project to list.
    await sendOnce('first turn')
    await waitFor(() => expect(host.calls).toContain('session_detail'))

    const composer = screen.getByTestId('chat-composer')
    await userEvent.clear(composer)
    await userEvent.type(composer, 'look at @')
    await waitFor(() => expect(host.calls).toContain('session_context_list'))
    const entries = await screen.findAllByTestId('chat-mention-entry')
    expect(entries).toHaveLength(2)
    await userEvent.click(entries[0])

    // The chip shows the display token and the real name; the draft replaces
    // the `@query` with a referencable placeholder.
    await waitFor(() => expect(screen.getByTestId('chat-attachments')).toHaveTextContent('src/main.rs'))
    expect(screen.getByTestId('chat-attachments')).toHaveTextContent('[文件1]')
    expect(composer).toHaveValue('look at [文件1] ')

    await userEvent.type(composer, 'this file')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(host.args('session_send')).toMatchObject({
      text: 'look at [文件1] this file',
      context: [
        { kind: 'file', path: 'D:/work/alpha/src/main.rs', label: '[文件1]' },
      ],
    }))
  })

  it('renders a tool card and answers the approval card from the live stream', async () => {
    // The timeline is off by default; this case explicitly opts in.
    window.localStorage.setItem('anvil.chat.showTimeline', '1')
    const host = installToolHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')

    // The live turn now has the prototype's stage list, derived from the same
    // ledger events rather than from invented reasoning text.
    const timeline = await screen.findByTestId('chat-thinking')
    expect(timeline).toHaveTextContent('本轮执行过程')
    expect(timeline).toHaveTextContent('调用工具 command')

    const tool = await screen.findByTestId('chat-live-tool')
    expect(tool).toHaveAttribute('data-status', 'ok')
    expect(tool).toHaveTextContent('echo anvil')

    const card = await screen.findByTestId('chat-approval')
    expect(card).toHaveTextContent('读取项目之外的路径')
    expect(card).toHaveTextContent('D:/outside/notes.txt')

    await userEvent.click(within(card).getByText('允许本次'))
    await waitFor(() => expect(host.calls).toContain('session_approve'))
    expect(host.args('session_approve')).toMatchObject({
      sessionId: 'pi-1',
      approvalId: 'pi-1:a1-0',
      decision: 'allow',
    })
  })

  it('asks before switching to full control, and the control reads as a warning', async () => {
    window.localStorage.removeItem('anvil.chat.permission')
    const host = installToolHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = screen.getByTestId('chat-permission-select')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    // "Medium" is the safe default; "full" is the trust-workspace answer the
    // user picks so a path outside the project stops raising a card.
    expect(trigger).toHaveAttribute('data-value', 'medium')
    expect(trigger.className).not.toContain('is-danger')

    // Only the full row is red — the other three modes stay neutral.
    await userEvent.click(trigger)
    const menu = await screen.findByTestId('chat-permission-menu')
    const rows = within(menu).getAllByRole('option')
    expect(rows.filter((row) => row.className.includes('is-danger')).map((row) => row.dataset.value)).toEqual(['full'])
    await userEvent.keyboard('{Escape}')

    // Picking full raises the warning instead of switching.
    await pickMenu('chat-permission-select', 'chat-permission-menu', 'full')
    const points = await screen.findByTestId('chat-trust-points')
    expect(points).toHaveTextContent('读取工作区之外的路径不再逐次询问')
    expect(trigger).toHaveAttribute('data-value', 'medium')
    expect(window.localStorage.getItem('anvil.chat.permission')).not.toBe('full')

    // Declining leaves the picker where it was.
    await userEvent.click(screen.getByTestId('chat-trust-cancel'))
    await waitFor(() => expect(screen.queryByTestId('chat-trust-points')).toBeNull())
    expect(trigger).toHaveAttribute('data-value', 'medium')

    // Confirming switches, and only the trigger turns red from then on.
    await pickMenu('chat-permission-select', 'chat-permission-menu', 'full')
    await userEvent.click(await screen.findByTestId('chat-trust-confirm'))
    await waitFor(() => expect(trigger).toHaveAttribute('data-value', 'full'))
    expect(window.localStorage.getItem('anvil.chat.permission')).toBe('full')
    expect(trigger.className).toContain('is-danger')

    await sendOnce('run it')
    await waitFor(() =>
      expect(host.args('session_send')).toMatchObject({ permission: 'full' }),
    )
  })

  it('sends the chosen thinking level with the turn, labelled as pi labels it', async () => {
    window.localStorage.removeItem('anvil.chat.thinking')
    const host = installToolHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const trigger = screen.getByTestId('chat-thinking-select')
    await waitFor(() => expect(trigger).not.toBeDisabled())
    expect(trigger).toHaveAttribute('data-value', 'medium')
    // The picker shows the runtime's own flag values: a translated label would
    // hide what `--thinking` was actually told.
    await userEvent.click(trigger)
    const menu = await screen.findByTestId('chat-thinking-menu')
    const xhigh = within(menu).getAllByRole('option').find((row) => row.dataset.value === 'xhigh')
    expect(xhigh).toHaveTextContent('Extra high')
    await userEvent.click(xhigh!)
    expect(window.localStorage.getItem('anvil.chat.thinking')).toBe('xhigh')

    await sendOnce('run it')
    await waitFor(() =>
      expect(host.args('session_send')).toMatchObject({ thinking: 'xhigh' }),
    )
  })

  it('no longer offers to save the composer model as an agent', async () => {
    installToolHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    // The composer is live (its model picker is populated) yet the save-agent
    // control is gone: a binding is made on the agents page now.
    await waitFor(() => expect(screen.getByTestId('chat-model-select')).not.toBeDisabled())
    expect(screen.queryByTestId('chat-save-agent')).toBeNull()
  })

  it('sends deny and cancel from the approval card, and the card goes away', async () => {
    // Both buttons must reach the host as their own decision; a card whose
    // "取消" quietly sends "allow" would be worse than no card at all.
    for (const [label, decision] of [
      ['拒绝', 'deny'],
      ['取消发送', 'cancel'],
    ] as const) {
      cleanup()
      const host = installToolHost()
      render(
        <MemoryRouter initialEntries={['/chat']}>
          <AppRoutes />
        </MemoryRouter>,
      )
      await sendOnce('run it')
      const card = await screen.findByTestId('chat-approval')
      await userEvent.click(within(card).getByText(label))
      await waitFor(() =>
        expect(host.args('session_approve')).toMatchObject({
          sessionId: 'pi-1',
          approvalId: 'pi-1:a1-0',
          decision,
        }),
      )
      await waitFor(() => expect(screen.queryByTestId('chat-approval')).toBeNull())
    }
  })

  it('answers the approval card from the keyboard and calls the host once', async () => {
    // Same card, same decisions, no pointer: a focused control must carry the
    // decision for people who never touch the mouse.
    for (const [label, decision, key] of [
      ['允许本次', 'allow', '{Enter}'],
      ['拒绝', 'deny', '{ }'],
    ] as const) {
      cleanup()
      const host = installToolHost()
      render(
        <MemoryRouter initialEntries={['/chat']}>
          <AppRoutes />
        </MemoryRouter>,
      )
      await sendOnce('run it')
      const card = await screen.findByTestId('chat-approval')
      const button = within(card).getByRole('button', { name: label })
      button.focus()
      expect(button).toHaveFocus()
      await userEvent.keyboard(key)
      await waitFor(() =>
        expect(host.args('session_approve')).toMatchObject({
          sessionId: 'pi-1',
          approvalId: 'pi-1:a1-0',
          decision,
        }),
      )
      expect(host.calls.filter((call) => call === 'session_approve')).toHaveLength(1)
      await waitFor(() => expect(screen.queryByTestId('chat-approval')).toBeNull())
    }
  })

  it('settles a stop that races the turn finishing, without a stale approval card', async () => {
    // The reader presses 停止 while the host is already finishing the turn. The
    // page must end on one settled transcript: one send, one abort, no card
    // left up asking a question the run can no longer answer.
    const host = installToolHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')
    const card = await screen.findByTestId('chat-approval')
    const action = screen.getByTestId('chat-send')
    await waitFor(() => expect(action).toHaveAttribute('data-mode', 'stop'))
    await userEvent.click(action)

    await waitFor(() =>
      expect(host.calls.filter((call) => call === 'session_abort')).toHaveLength(1),
    )
    // The host reports the turn as completed while the page is settling: the
    // card belongs to a run that is over, so it goes away either way.
    await waitFor(() => expect(screen.queryByTestId('chat-approval')).toBeNull(), {
      timeout: 4000,
    })
    await waitFor(() => expect(screen.getByTestId('chat-send')).toHaveAttribute('data-mode', 'send'))
    expect(card).not.toBeInTheDocument()
    expect(host.calls.filter((call) => call === 'session_send')).toHaveLength(1)
    expect(host.calls.filter((call) => call === 'session_approve')).toHaveLength(0)
  })

  it('drops the approval card once the turn has already failed', async () => {
    installToolHost({ fail: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')
    // The ledger still carries the approval_request, but the run is over and
    // the host dropped the question: leaving the card up is what makes "allow"
    // look like a button that does nothing.
    await screen.findByTestId('chat-live-failure')
    expect(screen.queryByTestId('chat-approval')).toBeNull()
  })

  it('shows a retryable state card instead of an endless generating bubble', async () => {
    const host = installToolHost({ fail: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')

    const card = await screen.findByTestId('chat-live-failure')
    expect(card).toHaveTextContent('gateway unavailable')
    expect(screen.queryByTestId('chat-message-streaming')).toBeNull()

    await userEvent.click(within(card).getByText('重试'))
    await waitFor(() => {
      expect(host.calls.filter((call) => call === 'session_send')).toHaveLength(2)
    })
  })
  it('offers installed skills in @ and sends the chosen one as skill context', async () => {
    const host = installInventoryHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    // A session must exist before the composer resolves its runtime.
    await sendOnce('first turn')
    await waitFor(() => expect(host.calls).toContain('session_send'))

    const composer = screen.getByTestId('chat-composer')
    await userEvent.clear(composer)
    await userEvent.type(composer, '@code')
    await waitFor(() =>
      expect(
        screen.getAllByTestId('chat-mention-entry').some(
          (entry) => entry.getAttribute('data-mention-kind') === 'skill',
        ),
      ).toBe(true),
    )
    const skill = screen
      .getAllByTestId('chat-mention-entry')
      .find((entry) => entry.getAttribute('data-mention-kind') === 'skill')
    expect(skill).toBeTruthy()
    await userEvent.click(skill as HTMLElement)

    // The skill is part of the draft itself now, not a chip above the field.
    expect(screen.queryByTestId('chat-attachments')).toBeNull()
    expect(composer).toHaveValue('@code-review ')
    expect(document.querySelector('.chat-inline-skill')).toHaveTextContent('@code-review')

    await userEvent.type(composer, 'review this')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() =>
      expect(host.args('session_send')).toMatchObject({
        text: '@code-review review this',
        context: [{ kind: 'skill', path: SKILL_PATH, label: 'code-review' }],
      }),
    )
  })

  it('opens the slash palette with commands and skills, then filters it', async () => {
    const host = installInventoryHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('first turn')
    await waitFor(() => expect(host.calls).toContain('session_send'))

    const composer = screen.getByTestId('chat-composer')
    await userEvent.clear(composer)
    await userEvent.type(composer, '/')
    const entries = await screen.findAllByTestId('chat-mention-entry')
    const kinds = entries.map((entry) => entry.getAttribute('data-mention-kind'))
    // The conversation's own commands lead, the runtime's skills follow, and a
    // project file never joins this list.
    expect(kinds[0]).toBe('command')
    expect(kinds).toContain('skill')
    expect(kinds.every((kind) => kind === 'command' || kind === 'skill')).toBe(true)
    const names = entries.map((entry) => entry.querySelector('.chat-mention-name')?.textContent)
    expect(names).toContain('/compact')
    expect(names).toContain('/new')
    expect(screen.getByRole('listbox', { name: '命令与 Skill' })).toHaveAttribute('data-mode', 'slash')
    expect(host.calls).not.toContain('session_context_list')

    await userEvent.type(composer, 'zzz')
    await waitFor(() =>
      expect(screen.getByTestId('chat-mention-empty')).toHaveTextContent('没有匹配的命令或 Skill'),
    )
  })

  it('runs /compact from the draft and shows the compaction card', async () => {
    const host = installInventoryHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('first turn')
    // A command typed while the previous turn still runs is not submitted, so
    // wait for the bubble to settle before issuing it. Sending is not the same
    // as finishing: this test used to race the turn it had just started.
    await waitFor(() => expect(screen.queryByTestId('chat-message-streaming')).toBeNull())
    const composer = screen.getByTestId('chat-composer')
    await userEvent.clear(composer)

    // Picking the command from `/` inserts it; the reader then presses Enter.
    await userEvent.type(composer, '/comp')
    const entry = await screen.findByTestId('chat-mention-entry')
    expect(entry.querySelector('.chat-mention-name')).toHaveTextContent('/compact')
    await userEvent.tab()
    expect(composer).toHaveValue('/compact ')
    await userEvent.type(composer, 'keep the API notes')
    await userEvent.keyboard('{Enter}')

    await waitFor(() =>
      expect(host.args('session_compact')).toMatchObject({
        keepLast: 2,
        instructions: 'keep the API notes',
      }),
    )
    expect(composer).toHaveValue('')
  })

  it('accepts a / skill with Tab and drops the slash token', async () => {
    installInventoryHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('first turn')
    // A command typed while the previous turn still runs is not submitted, so
    // wait for the bubble to settle before issuing it. Sending is not the same
    // as finishing: this test used to race the turn it had just started.
    await waitFor(() => expect(screen.queryByTestId('chat-message-streaming')).toBeNull())
    const composer = screen.getByTestId('chat-composer')
    await userEvent.clear(composer)
    await userEvent.type(composer, '/code')

    const entry = await screen.findByTestId('chat-mention-entry')
    expect(entry).toHaveAttribute('aria-selected', 'true')
    await userEvent.tab()

    expect(composer).toHaveValue('@code-review ')
    expect(screen.queryByTestId('chat-attachments')).toBeNull()
    expect(screen.queryByTestId('chat-mention-entry')).toBeNull()
    // The skill is still one inline reference in the draft. Its count used to
    // print in a "上下文 N" button; that button is now the context-window ring.
    expect(document.querySelector('.chat-inline-skill')).not.toBeNull()

    // One Backspace from just after the block removes the name and its space.
    await userEvent.keyboard('{Backspace}')
    await waitFor(() => expect(composer).toHaveValue(''))
    expect(document.querySelector('.chat-inline-skill')).toBeNull()
  })

  it('refuses typing inside an inline skill block', async () => {
    installInventoryHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('first turn')
    // A command typed while the previous turn still runs is not submitted, so
    // wait for the bubble to settle before issuing it. Sending is not the same
    // as finishing: this test used to race the turn it had just started.
    await waitFor(() => expect(screen.queryByTestId('chat-message-streaming')).toBeNull())
    const composer = screen.getByTestId('chat-composer')
    await userEvent.clear(composer)
    await userEvent.type(composer, '/code')
    await userEvent.tab()
    expect(composer).toHaveValue('@code-review ')
    expect(document.querySelector('.chat-inline-skill')).toHaveAttribute('data-skill', 'code-review')

    // An edit that lands inside the name is refused: the chip can never be
    // renamed into a different skill by accident.
    ;(composer as HTMLTextAreaElement).setSelectionRange(4, 4)
    fireEvent.input(composer, { target: { value: '@coxxde-review ' } })
    expect(composer).toHaveValue('@code-review ')
  })

  it('moves the / cursor with the arrow keys before accepting it', async () => {
    installInventoryHost([
      { runtimeId: 'codex', name: 'release-notes', path: 'D:/skills/release-notes.md' },
    ])
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('first turn')
    // A command typed while the previous turn still runs is not submitted, so
    // wait for the bubble to settle before issuing it. Sending is not the same
    // as finishing: this test used to race the turn it had just started.
    await waitFor(() => expect(screen.queryByTestId('chat-message-streaming')).toBeNull())
    const composer = screen.getByTestId('chat-composer')
    await userEvent.clear(composer)
    await userEvent.type(composer, '/')

    const entries = await screen.findAllByTestId('chat-mention-entry')
    // Commands lead, then the skills; the last row is the codex skill, which
    // sorts after the running runtime's own.
    expect(entries[0]).toHaveAttribute('aria-selected', 'true')
    expect(entries[0]).toHaveAttribute('data-mention-kind', 'command')
    for (let step = 1; step < entries.length; step += 1) {
      await userEvent.keyboard('{ArrowDown}')
    }
    const rows = screen.getAllByTestId('chat-mention-entry')
    expect(rows[rows.length - 1]).toHaveAttribute('aria-selected', 'true')
    expect(rows[rows.length - 1]).toHaveAttribute('data-mention-kind', 'skill')

    await userEvent.tab()
    expect(composer).toHaveValue('@release-notes ')
  })

  it('the + drawer skill entry opens a skill-only picker', async () => {
    installInventoryHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-composer-plus'))
    await userEvent.click(screen.getByTestId('chat-add-skill'))
    expect(composer).toHaveValue('@')
    const entries = await screen.findAllByTestId('chat-mention-entry')
    expect(entries.length).toBeGreaterThan(0)
    expect(entries.every((entry) => entry.getAttribute('data-mention-kind') === 'skill')).toBe(true)
  })

  it('the + drawer picks a file and attaches it as context', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-composer-plus'))

    const fileButton = screen.getByTestId('chat-add-file')
    expect(fileButton).not.toBeDisabled()

    await userEvent.click(fileButton)
    await waitFor(() => expect(host.calls).toContain('workspace_pick_files'))
    await waitFor(() => expect(screen.queryByTestId('chat-attachment-drawer')).toBeNull())
    const chips = screen.getByTestId('chat-attachments')
    expect(chips).toHaveTextContent('spec.txt')
    // Multi-select: the dialog returned two paths and both became chips.
    expect(chips).toHaveTextContent('plan.md')
  })

  it('shows the attachments on the bubble while the turn is still running', async () => {
    const host = installHost({ hangSend: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-composer-plus'))
    await userEvent.click(screen.getByTestId('chat-add-file'))
    await waitFor(() => expect(screen.getByTestId('chat-attachments')).toHaveTextContent('spec.txt'))

    await userEvent.type(composer, 'read them')
    await userEvent.keyboard('{Enter}')

    // The host never answers, so nothing was read back: these chips can only be
    // the ones the composer handed to the turn.
    const bubble = await screen.findByTestId('chat-message-user')
    expect(bubble).toHaveTextContent('read them')
    const chips = await screen.findByTestId('chat-context-chips')
    expect(chips).toHaveTextContent('spec.txt')
    expect(chips).toHaveTextContent('plan.md')
    expect(host.calls).toContain('session_send')
  })

  it('settles the turn even when the warm rail read never answers', async () => {
    installHost({
      hangSend: true,
      terminalInLedger: true,
      hangRail: true,
      terminalAfterMs: 650,
    })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = await screen.findByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'hello')
    await userEvent.keyboard('{Enter}')
    await waitFor(() => expect(screen.getByTestId('chat-message-streaming')).toBeInTheDocument())
    // The rail read starts at 400ms and hangs; the terminal row lands at
    // 650ms. Running must clear without waiting for the wedged rail IPC.
    await waitFor(() => expect(screen.queryByTestId('chat-message-streaming')).toBeNull(), {
      timeout: 4000,
    })
    expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('ok')
    expect(screen.getByTestId('chat-send')).toHaveAttribute('data-mode', 'send')
  })

  it('clears a running turn when its terminal event lands before session_send answers', async () => {
    installHost({ hangSend: true, terminalInLedger: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = await screen.findByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'hello')
    await userEvent.keyboard('{Enter}')

    // The host command is still pending, but the ledger already says the turn
    // completed. The page must follow the ledger: no permanent live bubble and
    // the composer usable for the next message.
    await waitFor(() => expect(screen.queryByTestId('chat-message-streaming')).toBeNull())
    expect(screen.getByTestId('chat-composer')).not.toBeDisabled()
  })

  it('clears the composer attachments once the turn carries them', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-composer-plus'))
    await userEvent.click(screen.getByTestId('chat-add-file'))
    await waitFor(() => expect(screen.getByTestId('chat-attachments')).toHaveTextContent('spec.txt'))

    await userEvent.type(composer, 'read them')
    await userEvent.keyboard('{Enter}')

    await waitFor(() =>
      expect(host.args('session_send')).toMatchObject({
        context: [
          { kind: 'file', path: 'D:/picked/folder/spec.txt' },
          { kind: 'file', path: 'D:/picked/folder/plan.md' },
        ],
      }),
    )
    // The chips belonged to the turn that just started, so they leave the field
    // with it: the transcript keeps the record.
    await waitFor(() => expect(screen.queryByTestId('chat-attachments')).toBeNull())
  })

  it('the + drawer attaches a picked folder too', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-composer-plus'))

    const dirButton = screen.getByTestId('chat-add-dir')
    expect(dirButton).not.toBeDisabled()

    await userEvent.click(dirButton)
    await waitFor(() => expect(host.calls).toContain('workspace_pick'))
    await waitFor(() => expect(screen.queryByTestId('chat-attachment-drawer')).toBeNull())
    expect(screen.getByTestId('chat-attachments')).toHaveTextContent('folder')
  })

  it('the + drawer dismisses when pressing outside it', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-composer-plus'))
    expect(screen.getByTestId('chat-attachment-drawer')).toBeTruthy()

    await userEvent.click(screen.getByTestId('chat-thread'))
    expect(screen.queryByTestId('chat-attachment-drawer')).toBeNull()

    // The plus button still toggles it back open.
    await userEvent.click(screen.getByTestId('chat-composer-plus'))
    expect(screen.getByTestId('chat-attachment-drawer')).toBeTruthy()
  })

  it('offers every catalog skill in @ across runtimes, past the old 12-item cap', async () => {
    const extra = Array.from({ length: 14 }, (_, index) => ({
      runtimeId: index % 2 === 0 ? 'pi' : 'codex',
      name: `skill-${String(index).padStart(2, '0')}`,
      path: `D:/skills/skill-${index}.md`,
    }))
    installInventoryHost(extra)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-composer-plus'))
    await userEvent.click(screen.getByTestId('chat-add-skill'))

    const entries = await screen.findAllByTestId('chat-mention-entry')
    expect(entries).toHaveLength(15)
    expect(entries.every((entry) => entry.getAttribute('data-mention-kind') === 'skill')).toBe(true)
    // A codex skill is still selectable while the running runtime is pi.
    expect(screen.getByText('skill-13')).toBeInTheDocument()
  })

  it('keeps streamed reasoning attached above its own answer, still open once settled', async () => {
    installToolHost({ thinking: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')
    const thinking = await screen.findByTestId('chat-live-thinking')
    // While it streams the reasoning is a visible tape, not a collapsed row.
    expect(thinking).toHaveTextContent('正在思考')
    expect(within(thinking).getByTestId('chat-live-thinking-lines')).toHaveTextContent(
      '先读文件再回答',
    )
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toBeInTheDocument())
    // Once the burst is over the rolling ticker leaves, but the reasoning
    // stays as a collapsed row the reader can open.
    const agent = screen.getByTestId('chat-message-agent')
    expect(agent.querySelector('.chat-live-text')).not.toBeNull()
    expect(within(agent).queryByTestId('chat-live-thinking')).toBeNull()
    expect(within(agent).getByTestId('chat-activity-thinking')).toBeInTheDocument()
    expect(screen.queryByTestId('chat-live-thinking')).toBeNull()
    expect(screen.queryByTestId('chat-thinking')).toBeNull()
  })

  it('keeps text, reasoning and tools in the order the turn produced them', async () => {
    installToolHost({ interleave: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')

    // Every kind of output is a block in ledger order. The reasoning burst is
    // live-only, so the settled transcript keeps the two prose blocks and the
    // call between them, in the order they happened.
    const agent = await screen.findByTestId('chat-message-agent')
    const blocks = Array.from(
      agent.querySelectorAll<HTMLElement>(
        '[data-testid="chat-live-thinking"], [data-testid="chat-live-tool"], [data-testid="chat-activity-tool"], [data-testid="chat-activity-summary"], [data-testid="chat-live-text"]',
      ),
    )
    expect(blocks.map((block) => block.dataset.testid)).toEqual([
      'chat-live-text',
      'chat-activity-tool',
      'chat-live-text',
    ])
    expect(blocks[0]).toHaveTextContent('先说明一下')
    expect(blocks[2]).toHaveTextContent('start.bat')
    expect(agent).not.toHaveTextContent('看看目录')
    // The stored message is the same words: it must not be printed twice.
    expect(agent).not.toHaveTextContent('done')

    // Tokens under the answer, with a real output count. The old reader asked
    // for `outputTokens`, which no runtime sends, so output always read zero.
    const usageLine = await within(agent).findByTestId('chat-usage')
    expect(usageLine).toHaveTextContent('用量：输入 1.2k · 输出 80 tokens')
  })

  it('renders the finished answer as markdown in the real chat page', async () => {
    installToolHost({ answer: '# 结论\n\n**已验证** 与 `code`' })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')
    await screen.findByRole('heading', { level: 1, name: '结论' })
    expect(screen.getByText('已验证').tagName).toBe('STRONG')
    expect(screen.getByText('code').tagName).toBe('CODE')
  })

  it('leaves no turn-timeline card after a normal tool turn by default', async () => {
    installToolHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOnce('run it')
    await screen.findByTestId('chat-live-tool')
    expect(screen.queryByTestId('chat-thinking')).toBeNull()
  })

})

describe('chat rail', () => {
  /** A rail view shaped like the host's, with one of everything. */
  function railView(empty = false): RailView {
    if (empty) {
      return {
        turns: [],
        exec: [],
        artifacts: [],
        sources: [],
        references: [],
        subagents: [],
        browser: { state: 'unavailable', reason: 'no local page in this session' },
        outsidePaths: 0,
        empty: true,
      }
    }
    return {
      turns: [
        {
          turn: 1,
          runId: 'pi-1:r1',
          status: 'completed',
          startedAt: '2026-11-13T00:00:00Z',
          endedAt: '2026-11-13T00:00:01Z',
          calls: 1,
        },
      ],
      exec: [
        {
          turn: 1,
          runId: 'pi-1:r1',
          tool: 'write',
          label: 'out/report.md',
          status: 'done',
          seq: 3,
          at: '2026-11-13T00:00:00Z',
        },
      ],
      artifacts: [
        {
          path: 'D:/project/out/report.md',
          relative: 'out/report.md',
          bytes: 2048,
          turn: 1,
          runId: 'pi-1:r1',
          seq: 3,
          touches: 1,
          ext: 'md',
        },
      ],
      sources: [
        {
          number: 1,
          url: 'https://docs.example.com/a',
          host: 'docs.example.com',
          turn: 1,
          runId: 'pi-1:r1',
          origin: 'message',
        },
      ],
      references: [
        {
          path: 'D:/project/src/main.rs',
          label: 'main.rs',
          kind: 'file',
          turn: 1,
          runId: 'pi-1:r1',
          bytes: 1200,
          truncated: false,
          outsideRoot: false,
          touches: 2,
        },
      ],
      subagents: [],
      usage: { input: 240, output: 9, cacheRead: 6912, cacheWrite: 0, cost: 0.5, events: 1 },
      browser: {
        state: 'local',
        reason: '',
        page: { relative: 'out/page.html', sandbox: '', html: '<h1>preview</h1>', bytes: 19 },
      },
      outsidePaths: 1,
      empty: false,
    }
  }

  function installRailHost(
    empty = false,
    patch: (view: RailView) => RailView = (view) => view,
    sessions: unknown[] = [],
  ) {
    const calls: string[] = []
    const lastArgs = new Map<string, unknown>()
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push(command)
        if (args) lastArgs.set(command, args)
        if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
          return catalogSnapshot(false)
        }
        if (command === 'session_list') return { sessions, total: sessions.length }
        if (command === 'session_projects') return []
        if (command === 'session_open') return summary()
        if (command === 'session_events') return []
        if (command === 'session_send') return { runId: 'pi-1:r1', status: 'completed', eventCount: 0 }
        if (command === 'session_detail') return detail('see [1] for details')
        if (command === 'session_rail') return patch(railView(empty))
        if (command === 'session_context_list') return []
        if (command === 'browser_open_path') return 'file:///D:/project/out/report.html'
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    return { calls, args: (command: string) => lastArgs.get(command) }
  }

  async function sendOneTurn() {
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'write the report')
    await userEvent.click(screen.getByTestId('chat-send'))
    // The rail is read after the turn, and the artifact pane is not the tab
    // that opens first: wait for the count it announces, then switch.
    await waitFor(() => expect(screen.getByRole('tab', { name: '输出物 1' })).toBeInTheDocument())
  }

  it('lists real artifacts and sends the reader back to the turn that wrote them', async () => {
    installRailHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await sendOneTurn()

    await userEvent.click(screen.getByRole('tab', { name: '输出物 1' }))
    const row = screen.getByTestId('chat-rail-artifact')
    expect(row).toHaveTextContent('out/report.md')
    expect(row).toHaveTextContent('第 1 轮')
    expect(row).toHaveAttribute('data-turn', '1')

    // The file itself is the button: clicking it opens the preview in place.
    // The small side button is the jump back to the turn that wrote it.
    const turn = document.querySelector('[data-testid="chat-message-agent"][data-run="pi-1:r1"]')
    expect(turn).not.toBeNull()
    await userEvent.click(within(row).getByTestId('chat-rail-artifact-open'))
    // The file opens as a tab of the pane, not as a dialog over the answer it
    // belongs to: the reader keeps both on screen.
    await waitFor(() =>
      expect(within(screen.getByTestId('chat-rail')).getByTestId('file-preview')).toBeInTheDocument(),
    )
    expect(screen.getByRole('tab', { name: '预览' })).toHaveAttribute('aria-selected', 'true')
    await userEvent.click(screen.getByTestId('file-preview-close'))
    await waitFor(() => expect(screen.queryByTestId('file-preview')).toBeNull())
    // Closing goes back to the list the file came from.
    expect(screen.getByRole('tab', { name: '输出物 1' })).toHaveAttribute('aria-selected', 'true')
    // Re-query: the overlay's open/close re-rendered the rail, so the row
    // element captured above belongs to the previous render.
    await userEvent.click(within(screen.getByTestId('chat-rail-artifact')).getByTestId('chat-rail-artifact-return'))
    await waitFor(() => expect(turn).toHaveClass('is-focused'))
  })

  it('opens the shared path menu from an output artifact chip under the answer', async () => {
    const host = installRailHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await sendOneTurn()

    const chip = await screen.findByTestId('chat-message-file')
    expect(chip).toHaveTextContent('out/report.md')
    // Even when text elsewhere in the answer is selected, a right click on the
    // file chip must open only the file menu — never both menus layered.
    const bubble = document.querySelector('.chat-bubble') as HTMLElement | null
    if (bubble?.firstChild) {
      const range = document.createRange()
      range.selectNodeContents(bubble)
      const selection = window.getSelection()
      selection?.removeAllRanges()
      selection?.addRange(range)
    }
    fireEvent.contextMenu(chip)
    expect(screen.queryByTestId('chat-selection-menu')).toBeNull()
    const menu = await screen.findByTestId('chat-file-menu')
    expect(within(menu).getAllByRole('menuitem')).toHaveLength(4)
    await userEvent.click(within(menu).getByTestId('chat-file-menu-reveal'))
    await waitFor(() => expect(host.calls).toContain('path_reveal'))
    expect(host.args('path_reveal')).toMatchObject({ path: 'D:/project/out/report.md' })
  })

  it('opens an HTML artifact in the pane browser instead of the sandboxed preview', async () => {
    const host = installRailHost(false, (view) => ({
      ...view,
      artifacts: view.artifacts.map((artifact) => ({
        ...artifact,
        path: 'D:/project/out/report.html',
        relative: 'out/report.html',
        ext: 'html',
      })),
    }))
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await sendOneTurn()

    await userEvent.click(screen.getByRole('tab', { name: '输出物 1' }))
    await userEvent.click(
      within(screen.getByTestId('chat-rail-artifact')).getByTestId('chat-rail-artifact-open'),
    )

    // A page, not a document: the pane's browser runs the file's own scripts and
    // resolves its relative assets, which the preview pane refuses on purpose.
    expect(host.args('browser_open_path')).toMatchObject({ path: 'D:/project/out/report.html' })
    expect(screen.getByRole('tab', { name: '浏览器' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.queryByTestId('file-preview')).toBeNull()
    await waitFor(() =>
      expect(screen.getByTestId('chat-browser-url')).toHaveValue('file:///D:/project/out/report.html'),
    )
  })

  it('shows execution rows with their turn and the runtime-reported usage', async () => {
    installRailHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await sendOneTurn()

    await userEvent.click(screen.getByRole('tab', { name: '执行' }))
    const row = screen.getByTestId('chat-rail-exec')
    expect(row).toHaveAttribute('data-status', 'done')
    expect(row).toHaveTextContent('write')
    expect(row).toHaveTextContent('out/report.md')
    expect(screen.getByTestId('chat-rail-usage')).toHaveTextContent('$0.5000')
    // Paths outside the project are counted, and say so, instead of appearing
    // as rows the user could click.
    expect(screen.getByTestId('chat-rail-outside')).toHaveTextContent('1 个路径')
  })

  it('turns a [n] marker into the link to the same numbered source', async () => {
    installRailHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await sendOneTurn()

    const cite = await screen.findByTestId('chat-cite')
    expect(cite).toHaveAttribute('data-number', '1')
    // A parent re-render must not detach this button mid-click: the Markdown
    // component map is memoised so the generated DOM survives unrelated reads.
    expect(cite.isConnected).toBe(true)
    fireEvent.click(cite)
    expect(cite.isConnected).toBe(true)
    await waitFor(() =>
      // Two things are cited in this turn: the attached file and the URL.
      expect(screen.getByRole('tab', { name: '引用 2' })).toHaveAttribute('aria-selected', 'true'),
    )
    const source = await screen.findByTestId('chat-rail-source')
    expect(source).toHaveAttribute('data-number', '1')
    expect(source).toHaveTextContent('https://docs.example.com/a')
  })

  it('lists the attached files in the rail 引用 pane', async () => {
    installRailHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await sendOneTurn()

    await userEvent.click(screen.getByRole('tab', { name: '引用 2' }))
    const rows = await screen.findAllByTestId('chat-rail-reference')
    expect(rows).toHaveLength(1)
    expect(rows[0]).toHaveTextContent('main.rs')
    expect(rows[0]).toHaveAttribute('data-kind', 'file')
    // It says which turn carried it and that two turns used it.
    expect(rows[0]).toHaveTextContent('第 1 轮')
    expect(rows[0]).toHaveTextContent('2 轮共用')
    // The URL is still there, in its own section, below.
    expect(screen.getByTestId('chat-rail-source')).toHaveTextContent('https://docs.example.com/a')
  })

  it('jumps to the turn by index when its run has no bubble yet', async () => {
    // A turn that is still starting has a stored run id but the bubble on
    // screen is the optimistic message, which has none. Clicking 定位 there used
    // to answer "找不到该轮对话" about a turn the reader was watching.
    installRailHost(false, (view) => ({
      ...view,
      references: view.references.map((reference) => ({ ...reference, runId: 'pi-1:not-yet' })),
    }))
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await sendOneTurn()
    await userEvent.click(screen.getByRole('tab', { name: /引用/ }))
    const go = await screen.findByText('定位')
    await userEvent.click(go)
    expect(screen.queryByText('找不到该轮对话')).toBeNull()
    expect(screen.getAllByTestId('chat-message-user')[0]).toHaveClass('is-focused')
  })

  it('closes the browser rail when another conversation is opened', async () => {
    // The pane is a native view placed over the DOM: it cannot follow the
    // reader into another conversation, so leaving the rail open on it kept the
    // previous conversation's page floating over the new thread.
    installRailHost(false, (view) => view, [
      { ...summary(), id: 'pi-a', title: 'Alpha chat' },
      { ...summary(), id: 'pi-b', title: 'Beta chat' },
    ])
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())

    const toggle = screen.getByTestId('chat-rail-toggle')
    await userEvent.click(toggle)
    await userEvent.click(screen.getByRole('tab', { name: '浏览器' }))
    expect(toggle).toHaveAttribute('aria-expanded', 'true')

    await userEvent.click(screen.getByRole('button', { name: /Alpha chat/ }))

    // The rail collapses, which shrinks the pane to nothing and parks the
    // native view off-screen: `rail-open` is what the layout reads.
    await waitFor(() => expect(toggle).toHaveAttribute('aria-expanded', 'false'))
    expect(screen.getByTestId('chat-layout').className).not.toContain('rail-open')
  })

  it('closes the browser rail when a new conversation starts', async () => {
    installRailHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())

    const toggle = screen.getByTestId('chat-rail-toggle')
    await userEvent.click(toggle)
    await userEvent.click(screen.getByRole('tab', { name: '浏览器' }))
    expect(toggle).toHaveAttribute('aria-expanded', 'true')

    await userEvent.click(screen.getByTestId('chat-history-new'))

    await waitFor(() => expect(toggle).toHaveAttribute('aria-expanded', 'false'))
  })

  it('renders a local page only inside an empty sandbox', async () => {
    installRailHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await sendOneTurn()

    await userEvent.click(screen.getByRole('tab', { name: '浏览器' }))
    const frame = screen.getByTestId('chat-rail-browser-frame')
    // sandbox="" is the permission: no scripts, no same-origin, no navigation.
    expect(frame).toHaveAttribute('sandbox', '')
    expect(frame).toHaveAttribute('title', 'out/page.html')
  })

  it('says a pane is empty instead of showing placeholder rows', async () => {
    installRailHost(true)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    const composer = screen.getByTestId('chat-composer')
    await userEvent.type(composer, 'hello')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByRole('tab', { name: '执行' })).toBeInTheDocument())
    await userEvent.click(screen.getByRole('tab', { name: '执行' }))
    await waitFor(() => expect(screen.getByTestId('chat-rail-exec-empty')).toBeInTheDocument())

    expect(screen.queryAllByTestId('chat-rail-exec')).toHaveLength(0)
    await userEvent.click(screen.getByRole('tab', { name: '输出物 0' }))
    expect(screen.getByTestId('chat-rail-artifacts-empty')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('tab', { name: '引用 0' }))
    expect(screen.getByTestId('chat-rail-sources-empty')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('tab', { name: '浏览器' }))
    expect(screen.getByTestId('chat-rail-browser-unavailable')).toHaveTextContent(
      '没有可在本机预览的页面',
    )
  })
})

describe('chat rail browser tabs', () => {
  afterEach(() => {
    delete document.documentElement.dataset.browserPane
  })

  /** Host with an event bridge and a mutable browser tab strip. */
  function installTabsHost(initialTabs: BrowserTabInfo[] = []) {
    const calls: string[] = []
    const lastArgs = new Map<string, unknown>()
    const callbacks = new Map<number, (event: unknown) => void>()
    const listeners: { event: string; id: number }[] = []
    let nextCallback = 1
    let nextTab = initialTabs.length
    let tabs = initialTabs.map((tab) => ({ ...tab }))
    let activeId = tabs.find((tab) => tab.active)?.id ?? tabs[0]?.id ?? null
    const snapshot = () => ({
      tabs: tabs.map((tab) => ({ ...tab, active: tab.id === activeId })),
      activeId,
      open: tabs.length > 0,
      port: 1234,
    })
    const emit = (event: string, payload: unknown) => {
      for (const entry of listeners.filter((item) => item.event === event)) {
        callbacks.get(entry.id)?.({ event, id: entry.id, payload })
      }
    }
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push(command)
        if (args) lastArgs.set(command, args)
        if (command === 'plugin:event|listen') {
          const event = String(args?.event ?? '')
          const id = Number(args?.handler ?? 0)
          listeners.push({ event, id })
          return 1
        }
        if (command === 'plugin:event|unlisten') {
          const id = Number(args?.eventId ?? 0)
          const index = listeners.findIndex((entry) => entry.id === id)
          if (index >= 0) listeners.splice(index, 1)
          return null
        }
        if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
          return catalogSnapshot(false)
        }
        if (command === 'session_list') return { sessions: [], total: 0 }
        if (command === 'session_projects') return []
        if (command === 'session_open') return summary()
        if (command === 'session_events') return []
        if (command === 'session_detail') return detail('ok')
        if (command === 'session_context_list') return []
        if (command === 'session_rail') {
          return {
            turns: [],
            exec: [],
            artifacts: [],
            sources: [],
            references: [],
            subagents: [],
            browser: { state: 'unavailable', reason: '' },
            outsidePaths: 0,
            empty: true,
          }
        }
        if (command === 'browser_tabs') return snapshot()
        if (command === 'browser_tab_new') {
          const id = `t${++nextTab}`
          const url = typeof args?.url === 'string' ? args.url : 'about:blank'
          tabs.push({ id, url, title: '', active: false })
          activeId = id
          return snapshot()
        }
        if (command === 'browser_tab_select') {
          const id = String(args?.id ?? '')
          if (tabs.some((tab) => tab.id === id)) activeId = id
          return snapshot()
        }
        if (command === 'browser_tab_close') {
          const id = String(args?.id ?? '')
          const index = tabs.findIndex((tab) => tab.id === id)
          if (index >= 0) {
            tabs = tabs.filter((tab) => tab.id !== id)
            if (activeId === id) {
              activeId = tabs[Math.min(index, tabs.length - 1)]?.id ?? null
            }
          }
          return snapshot()
        }
        return null
      },
      transformCallback: (callback: (event: unknown) => void) => {
        const id = nextCallback++
        callbacks.set(id, callback)
        return id
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    return { calls, args: (command: string) => lastArgs.get(command), emit }
  }

  async function openBrowserRail() {
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    await userEvent.click(screen.getByTestId('chat-rail-toggle'))
    expect(screen.getByTestId('chat-browser-tabs')).toBeInTheDocument()
  }

  it('restores native tabs, follows host events and sends tab commands', async () => {
    const host = installTabsHost([
      { id: 't1', url: 'https://one.example/a', title: '', active: true },
      { id: 't2', url: 'https://two.example/b', title: 'Two', active: false },
    ])
    await openBrowserRail()

    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(2))
    expect(screen.getAllByTestId('chat-browser-tab')[0]).toHaveAttribute('aria-selected', 'true')
    expect(screen.getAllByTestId('chat-browser-tab')[0]).toHaveTextContent('one.example')
    expect(screen.getByTestId('chat-browser-url')).toHaveValue('https://one.example/a')

    await userEvent.click(screen.getAllByTestId('chat-browser-tab')[1])
    await waitFor(() => expect(host.args('browser_tab_select')).toMatchObject({ id: 't2' }))
    await waitFor(() =>
      expect(screen.getAllByTestId('chat-browser-tab')[1]).toHaveAttribute('aria-selected', 'true'),
    )
    await waitFor(() =>
      expect(screen.getByTestId('chat-browser-url')).toHaveValue('https://two.example/b'),
    )

    await userEvent.click(screen.getByTestId('chat-browser-tab-new'))
    await waitFor(() => expect(host.calls).toContain('browser_tab_new'))
    expect(host.args('browser_tab_new')).toEqual({})
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(3))

    const second = screen.getAllByTestId('chat-browser-tab').find((tab) => tab.dataset.tabId === 't2')
    expect(second).toBeDefined()
    await userEvent.click(within(second!.parentElement!).getByTestId('chat-browser-tab-close'))
    await waitFor(() => expect(host.args('browser_tab_close')).toMatchObject({ id: 't2' }))
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(2))

    act(() => {
      host.emit('anvil://browser-tabs', {
        tabs: [{ id: 't9', url: 'https://pushed.example/page', title: 'Pushed', active: true }],
        activeId: 't9',
        open: true,
        port: 1234,
      })
    })
    await waitFor(() => expect(screen.getByTestId('chat-browser-tab')).toHaveTextContent('Pushed'))
    await waitFor(() =>
      expect(screen.getByTestId('chat-browser-url')).toHaveValue('https://pushed.example/page'),
    )
  })

  it('opens and closes tabs with Cmd/Ctrl+T and Cmd/Ctrl+W in the browser rail', async () => {
    const host = installTabsHost([
      { id: 't1', url: 'https://one.example/a', title: 'One', active: true },
    ])
    await openBrowserRail()
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(1))

    fireEvent.keyDown(window, { key: 't', ctrlKey: true })
    await waitFor(() => expect(host.args('browser_tab_new')).toEqual({}))
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(2))

    fireEvent.keyDown(window, { key: 'w', metaKey: true })
    await waitFor(() => expect(host.calls).toContain('browser_tab_close'))
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(1))
  })

  it('keeps tabs local in iframe mode without calling native browser commands', async () => {
    document.documentElement.dataset.browserPane = 'iframe'
    const host = installTabsHost([])
    await openBrowserRail()
    expect(screen.queryByTestId('chat-browser-tab')).toBeNull()

    await userEvent.click(screen.getByTestId('chat-browser-tab-new'))
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(1))
    let input = screen.getByTestId('chat-browser-url') as HTMLInputElement
    expect(input.value).toBe('')
    fireEvent.change(input, { target: { value: 'https://local.example/page' } })
    fireEvent.submit(input.closest('form')!)
    await waitFor(() =>
      expect(screen.getByTestId('chat-rail-browser-page')).toHaveAttribute(
        'src',
        'https://local.example/page',
      ),
    )

    await userEvent.click(screen.getByTestId('chat-browser-tab-new'))
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(2))
    input = screen.getByTestId('chat-browser-url') as HTMLInputElement
    expect(input.value).toBe('')

    const first = screen.getAllByTestId('chat-browser-tab')[0]
    await userEvent.click(first)
    await waitFor(() =>
      expect(screen.getByTestId('chat-browser-url')).toHaveValue('https://local.example/page'),
    )
    await userEvent.click(within(first.parentElement!).getByTestId('chat-browser-tab-close'))
    await waitFor(() => expect(screen.getAllByTestId('chat-browser-tab')).toHaveLength(1))
    await waitFor(() => expect(screen.getByTestId('chat-browser-url')).toHaveValue(''))
    expect(host.calls.filter((command) => command.startsWith('browser_'))).toEqual([])
  })
})

describe('chat export', () => {
  /** A host that answers `session_export`, and remembers what it was asked. */
  function installExportHost(existing = false, options: { revealFail?: boolean } = {}) {
    const calls: string[] = []
    const seen: Record<string, unknown>[] = []
    const reveal: Array<Record<string, unknown> | undefined> = []
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push(command)
        if (command === 'library_reveal') {
          reveal.push(args)
          if (options.revealFail) throw new Error('Finder 拒绝访问')
          return null
        }
        if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
          return catalogSnapshot(false)
        }
        if (command === 'session_list') return { sessions: [], total: 0 }
        if (command === 'session_projects') return []
        if (command === 'session_open') return summary()
        if (command === 'session_events') return []
        if (command === 'session_send') return { runId: 'pi-1:r1', status: 'completed', eventCount: 0 }
        if (command === 'session_detail') return detail('ok')
        if (command === 'session_rail') {
          return {
            turns: [],
            exec: [],
            artifacts: [],
            sources: [],
            references: [],
            browser: { state: 'unavailable', reason: '' },
            outsidePaths: 0,
            empty: true,
          }
        }
        if (command === 'session_export') {
          if (args) seen.push(args)
          const overwrite = args?.overwrite === true
          if (existing && !overwrite) {
            // The store's refusal, in the shape the host reports it.
            throw '{"code":"rejected","message":"weekly.md already exists; confirm the overwrite"}'
          }
          return {
            path: `D:/data/exports/weekly.${String(args?.format === 'markdown' ? 'md' : args?.format ?? 'html')}`,
            root: 'D:/data/exports',
            fileName: 'weekly.md',
            bytes: 128,
            sha256: 'a'.repeat(64),
            format: String(args?.format ?? 'html'),
            messages: 2,
            runs: 1,
            toolRows: 0,
            toolsIncluded: false,
          }
        }
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    return { calls, seen, reveal }
  }

  async function openExportDialog() {
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await userEvent.type(composer, 'weekly report')
    await userEvent.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(screen.getByTestId('chat-message-agent')).toBeInTheDocument())
    const trigger = screen.getByRole('button', { name: '导出' })
    await waitFor(() => expect(trigger).not.toBeDisabled())
    await userEvent.click(trigger)
    return screen.getByRole('dialog', { name: '导出会话' })
  }

  it('writes the chosen format and reports where the file went', async () => {
    const host = installExportHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const dialog = await openExportDialog()
    await userEvent.selectOptions(within(dialog).getByLabelText('导出格式'), 'markdown')
    await userEvent.click(within(dialog).getByRole('button', { name: '导出到本机' }))

    await waitFor(() => expect(host.calls).toContain('session_export'))
    expect(host.seen[0]).toMatchObject({
      sessionId: 'pi-1',
      format: 'markdown',
      includeTools: false,
      includeThinking: true,
      overwrite: false,
    })
    // The path is what the user needs: the toast names it, and the dialog keeps
    // it on screen with a way into the folder instead of closing.
    await waitFor(() => expect(screen.getByTestId('chat-notice')).toHaveTextContent('D:/data/exports/weekly.md'))
    expect(screen.getByTestId('chat-toast')).toHaveTextContent('D:/data/exports/weekly.md')
    expect(screen.getByTestId('chat-export-done')).toHaveTextContent('D:/data/exports/weekly.md')
    // The toast names the path and offers the folder action too, not only the dialog.
    await userEvent.click(screen.getByTestId('chat-toast-reveal'))
    await waitFor(() => expect(host.reveal).toHaveLength(1))
    expect(host.reveal[0]).toEqual({ path: 'D:/data/exports/weekly.md' })
    await userEvent.click(screen.getByRole('button', { name: '完成' }))
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '导出会话' })).toBeNull())
  })

  it('passes the thinking opt-out through to the host', async () => {
    const host = installExportHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const dialog = await openExportDialog()
    await userEvent.click(within(dialog).getByLabelText(/包含思考摘要/))
    await userEvent.click(within(dialog).getByRole('button', { name: '导出到本机' }))
    await waitFor(() => expect(host.seen).toHaveLength(1))
    expect(host.seen[0]).toMatchObject({ includeThinking: false })
  })

  it('asks before replacing a file and sends the confirm only after a yes', async () => {
    const host = installExportHost(true)
    const confirm = vi.spyOn(window, 'confirm').mockReturnValue(true)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const dialog = await openExportDialog()
    await userEvent.click(within(dialog).getByRole('button', { name: '导出到本机' }))

    await waitFor(() => expect(confirm).toHaveBeenCalled())
    await waitFor(() => expect(host.seen).toHaveLength(2))
    expect(host.seen[0]).toMatchObject({ overwrite: false })
    expect(host.seen[1]).toMatchObject({ overwrite: true })
    confirm.mockRestore()
  })

  it('writes nothing when the overwrite is declined', async () => {
    const host = installExportHost(true)
    const confirm = vi.spyOn(window, 'confirm').mockReturnValue(false)
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const dialog = await openExportDialog()
    await userEvent.click(within(dialog).getByRole('button', { name: '导出到本机' }))

    await waitFor(() => expect(confirm).toHaveBeenCalled())
    expect(host.seen).toHaveLength(1)
    expect(screen.getByTestId('chat-notice')).toHaveTextContent('已取消')
    // The refusal is visible where the choice was made, not only in the
    // screen-reader notice.
    expect(screen.getByTestId('chat-export-error')).toHaveTextContent('已取消')
    confirm.mockRestore()
  })

  it('reports a failed folder reveal from the export toast', async () => {
    const host = installExportHost(false, { revealFail: true })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const dialog = await openExportDialog()
    await userEvent.click(within(dialog).getByRole('button', { name: '导出到本机' }))
    await userEvent.click(await screen.findByTestId('chat-toast-reveal'))
    await waitFor(() => expect(host.reveal).toHaveLength(1))
    expect(host.reveal[0]).toEqual({ path: 'D:/data/exports/weekly.html' })
    await waitFor(() =>
      expect(screen.getByTestId('chat-notice')).toHaveTextContent('无法打开文件夹：Finder 拒绝访问'),
    )
  })
})

describe("pi's subagent extension", () => {
  const missing = {
    installed: false,
    agentDir: 'C:/Users/A/.pi/agent',
    extensionDir: 'C:/Users/A/.pi/agent/extensions/subagent',
    source: 'C:/Users/A/.pi-node/current/node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent',
    agents: 0,
    prompts: 0,
    canInstall: true,
    detail: 'the subagent extension is not installed in the pi agent directory',
  }
  const installed = {
    ...missing,
    installed: true,
    agents: 4,
    prompts: 3,
    canInstall: false,
    detail: undefined,
  }

  it('offers the install and drops the notice once the host reports it installed', async () => {
    const host = installHost({
      subagent: missing,
      install: { written: 6, skipped: 0, status: installed },
    })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const notice = await screen.findByTestId('chat-subagent-notice')
    expect(notice).toHaveTextContent('subagent 扩展未安装')
    // The path is part of the promise: the user can see where it lands.
    expect(notice).toHaveTextContent('extensions/subagent')

    await userEvent.click(within(notice).getByTestId('chat-subagent-install'))

    await waitFor(() => expect(host.calls).toContain('pi_subagent_install'))
    await waitFor(() => expect(screen.queryByTestId('chat-subagent-notice')).toBeNull())
    expect(screen.getByTestId('chat-notice')).toHaveTextContent('已安装 subagent 扩展（4 个可用子代理）')
  })

  it('cannot install when the pi package ships no example, and says why', async () => {
    installHost({ subagent: { ...missing, canInstall: false, source: undefined } })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )

    const notice = await screen.findByTestId('chat-subagent-notice')
    expect(within(notice).getByTestId('chat-subagent-install')).toBeDisabled()
    expect(notice).toHaveTextContent('请先更新 pi')
  })

  it('says nothing when the extension is already active', async () => {
    const host = installHost({ subagent: installed })
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    // The check has to have run before the absence means anything.
    await waitFor(() => expect(host.calls).toContain('pi_subagent_status'))
    expect(screen.queryByTestId('chat-subagent-notice')).toBeNull()
  })
})
