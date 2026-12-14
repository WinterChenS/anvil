import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { RunStatus, SessionDetail, SessionEvent, SessionSummary } from '../../../chat/client'

/**
 * The five states the live page can be in, and the one thing each must say.
 *
 * These tests exist because the page used to paint its own title twice and to
 * describe "no model" as "still connecting". They assert the *condition* the
 * copy depends on (host missing, catalog empty, ledger failing), not a snapshot
 * of the DOM.
 */

type Catalog = {
  agents: unknown[]
  runtimes: unknown[]
  models: unknown[]
  catalogVersion: number
  scanning: boolean
}

const MODEL = {
  runtimeId: 'pi',
  modelId: 'auto/gpt-5',
  displayName: 'GPT 5',
  origin: 'runtime',
  protocol: 'openai',
  endpoint: null,
  verified: true,
  verifiedAt: '2026-11-13T00:00:00Z',
  isDefault: true,
  enabled: true,
  updatedAt: '2026-11-13T00:00:00Z',
  hasCredential: true,
}

function catalog(models: unknown[]): Catalog {
  return {
    agents: [],
    runtimes: [
      {
        id: 'pi:1',
        runtimeId: 'pi',
        displayName: 'Pi Agent',
        version: '1.5.0',
        installPath: 'D:\\tools\\pi.CMD',
        installSource: 'path',
        configPath: null,
        status: 'available',
        capabilities: {
          models: 'supported',
          tools: 'supported',
          images: 'unsupported',
          subagents: 'unsupported',
        },
        installed: true,
        detail: '',
      },
    ],
    models,
    catalogVersion: 2,
    scanning: false,
  }
}

/** A host whose session list behaves the way the scenario needs. */
function installHost(
  options: {
    models?: unknown[]
    sessions?: () => Promise<unknown>
    detail?: () => SessionDetail | Promise<SessionDetail>
    events?: SessionEvent[]
  } = {},
) {
  const snapshot = catalog(options.models ?? [])
  const internals = {
    invoke: async (command: string) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh' || command === 'catalog_sync_inventory') {
        return snapshot
      }
      if (command === 'session_list') {
        return options.sessions ? options.sessions() : { sessions: [], total: 0 }
      }
      if (command === 'session_detail') return options.detail ? options.detail() : null
      if (command === 'session_events') return options.events ?? []
      if (command === 'session_projects') return []
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'D:\\anvil-temp\\live\\workspace', projectsRoot: 'D:\\anvil-temp\\live\\workspace\\Projects' }
      }
      if (command === 'workspace_ensure') return 'D:\\anvil-temp\\live\\workspace'
      if (command === 'pi_subagent_status') {
        return { installed: false, canInstall: false, extensionDir: '', detail: '' }
      }
      return null
    },
    listen: async () => () => undefined,
    transformCallback: () => 1,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', { configurable: true, value: internals })
}

function removeHost() {
  delete (window as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
}

function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

/** The copy a reader can actually see, without the screen-reader route marker. */
function visibleCopy(): string {
  return [
    document.querySelector('.chat-header')?.textContent ?? '',
    document.querySelector('.chat-thread')?.textContent ?? '',
    document.querySelector('.chat-composer-wrap')?.textContent ?? '',
  ].join(' ')
}

/**
 * A conversation the ledger already holds.
 *
 * `withMessages` false is the other side of the same defect: a session the
 * reader just created has a row in the history and nothing in it yet, so the
 * "no model" prompt is still the only thing the page can say.
 */
const STORED_RUN = 's-1:r1'

function storedSession(withMessages: boolean): { row: SessionSummary; detail: SessionDetail; events: SessionEvent[] } {
  const row: SessionSummary = {
    id: 's-1',
    runtimeId: 'pi',
    title: '昨天的构建',
    status: 'idle',
    nativeId: 'native-1',
    model: 'auto/gpt-5',
    projectPath: 'D:\\project',
    pinned: false,
    archived: false,
    messageCount: withMessages ? 2 : 0,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-11-13T00:00:00Z',
    updatedAt: '2026-11-13T00:00:00Z',
    preview: '',
  }
  const event = (seq: number, kind: SessionEvent['kind'], payload: Record<string, unknown>): SessionEvent => ({
    sessionId: row.id,
    runId: STORED_RUN,
    seq,
    kind,
    at: '2026-11-13T00:00:00Z',
    payload,
  })
  const detail: SessionDetail = {
    session: row,
    messages: withMessages
      ? [
          {
            id: 's-1:m1',
            sessionId: row.id,
            runId: STORED_RUN,
            role: 'user',
            text: '跑一下构建',
            seq: 1,
            createdAt: '2026-11-13T00:00:00Z',
          },
          {
            id: 's-1:m2',
            sessionId: row.id,
            runId: STORED_RUN,
            role: 'assistant',
            text: '构建通过。',
            seq: 5,
            createdAt: '2026-11-13T00:00:01Z',
          },
        ]
      : [],
    runs: withMessages
      ? [
          {
            id: STORED_RUN,
            sessionId: row.id,
            status: 'completed' as RunStatus,
            startedAt: '2026-11-13T00:00:00Z',
            endedAt: '2026-11-13T00:00:01Z',
            prompt: '跑一下构建',
          },
        ]
      : [],
  }
  const events: SessionEvent[] = withMessages
    ? [
        event(1, 'turn_started', { prompt: '跑一下构建' }),
        event(2, 'tool_call', { tool: 'bash', args: 'npm run build' }),
        event(3, 'tool_result', { tool: 'bash', ok: true, output: 'built' }),
        event(4, 'tool_call', { tool: 'bash', args: 'npm run test' }),
        event(5, 'tool_result', { tool: 'bash', ok: true, output: 'passed' }),
      ]
    : []
  return { row, detail, events }
}

async function openStoredSession(user: ReturnType<typeof userEvent.setup>, title: string) {
  // The row's accessible name also carries its meta line, so the title is only
  // the part of it the test knows.
  await user.click(await screen.findByRole('button', { name: new RegExp(title) }))
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  removeHost()
  cleanup()
})

