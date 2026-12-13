import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { chatReadiness } from '../ChatPage'

/**
 * C1: 从配置问题走到首条消息.
 *
 * The page used to print two answers at once — 「未启用模型」 in the panel and
 * 「接入运行时后可发送消息」 in the field — with a dead composer between them.
 * These tests pin the single conclusion that replaced both, the one action each
 * state offers, and the draft that has to survive the trip to 设置 and back.
 */

beforeEach(() => {
  window.localStorage.clear()
  window.sessionStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

interface HostOptions {
  /** Runtime rows the catalog scan found; `available` unless stated. */
  runtimes?: Array<{ runtimeId?: string; status: string }>
  /** Enabled models; one working model unless stated. */
  models?: string[]
  /** Session ids the ledger lists; none means a blank page. */
  sessions?: string[]
  /** Hold the turn open until `releaseSend` is called. */
  holdSend?: boolean
  /** The runtime refuses the turn, as a broken provider would. */
  refuseSend?: boolean
}

function installHost(options: HostOptions = {}) {
  const calls: Array<{ command: string; args: Record<string, unknown> }> = []
  /** The row `session_open` writes, so the list holds what the ledger holds. */
  const created: string[] = []
  let release: (() => void) | null = null
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  const row = (id: string) => ({
    id,
    runtimeId: 'pi',
    title: id,
    status: 'idle',
    nativeId: `native-${id}`,
    model: 'auto/gpt-5',
    projectPath: '',
    agentId: '',
    pinned: false,
    archived: false,
    messageCount: 0,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-13T00:00:00Z',
    updatedAt: '2026-12-13T00:00:00Z',
    preview: '',
  })
  const snapshot = () => ({
    agents: [],
    skills: [],
    tools: [],
    mcp: [],
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-12-13T00:00:00Z',
    scanning: false,
    setupDone: true,
    runtimes: (options.runtimes ?? [{ status: 'available' }]).map((runtime, index) => ({
      id: `${runtime.runtimeId ?? 'pi'}:${index}`,
      runtimeId: runtime.runtimeId ?? 'pi',
      displayName: 'Pi Agent',
      version: '1.5.0',
      installPath: 'D://tools//pi.cmd',
      installSource: 'path',
      configPath: null,
      status: runtime.status,
      capabilities: {
        models: 'supported',
        tools: 'supported',
        images: 'unsupported',
        subagents: 'unsupported',
      },
      health: {},
      lastSeen: '2026-12-13T00:00:00Z',
      firstSeen: '2026-12-13T00:00:00Z',
      snapshotState: 'ok',
      adapterRegistered: true,
    })),
    models: (options.models ?? ['auto/gpt-5']).map((modelId) => ({
      runtimeId: 'pi',
      modelId,
      displayName: modelId,
      origin: 'runtime',
      protocol: 'openai',
      endpoint: null,
      verified: true,
      verifiedAt: '2026-12-13T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-13T00:00:00Z',
      hasCredential: true,
    })),
  })
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args: args ?? {} })
      if (
        command === 'catalog_snapshot' ||
        command === 'catalog_refresh' ||
        command === 'catalog_sync' ||
        command === 'catalog_sync_inventory'
      ) {
        return snapshot()
      }
      if (command === 'session_list') {
        const ids = [...(options.sessions ?? []), ...created]
        return { sessions: ids.map(row), total: ids.length }
      }
      if (command === 'session_projects') return []
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'D://work//anvil', projectsRoot: 'D://work//anvil//Projects' }
      }
      if (command === 'workspace_ensure') return 'D://work//anvil'
      if (command === 'pi_subagent_status') {
        return { installed: true, canInstall: false, extensionDir: '', detail: '' }
      }
      if (command === 'session_context_list') {
        return [{ path: 'D:/work/anvil/plan.md', relative: 'plan.md', kind: 'file', bytes: 2100 }]
      }
      if (command === 'session_open') {
        if (!created.includes('pi-new')) created.push('pi-new')
        return row('pi-new')
      }
      if (command === 'session_detail') {
        const id = String(args?.sessionId ?? '')
        return { session: row(id), messages: [], runs: [] }
      }
      if (command === 'session_events') return []
      if (command === 'session_send') {
        if (options.holdSend) await held
        if (options.refuseSend) throw new Error('the runtime refused this turn')
        return { runId: 'pi-1:r1', status: 'completed', eventCount: 0 }
      }
      return null
    },
    listen: async () => () => undefined,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals as unknown as TauriInternals,
  })
  return {
    calls,
    sends: () => calls.filter((call) => call.command === 'session_send').length,
    releaseSend: () => release?.(),
  }
}

/** The draft snapshot the composer keeps for one conversation slot. */
function draftSlot(slot: string): string | null {
  return window.localStorage.getItem(`anvil.chat.draft.${slot}`)
}

