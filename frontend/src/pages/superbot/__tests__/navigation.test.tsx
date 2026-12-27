import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { PREF_NAV_RESTORE_LEGACY } from '../../../preferences/flags'
import { DRAFT_STORE_KEY } from '../../chat/useComposerDrafts'
import { SUPERBOT_ROUTE } from '../../../shell/routes'
import { emptySuperbotContext, type SuperbotCommand, type SuperbotSnapshot } from '../client'

const disabledSnapshot: SuperbotSnapshot = {
  enabled: false,
  proactive: false,
  proactiveAutoReply: false,
  idleMinutes: 60,
  busy: false,
  messages: [],
  tasks: [],
  approvals: [],
  approvalHistory: [],
  pending: [],
  pendingHistory: [],
  goals: [],
  context: emptySuperbotContext(),
  capabilities: { version: 1, actions: [], capabilities: [] },
}

const CHAT_MODEL = {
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

function installHost({ withChat = false }: { withChat?: boolean } = {}) {
  let superbot = disabledSnapshot
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let callbackSeq = 0

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (command === 'plugin:event|listen') {
      const callback = callbacks.get(Number(args?.handler))
      if (callback) listeners.set(String(args?.event ?? ''), callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'superbot_snapshot') return superbot
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      if (request.type === 'configure') {
        superbot = {
          ...superbot,
          enabled: request.enabled ?? superbot.enabled,
          proactive: request.proactive ?? superbot.proactive,
          proactiveAutoReply: request.proactiveAutoReply ?? superbot.proactiveAutoReply,
          idleMinutes: request.idleMinutes ?? superbot.idleMinutes,
        }
      }
      return superbot
    }
    if (!withChat) return null
    if (command === 'catalog_snapshot' || command === 'catalog_refresh' || command === 'catalog_sync_inventory') {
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
        models: [CHAT_MODEL],
        catalogVersion: 2,
        scanning: false,
      }
    }
    if (command === 'session_list') return { sessions: [], total: 0 }
    if (command === 'session_projects') return []
    if (command === 'session_events') return []
    if (command === 'session_detail') return null
    if (command === 'workspace_defaults') {
      return { defaultWorkspace: 'C:\\anvil\\workspace', projectsRoot: 'C:\\anvil\\projects' }
    }
    if (command === 'workspace_ensure') return 'C:\\anvil\\workspace'
    if (command === 'pi_subagent_status') {
      return { installed: false, canInstall: false, extensionDir: '', detail: '' }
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

  return { calls, listeners }
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function primaryIds(container: HTMLElement): string[] {
  return Array.from(container.querySelectorAll<HTMLElement>('[data-nav-entry][data-group="primary"]')).map(
    (entry) => entry.id,
  )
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

describe('super bot navigation', () => {
  it('puts Super Bot in the Bot slot while keeping /agents in the tools menu', async () => {
    installHost()
    const user = userEvent.setup()
    const { container } = renderAt('/')

    const primary = Array.from(container.querySelectorAll<HTMLElement>('[data-nav-entry][data-group="primary"]'))
    expect(primary.map((entry) => entry.id)).toEqual([
      'nav-workbench',
      'nav-chat',
      'nav-meetings',
      'nav-superbot',
    ])
    const superbot = container.querySelector('#nav-superbot')
    expect(superbot).toHaveAttribute('href', '/superbot')
    expect(superbot).toHaveAttribute('aria-label', '超级 Bot')
    expect(primary.some((entry) => entry.id === 'nav-agents')).toBe(false)
    expect(screen.queryByTestId('superbot-page')).toBeNull()

    await user.click(screen.getByRole('button', { name: '工具与自动化' }))
    const botSettings = screen.getByRole('menuitem', { name: 'Bot 设置' })
    expect(botSettings).toHaveAttribute('href', '/agents')
    expect(botSettings).toHaveAttribute('data-route-path', '/agents')
    expect(botSettings).toHaveAttribute('data-group', 'tools')

    await user.click(botSettings)
    expect(await screen.findByTestId('agents-page')).toBeInTheDocument()
    expect(container.querySelector('.main')).toHaveAttribute('data-route', 'agents')
    expect(screen.getByTestId('page-marker')).toHaveTextContent('R0-06 agents · /agents')
  })

  it('keeps /agents working directly and loads /superbot as an independent lazy page', async () => {
    installHost()
    const first = renderAt('/agents')
    expect(await screen.findByTestId('agents-page')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-page')).toBeNull()
    first.unmount()

    const second = renderAt('/superbot')
    expect(await screen.findByTestId('superbot-page')).toBeInTheDocument()
    await screen.findByTestId('superbot-disabled')
    expect(screen.getByTestId('page-marker')).toHaveTextContent(SUPERBOT_ROUTE.marker)
    expect(second.container.querySelector('.main')).toHaveAttribute('data-route', 'superbot')
    expect(screen.queryByTestId('agents-page')).toBeNull()
  })

  it('keeps old routes and shortcuts, including Ctrl+K search, from the new page', async () => {
    installHost()
    const { container } = renderAt('/superbot')
    await screen.findByTestId('superbot-page')
    expect(container.querySelector('#nav-chat')).toHaveAttribute('href', '/chat')
    expect(container.querySelector('#nav-settings')).toHaveAttribute('href', '/settings')
    expect(container.querySelectorAll('[data-nav-entry]')).toHaveLength(12)

    fireEvent.keyDown(window, { key: 'k', ctrlKey: true })
    expect(await screen.findByRole('dialog', { name: '快速跳转' })).toBeInTheDocument()
  })

  it('offers a one-click fallback to restore the original navigation and persist it', async () => {
    installHost()
    const user = userEvent.setup()
    const { container } = renderAt('/')
    expect(primaryIds(container)).toEqual(['nav-workbench', 'nav-chat', 'nav-meetings', 'nav-superbot'])

    await user.click(screen.getByRole('button', { name: '工具与自动化' }))
    const fallback = screen.getByTestId('nav-restore-legacy')
    expect(fallback).toHaveTextContent('恢复原导航')
    await user.click(fallback)

    expect(primaryIds(container)).toEqual(['nav-workbench', 'nav-chat', 'nav-meetings', 'nav-agents'])
    expect(container.querySelector('#nav-superbot')).toBeNull()
    expect(container.querySelector('#tools-menu #nav-agents')).toBeNull()
    expect(window.localStorage.getItem(PREF_NAV_RESTORE_LEGACY)).toBe('1')
    expect(container.querySelector('#tools-menu #nav-settings')).not.toBeNull()

    await user.click(screen.getByRole('button', { name: '工具与自动化' }))
    expect(screen.getByTestId('nav-restore-legacy')).toHaveTextContent('恢复超级 Bot 导航')
    await user.click(screen.getByTestId('nav-restore-legacy'))
    expect(primaryIds(container)).toEqual(['nav-workbench', 'nav-chat', 'nav-meetings', 'nav-superbot'])
    expect(container.querySelector('#tools-menu #nav-agents')).not.toBeNull()
    expect(window.localStorage.getItem(PREF_NAV_RESTORE_LEGACY)).toBe('0')
  })

  it('honours a previously stored navigation fallback on load', async () => {
    installHost()
    window.localStorage.setItem(PREF_NAV_RESTORE_LEGACY, '1')
    const { container } = renderAt('/')
    expect(primaryIds(container)).toEqual(['nav-workbench', 'nav-chat', 'nav-meetings', 'nav-agents'])
    expect(container.querySelector('#nav-superbot')).toBeNull()
    expect(within(container.querySelector('#tools-menu') as HTMLElement).queryByText('Bot 设置')).toBeNull()
  })

  it('does not load Super Bot state or reset a normal chat draft when visiting the route', async () => {
    const host = installHost({ withChat: true })
    const user = userEvent.setup()
    renderAt('/chat')

    const composer = await screen.findByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    await user.type(composer, '普通对话草稿')
    expect(host.calls.some((call) => call.command === 'superbot_snapshot')).toBe(false)

    await user.click(screen.getByRole('link', { name: '超级 Bot' }))
    await screen.findByTestId('superbot-page')
    await screen.findByTestId('superbot-disabled')

    fireEvent.keyDown(window, { key: 'ArrowLeft', altKey: true })
    const back = await screen.findByTestId('chat-composer')
    await waitFor(() => expect(back).toHaveValue('普通对话草稿'))
    expect(JSON.parse(window.localStorage.getItem(DRAFT_STORE_KEY) ?? '{}')['__new__'].text).toBe(
      '普通对话草稿',
    )
    expect(host.calls.filter((call) => call.command === 'superbot_command')).toEqual([])
  })
})