describe('live page states', () => {
  it('asks for a desktop window only when there is no host, and never repeats the title', async () => {
    removeHost()
    renderAt('/chat')
    expect(await screen.findByRole('heading', { name: '尚未接入会话' })).toBeInTheDocument()
    const empty = screen.getByTestId('chat-empty')
    expect(empty).toHaveTextContent('未连接到本机运行时')
    expect(empty).toHaveTextContent('不在 Anvil 桌面窗口中')
    // The header no longer carries a second line that repeats the title.
    expect(document.querySelector('.chat-subline')).toBeNull()
    expect(visibleCopy()).not.toMatch(/G[12]\b|R0-\d/)
    // No model was picked, and the picker says so in its own words.
    expect(screen.getByTestId('chat-model-select')).toHaveTextContent('未选择模型')
    // The placeholder does not repeat the settings path as a second error.
    expect(screen.getByTestId('chat-composer')).toHaveAttribute('placeholder', '暂时无法发送消息')
  })

  it('says only that it is checking while the ledger is still being read', async () => {
    // Never resolves: the page stays in the one state that means "wait".
    installHost({ sessions: () => new Promise(() => undefined) })
    renderAt('/chat')
    const loading = await screen.findByTestId('chat-loading')
    expect(loading).toHaveTextContent('正在检查运行时与模型…')
    expect(screen.getByRole('heading', { name: '对话' })).toBeInTheDocument()
    expect(document.querySelector('.chat-subline')).toBeNull()
    expect(visibleCopy()).not.toMatch(/G[12]\b|R0-\d/)
  })

  it('reuses the existing error text when the ledger cannot be read', async () => {
    installHost({
      sessions: () => Promise.reject(new Error('ledger is locked')),
    })
    renderAt('/chat')
    const error = await screen.findByTestId('chat-error')
    expect(error).toHaveTextContent('会话读取失败')
    expect(error).toHaveTextContent('会话出错：ledger is locked')
    expect(screen.getByRole('heading', { name: '对话' })).toBeInTheDocument()
    expect(document.querySelector('.chat-subline')).toBeNull()
    expect(visibleCopy()).not.toMatch(/G[12]\b|R0-\d/)
  })

  it('separates "no model enabled" from "still loading" and links to the models section', async () => {
    installHost({ models: [] })
    renderAt('/chat')
    const noModel = await screen.findByTestId('chat-connecting')
    expect(noModel).toHaveTextContent('尚未启用模型')
    // The heading is the short label; the settings path lives on the link.
    expect(noModel.querySelector('h2')).toHaveTextContent(/^尚未启用模型$/)
    expect(screen.getByRole('link', { name: '打开设置 → 模型' })).toHaveAttribute('href', '/settings#models')
    // One sentence, one place: the empty state owns it.
    expect(screen.getAllByText('尚未启用模型')).toHaveLength(1)
    expect(screen.getByTestId('chat-model-select')).toHaveTextContent('未选择模型')
    expect(document.querySelector('.chat-subline')).toBeNull()
    expect(visibleCopy()).not.toMatch(/G[12]\b|R0-\d/)
  })

  it('keeps a stored conversation readable when no model is enabled', async () => {
    // The defect: `live.models.length === 0` replaced the whole thread, so a
    // finished conversation could not be read after its model was disabled.
    const stored = storedSession(true)
    installHost({
      models: [],
      sessions: async () => ({ sessions: [stored.row], total: 1 }),
      detail: () => stored.detail,
      events: stored.events,
    })
    const user = userEvent.setup()
    renderAt('/chat')
    await openStoredSession(user, '昨天的构建')

    // Both stored messages, the answer, and the activity row of the turn.
    expect(await screen.findByTestId('chat-message-user')).toHaveTextContent('跑一下构建')
    expect(screen.getByTestId('chat-message-agent')).toHaveTextContent('构建通过。')
    const summary = await screen.findByTestId('chat-activity-summary')
    expect(summary).toHaveTextContent('执行了 2 条命令')
    // The model prompt is gone: there is something to read.
    expect(screen.queryByTestId('chat-connecting')).toBeNull()
    expect(screen.queryByRole('link', { name: '打开设置 → 模型' })).toBeNull()
    // Reading is not sending: the composer still says the same thing.
    expect(screen.getByTestId('chat-composer')).toBeDisabled()
    expect(screen.getByTestId('chat-send')).toBeDisabled()
  })

  it('keeps the loading state while the opened thread is still being read', async () => {
    // The list is ready long before a conversation is: holding the thread read
    // open is the window in which a placeholder would speak for a transcript
    // the page has not seen yet.
    const stored = storedSession(true)
    let handOver: () => void = () => undefined
    const threadRead = new Promise<void>((resolve) => {
      handOver = resolve
    })
    installHost({
      models: [],
      sessions: async () => ({ sessions: [stored.row], total: 1 }),
      detail: async () => {
        await threadRead
        return stored.detail
      },
      events: stored.events,
    })
    const user = userEvent.setup()
    renderAt('/chat')
    await openStoredSession(user, '昨天的构建')

    // Every other read settles within a few turns; only this one is held, so
    // the state below is the one the page really shows while opening.
    await new Promise((resolve) => setTimeout(resolve, 100))
    expect(screen.queryByTestId('chat-connecting')).toBeNull()
    expect(screen.getByTestId('chat-loading')).toBeInTheDocument()

    handOver()
    expect(await screen.findByTestId('chat-message-user')).toHaveTextContent('跑一下构建')
    expect(screen.queryByTestId('chat-loading')).toBeNull()
  })

  it('still asks for a model in a session that holds nothing yet', async () => {
    // The other side of the same rule: an empty thread has nothing to read, so
    // the settings path is exactly what this page should say.
    const stored = storedSession(false)
    installHost({
      models: [],
      sessions: async () => ({ sessions: [stored.row], total: 1 }),
      detail: () => stored.detail,
      events: stored.events,
    })
    const user = userEvent.setup()
    renderAt('/chat')
    await openStoredSession(user, '昨天的构建')

    const noModel = await screen.findByTestId('chat-connecting')
    expect(noModel.querySelector('h2')).toHaveTextContent(/^尚未启用模型$/)
    expect(screen.getByRole('link', { name: '打开设置 → 模型' })).toHaveAttribute('href', '/settings#models')
    expect(screen.queryByTestId('chat-message-list')).toBeNull()
    expect(screen.getByTestId('chat-composer')).toBeDisabled()
    expect(screen.getByTestId('chat-send')).toBeDisabled()
  })

  it('offers the composer once a model is enabled', async () => {
    installHost({ models: [MODEL] })
    renderAt('/chat')
    await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
    expect(screen.getByRole('heading', { name: '对话' })).toBeInTheDocument()
    expect(document.querySelector('.chat-subline')).toBeNull()
    expect(screen.getByTestId('chat-model-select')).toHaveTextContent('pi · auto/gpt-5')
    expect(screen.getByTestId('chat-composer')).toHaveAttribute(
      'placeholder',
      '继续追问，或 @ 引用文件、/ 选择 Skill…',
    )
    expect(screen.queryByTestId('chat-connecting')).toBeNull()
    expect(visibleCopy()).not.toMatch(/G[12]\b|R0-\d/)
  })

  it('keeps the sample meta line, which is independent information', async () => {
    renderAt('/?sample=chat')
    expect(document.querySelector('.chat-subline')).not.toBeNull()
  })
})