function renderChat() {
  return render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

describe('the single readiness conclusion', () => {
  const base = {
    status: 'ready' as const,
    runtimes: 1,
    models: 0,
    scanning: false,
    syncing: false,
    catalogStatus: 'ready' as const,
  }

  it('maps each real state to one kind, and never invents a scan', () => {
    // A model is all a send needs; a rescan behind it does not take the page
    // away from the reader.
    expect(chatReadiness({ ...base, models: 2, scanning: true, syncing: true })).toBe('ready')
    // The boot has not answered yet, and a scan still running is not "empty".
    expect(chatReadiness({ ...base, status: 'loading' })).toBe('checking')
    expect(chatReadiness({ ...base, catalogStatus: 'idle' })).toBe('checking')
    expect(chatReadiness({ ...base, catalogStatus: 'loading' })).toBe('checking')
    expect(chatReadiness({ ...base, scanning: true })).toBe('checking')
    expect(chatReadiness({ ...base, syncing: true })).toBe('checking')
    // A failed read is a failed check, not a missing install.
    expect(chatReadiness({ ...base, status: 'error' })).toBe('failed')
    expect(chatReadiness({ ...base, status: 'unavailable' })).toBe('failed')
    expect(chatReadiness({ ...base, catalogStatus: 'error' })).toBe('failed')
    // Ready, scanned, nothing usable: the runtime is the missing piece.
    expect(chatReadiness({ ...base, runtimes: 0 })).toBe('noRuntime')
    // Ready, a usable runtime, nothing turned on: the model is.
    expect(chatReadiness(base)).toBe('noModel')
  })

  it('names the missing model once, with the field still open for a draft', async () => {
    installHost({ models: [] })
    const user = userEvent.setup()
    renderChat()

    const hint = await screen.findByTestId('chat-ready-hint')
    expect(hint).toHaveAttribute('data-state', 'noModel')
    expect(hint).toHaveTextContent('还没有启用任何模型')
    const action = screen.getByTestId('chat-ready-action')
    expect(action).toHaveTextContent('选择模型')
    expect(action).toHaveAttribute('href', '/settings#models')
    expect(screen.getByTestId('chat-welcome-title')).toHaveTextContent('还不能开始对话')

    // The field takes a draft; the dead send button is not printed at all.
    const field = screen.getByTestId('chat-composer')
    expect(field).toBeEnabled()
    await user.type(field, '把迁移计划读完再回答')
    expect(field).toHaveValue('把迁移计划读完再回答')
    expect(screen.queryByTestId('chat-send')).toBeNull()

    // Enter cannot send, so it hands the caret to the action that unblocks it
    // instead of doing nothing visible.
    await user.keyboard('{Enter}')
    expect(document.activeElement).toBe(action)
    expect(field).toHaveValue('把迁移计划读完再回答')
  })

  it('sends a broken install to the runtime section, not to the model list', async () => {
    installHost({ runtimes: [{ status: 'probe_failed' }], models: [] })
    renderChat()

    const hint = await screen.findByTestId('chat-ready-hint')
    expect(hint).toHaveAttribute('data-state', 'noRuntime')
    expect(hint).toHaveTextContent('未检测到可用运行时')
    expect(screen.getByTestId('chat-ready-action')).toHaveAttribute('href', '/settings#runtime')
    expect(screen.getByTestId('chat-ready-action')).toHaveTextContent('设置运行时')
  })

  it('gets out of the way once a model exists', async () => {
    const host = installHost()
    renderChat()

    await waitFor(() => expect(screen.getByTestId('chat-composer')).toBeInTheDocument())
    await waitFor(() => expect(screen.getByTestId('chat-send')).toBeInTheDocument())
    expect(screen.queryByTestId('chat-ready-hint')).toBeNull()
    expect(screen.getByTestId('chat-welcome-title')).toHaveTextContent('开始新对话')
    // Nothing to send yet, so the button waits for a draft — the page is ready,
    // not empty.
    await userEvent.type(screen.getByTestId('chat-composer'), '你好')
    expect(screen.getByTestId('chat-send')).toBeEnabled()
    expect(host.sends()).toBe(0)
  })

  it('offers the check itself when the window has no host to ask', async () => {
    renderChat()

    // No fake internals: this is the browser/jsdom window.
    const hint = screen.getByTestId('chat-ready-hint')
    expect(hint).toHaveAttribute('data-state', 'failed')
    expect(hint).toHaveTextContent('没能检查运行环境')
    expect(screen.getByTestId('chat-ready-recheck')).toHaveTextContent('重新检查')
    // Nothing to send with, so no dead button.
    expect(screen.queryByTestId('chat-send')).toBeNull()
    // The details stay behind one disclosure instead of a second paragraph.
    const details = screen.getByTestId('chat-ready-details')
    expect(details).not.toHaveAttribute('open')
  })
})

describe('the draft survives a settings round trip', () => {
  it('keeps the words, restores the caret and never sends them', async () => {
    const host = installHost({ models: [] })
    const user = userEvent.setup()
    renderChat()

    const field = await screen.findByTestId('chat-composer')
    await user.type(field, '把迁移计划读完再回答')
    expect(host.sends()).toBe(0)

    // The one action leaves for 设置 → 模型. The page unmounts with it.
    await user.click(screen.getByTestId('chat-ready-action'))
    cleanup()

    // Back from settings: the host now has a model, so the page is ready…
    installHost()
    renderChat()
    const again = await screen.findByTestId('chat-composer')
    // …the draft is still there, editable, and nothing was sent on the way in.
    expect(again).toHaveValue('把迁移计划读完再回答')
    expect(again).toBeEnabled()
    await waitFor(() => expect(document.activeElement).toBe(again))
    expect(host.sends()).toBe(0)
    await waitFor(() => expect(screen.getByTestId('chat-send')).toBeEnabled())
  })

  it('forgets the saved draft as soon as the words are sent', async () => {
    const host = installHost()
    const user = userEvent.setup()
    renderChat()

    const field = await screen.findByTestId('chat-composer')
    await user.type(field, '你好')
    expect(draftSlot('new')).toContain('你好')
    await user.click(await screen.findByTestId('chat-send'))
    await waitFor(() => expect(host.sends()).toBe(1))
    // The field is empty from this frame on, so the slot clears with it: a new
    // conversation must not resurrect the message it already sent.
    await waitFor(() => expect(draftSlot('new')).toBeNull())

    cleanup()
    renderChat()
    await waitFor(() => expect(screen.getByTestId('chat-composer')).toHaveValue(''))
    // The conversation it created carries no draft of its own either.
    expect(draftSlot('pi-new')).toBeNull()
  })

  it('sends once when the button is pressed twice in a row', async () => {
    const host = installHost()
    const user = userEvent.setup()
    renderChat()

    const field = await screen.findByTestId('chat-composer')
    await user.type(field, '只发一次')
    const send = await screen.findByTestId('chat-send')
    // Two presses on the same frame: the field is emptied by the first one, so
    // there is nothing left for the second to send.
    fireEvent.click(send)
    fireEvent.click(send)
    await waitFor(() => expect(host.sends()).toBe(1))
    expect(host.sends()).toBe(1)
    expect(draftSlot('new')).toBeNull()
  })

  it('keeps the words when the turn is refused', async () => {
    const host = installHost({ sessions: ['s-1'], refuseSend: true })
    const user = userEvent.setup()
    window.localStorage.setItem('anvil.chat.session', 's-1')
    renderChat()

    await waitFor(() =>
      expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('s-1'),
    )
    await user.type(screen.getByTestId('chat-composer'), '这一条会失败')
    await user.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(host.sends()).toBe(1))

    // The refusal puts the sentence back in the draft slot — not in the field,
    // where the reader may already be writing the next message.
    await waitFor(() => expect(draftSlot('s-1')).toContain('这一条会失败'), { timeout: 5000 })
    expect(screen.getByTestId('chat-composer')).toHaveValue('')

    cleanup()
    renderChat()
    await waitFor(() =>
      expect(screen.getByTestId('chat-composer')).toHaveValue('这一条会失败'),
    )
  })

  it('keeps words typed while the turn they follow is still in flight', async () => {
    const host = installHost({ sessions: ['s-1'], holdSend: true })
    const user = userEvent.setup()
    window.localStorage.setItem('anvil.chat.session', 's-1')
    renderChat()

    await waitFor(() =>
      expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('s-1'),
    )
    const field = screen.getByTestId('chat-composer')
    await user.type(field, '第一条')
    await user.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(host.sends()).toBe(1))

    // The answer is not in yet and the reader starts the next message — in the
    // same conversation, so the same draft slot.
    await user.type(screen.getByTestId('chat-composer'), '第二条')
    expect(draftSlot('s-1')).toContain('第二条')

    // The late confirmation may only ever speak for the words it accepted.
    host.releaseSend()
    await waitFor(() =>
      expect(screen.queryByTestId('chat-message-streaming')).toBeNull(),
      { timeout: 5000 },
    )
    expect(draftSlot('s-1')).toContain('第二条')

    cleanup()
    renderChat()
    await waitFor(() =>
      expect(screen.getByTestId('chat-composer')).toHaveValue('第二条'),
    )
  })

  it('never lets a refusal overwrite the words typed after it', async () => {
    const host = installHost({ sessions: ['s-1'], refuseSend: true })
    const user = userEvent.setup()
    window.localStorage.setItem('anvil.chat.session', 's-1')
    renderChat()

    await waitFor(() =>
      expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('s-1'),
    )
    await user.type(screen.getByTestId('chat-composer'), '会失败的一条')
    await user.click(screen.getByTestId('chat-send'))
    await waitFor(() => expect(host.sends()).toBe(1))
    await user.type(screen.getByTestId('chat-composer'), '更晚的一条')

    // The refusal lands (its notice is the first sign) and must keep the newer
    // sentence: the slot already belongs to it.
    await waitFor(() => expect(screen.getByTestId('chat-notice')).toBeInTheDocument(), {
      timeout: 5000,
    })
    // Flush the microtasks the promise chain still owes, so the write-back has
    // had its chance before the assertion.
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(draftSlot('s-1')).toContain('更晚的一条')

    cleanup()
    renderChat()
    await waitFor(() =>
      expect(screen.getByTestId('chat-composer')).toHaveValue('更晚的一条'),
    )
  })

  it('keeps attachments inside the conversation they were attached to', async () => {
    installHost({ sessions: ['s-1', 's-2'] })
    const user = userEvent.setup()
    window.localStorage.setItem('anvil.chat.session', 's-1')
    renderChat()

    // The page adopts the stored conversation on entry; the mention list is
    // that conversation's project files, so wait for it to be the one on screen.
    await waitFor(() =>
      expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('s-1'),
    )
    const field = screen.getByTestId('chat-composer')
    await user.type(field, '@')
    const entry = await screen.findByTestId('chat-mention-entry')
    await user.click(entry)
    expect(screen.getByTestId('chat-attachments')).toHaveTextContent('plan.md')
    await user.type(screen.getByTestId('chat-composer'), ' 看一下这个')

    // Switching conversations inside the page, the way the sidebar does it.
    // The chip and the sentence were this conversation's, not the next one's.
    await user.click(within(screen.getByTestId('chat-history')).getByText('s-2'))
    await waitFor(() =>
      expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('s-2'),
    )
    expect(screen.queryByTestId('chat-attachments')).toBeNull()
    expect(screen.getByTestId('chat-composer')).toHaveValue('')

    // …and coming back to the first one restores exactly its own draft.
    await user.click(within(screen.getByTestId('chat-history')).getByText('s-1'))
    await waitFor(() =>
      expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('s-1'),
    )
    await waitFor(() =>
      expect(screen.getByTestId('chat-attachments')).toHaveTextContent('plan.md'),
    )
    await waitFor(() => expect(screen.getByTestId('chat-composer')).toHaveValue(' 看一下这个'))
  })
})

