import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'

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
function installHost(options: { models?: unknown[]; sessions?: () => Promise<unknown> } = {}) {
  const snapshot = catalog(options.models ?? [])
  const internals = {
    invoke: async (command: string) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh' || command === 'catalog_sync_inventory') {
        return snapshot
      }
      if (command === 'session_list') {
        return options.sessions ? options.sessions() : { sessions: [], total: 0 }
      }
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