describe('typing into the real field', () => {
  it('never sends while an input method is composing, under either shortcut', async () => {
    for (const shortcut of ['enter', 'ctrl-enter'] as const) {
      cleanup()
      window.localStorage.clear()
      window.sessionStorage.clear()
      window.localStorage.setItem('anvil.chat.sendShortcut', shortcut)
      const host = installHost()
      renderChat()

      const field = await screen.findByTestId('chat-composer')
      await waitFor(() => expect(screen.getByTestId('chat-send')).toBeInTheDocument())
      fireEvent.change(field, { target: { value: '迁移' } })
      expect(field).toHaveValue('迁移')
      expect(screen.getByTestId('chat-send')).toBeEnabled()

      // The candidate window owns Enter: both the flag every browser sets and
      // the keyCode Windows sends for it.
      fireEvent.keyDown(field, { key: 'Enter', isComposing: true })
      fireEvent.keyDown(field, { key: 'Enter', keyCode: 229 })
      expect(host.sends()).toBe(0)
      expect(field).toHaveValue('迁移')

      // The same Enter key, once the word is chosen, is one send.
      fireEvent.keyDown(field, {
        key: 'Enter',
        ctrlKey: shortcut === 'ctrl-enter',
      })
      await waitFor(() => expect(host.sends()).toBe(1))
    }
  })
})

describe('the welcome group', () => {
  it('centres heading and field above the optical middle and drops to the bottom on a short window', async () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
    const blank = css.slice(css.indexOf('.chat-thread-col.is-blank {'), css.indexOf('}', css.indexOf('.chat-thread-col.is-blank {')))
    // 44% of the available height: the centring container pushes the group up
    // by half of its own bottom padding.
    expect(blank).toContain('justify-content: center')
    expect(blank).toContain('padding-bottom: 12vh')
    // Under 660px there is no room to centre in: the group sits at the bottom.
    expect(css).toContain('@media (max-height: 660px)')
    expect(css).toContain('justify-content: flex-end')

    // The cap on a growing draft is a share of the available height, and the
    // field scrolls internally past it — `useAutoGrow` already reports that.
    expect(css).toContain('max-height: min(30vh, 240px)')
    expect(css).toContain(".chat-composer textarea[data-overflow='true']")
  })
})
