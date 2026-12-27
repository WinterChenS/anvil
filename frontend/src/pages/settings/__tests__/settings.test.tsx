import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { SETTINGS_SECTIONS } from '../SettingsPage'

function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(cleanup)

describe('settings sections', () => {
  it('declares the sections in order', () => {
    // 记忆 and 会议 are this build's own additions: the prototype has no memory
    // surface (the two layers are why it exists) and no per-feature settings
    // for the recorder.
    expect(SETTINGS_SECTIONS).toEqual([
      'general',
      'models',
      'runtime',
      'meeting',
      'superbot',
      'observability',
      'memory',
      'security',
    ])
  })

  it('renders the general pane with the real theme and language controls', () => {
    renderAt('/settings')
    expect(screen.getByTestId('settings-page')).toBeInTheDocument()
    expect(screen.getByRole('heading', { level: 1, name: '系统设置' })).toBeInTheDocument()
    expect(screen.getByTestId('settings-workspace')).toBeInTheDocument()
    expect(screen.getByTestId('theme-status')).toBeInTheDocument()
    // One language control only: the general pane's select is the real one.
    expect(screen.getAllByLabelText('界面语言')).toHaveLength(1)
    expect(screen.getByTestId('settings-notify-completion')).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByTestId('settings-notify-test')).toHaveTextContent('发送测试通知')
    expect(screen.getByTestId('settings-notifications')).toHaveTextContent(
      '仅当 Anvil 不在前台（其他应用聚焦、窗口最小化或隐藏）才发送系统通知',
    )
    expect(screen.getByLabelText('本地工作区名称')).toBeDisabled()
    expect(screen.queryByTestId('settings-provider-row')).toBeNull()
    // Time follows the machine; a second clock to configure was only a place
    // for the two to disagree.
    expect(screen.queryByLabelText('默认时区')).toBeNull()
    // The model answers in whatever language the conversation is in; a second
    // language control here only invited the two to disagree.
    expect(screen.queryByLabelText('Agent 默认回复语言')).toBeNull()
  })

  it('navigates between sections and updates the URL hash', async () => {
    const user = userEvent.setup()
    renderAt('/settings')
    await user.click(screen.getByTestId('settings-nav-models'))
    await waitFor(() => expect(screen.getByTestId('settings-models-empty')).toBeInTheDocument())
    expect(screen.getByTestId('settings-nav-models')).toHaveAttribute('aria-current', 'true')
    await user.click(screen.getByTestId('settings-nav-runtime'))
    expect(screen.getByTestId('settings-runtime-empty')).toBeInTheDocument()
    await user.click(screen.getByTestId('settings-nav-superbot'))
    expect(screen.getByTestId('settings-superbot-panel')).toHaveAttribute('data-state', 'unavailable')
    expect(screen.getByTestId('settings-nav-superbot')).toHaveAttribute('aria-current', 'true')
    await user.click(screen.getByTestId('settings-nav-observability'))
    expect(await screen.findByTestId('settings-usage-empty')).toBeInTheDocument()
    await user.click(screen.getByTestId('settings-nav-security'))
    expect(screen.getByTestId('settings-security-empty')).toBeInTheDocument()
  })

  it('opens a section from a deep link', async () => {
    renderAt('/settings#models')
    expect(screen.getByTestId('settings-models-empty')).toBeInTheDocument()
    expect(screen.getByTestId('settings-nav-models')).toHaveAttribute('aria-current', 'true')
  })

  it('filters the section list and shows an empty state', async () => {
    const user = userEvent.setup()
    renderAt('/settings')
    await user.type(screen.getByTestId('settings-nav-search'), '模型')
    expect(screen.getByTestId('settings-nav-models')).toBeInTheDocument()
    expect(screen.queryByTestId('settings-nav-runtime')).toBeNull()
    await user.type(screen.getByTestId('settings-nav-search'), '不存在')
    expect(screen.getByTestId('settings-nav-empty')).toHaveTextContent('没有匹配的设置分区')
    await user.clear(screen.getByTestId('settings-nav-search'))
    await user.type(screen.getByTestId('settings-nav-search'), '主动跟进')
    expect(screen.getByTestId('settings-nav-superbot')).toBeInTheDocument()
    expect(screen.queryByTestId('settings-nav-models')).toBeNull()
  })

  it('switches the interface language from the general pane', async () => {
    const user = userEvent.setup()
    renderAt('/settings')
    await user.selectOptions(screen.getByLabelText('界面语言'), 'en-US')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByRole('heading', { level: 1, name: 'System settings' })).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Notify when a turn finishes' })).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByTestId('settings-notify-test')).toHaveTextContent('Send test notification')
    expect(screen.getByTestId('settings-notifications')).toHaveTextContent(
      'only while Anvil is in the background (another app focused, or the window minimized or hidden)',
    )
  })

  it('lets the reader hide the token counts under each reply', async () => {
    const user = userEvent.setup()
    renderAt('/settings')
    const toggle = screen.getByTestId('settings-show-usage')
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    // The chat page reads the same key, so the choice survives a navigation.
    expect(window.localStorage.getItem('anvil.chat.showUsage')).toBe('0')
  })

  it('lets the reader choose whether closing the window stays in the background', async () => {
    const user = userEvent.setup()
    renderAt('/settings')
    const toggle = screen.getByTestId('settings-close-to-background')
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'true')
  })

  it('switches the theme from the pane and stays where the reader is', async () => {
    const user = userEvent.setup()
    renderAt('/settings')
    expect(screen.getByTestId('settings-workspace')).toBeInTheDocument()

    await user.click(screen.getByRole('radio', { name: '深色' }))
    await waitFor(() => expect(document.documentElement.dataset.theme).toBe('dark'))
    // The choice is stored under the page's own key, and the pane did not move.
    expect(window.localStorage.getItem('anvil.theme')).toBe('dark')
    expect(screen.getByTestId('settings-workspace')).toBeInTheDocument()
    expect(screen.getByTestId('settings-nav-general')).toHaveAttribute('aria-current', 'true')
  })

  it('switches the language from the pane and stays where the reader is', async () => {
    const user = userEvent.setup()
    renderAt('/settings')
    await user.selectOptions(screen.getByLabelText('界面语言'), 'en-US')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    // Every label is re-rendered, the section is not left, and the anchor in the
    // address stays what it was.
    expect(screen.getByTestId('settings-workspace')).toBeInTheDocument()
    expect(screen.getByTestId('settings-nav-general')).toHaveAttribute('aria-current', 'true')
    expect(window.location.hash).toBe('')
  })

  it('applies settings immediately, so there is no save button', () => {
    renderAt('/settings')
    // Every control writes its preference on change; a page-level save would
    // imply the change had not happened yet.
    expect(screen.queryByRole('button', { name: '保存更改' })).toBeNull()
    expect(screen.queryByRole('button', { name: '检查配置' })).toBeNull()
  })
})

describe('settings notifications live controls', () => {
  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
  })

  function installNotificationsHost(options: {
    notify?: boolean
    failSet?: boolean
    failTest?: boolean
  } = {}) {
    let stored = options.notify ?? true
    const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
    const preferences = () => ({
      theme: 'system',
      systemDark: false,
      resolved: 'light',
      language: 'zh-CN',
      closeToBackground: true,
      notifyOnCompletion: stored,
    })
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push({ command, args })
        if (command === 'get_preferences') return preferences()
        if (command === 'set_preferences') {
          if (options.failSet) throw new Error('write preferences failed')
          if (typeof args?.notifyOnCompletion === 'boolean') stored = args.notifyOnCompletion
          return preferences()
        }
        if (command === 'notification_test') {
          if (options.failTest) throw new Error('notification daemon missing')
          return null
        }
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    return calls
  }

  it('loads and persists the real completion switch and sends a test notification', async () => {
    const user = userEvent.setup()
    const calls = installNotificationsHost({ notify: false })
    renderAt('/settings')
    const toggle = screen.getByTestId('settings-notify-completion')
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))

    await user.click(toggle)
    await waitFor(() =>
      expect(calls.some((call) => call.command === 'set_preferences')).toBe(true),
    )
    expect(calls.find((call) => call.command === 'set_preferences')?.args).toEqual({
      notifyOnCompletion: true,
    })
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByTestId('settings-notice')).toHaveTextContent('已开启：对话完成且 Anvil 不在前台时发送系统通知。')

    await user.click(screen.getByTestId('settings-notify-test'))
    await waitFor(() =>
      expect(calls.some((call) => call.command === 'notification_test')).toBe(true),
    )
    expect(screen.getByTestId('settings-notice')).toHaveTextContent('测试通知已发送。')
  })

  it('rolls the switch back when saving fails and reports test notification failures', async () => {
    const user = userEvent.setup()
    installNotificationsHost({ notify: true, failSet: true, failTest: true })
    renderAt('/settings')
    const toggle = screen.getByTestId('settings-notify-completion')
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'true'))

    await user.click(toggle)
    await waitFor(() => expect(screen.getByTestId('settings-notice')).toHaveAttribute('data-kind', 'error'))
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByTestId('settings-notice')).toHaveTextContent('write preferences failed')

    await user.click(screen.getByTestId('settings-notify-test'))
    await waitFor(() =>
      expect(screen.getByTestId('settings-notice')).toHaveTextContent('测试通知发送失败：notification daemon missing'),
    )
  })
})

describe('settings sample entry', () => {
  it('renders the provider table and the runtime cards', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=settings')
    expect(screen.getByTestId('sample-banner')).toHaveTextContent('原型样例数据')
    expect(screen.getByLabelText('本地工作区名称')).toHaveValue('Anvil 个人工作区')
    await user.click(screen.getByTestId('settings-nav-models'))
    expect(screen.getAllByTestId('settings-provider-row')).toHaveLength(3)
    expect(screen.getByTestId('settings-models')).toHaveTextContent('gpt-5.1')
    expect(screen.getByTestId('settings-models')).toHaveTextContent('sk-proj-••••7K2P')
    await user.type(screen.getByLabelText('搜索供应商或模型'), 'gemini')
    expect(screen.getAllByTestId('settings-provider-row')).toHaveLength(1)
    await user.clear(screen.getByLabelText('搜索供应商或模型'))
    await user.type(screen.getByLabelText('搜索供应商或模型'), '不存在')
    expect(screen.getByText('没有匹配的供应商或模型')).toBeInTheDocument()

    await user.click(screen.getByTestId('settings-nav-runtime'))
    expect(screen.getAllByTestId('settings-runtime-card')).toHaveLength(3)
    expect(screen.getByTestId('settings-runtime')).toHaveTextContent('pi · v0.48.2')
  })

  it('keeps the notification sample fixtures without the live controls', () => {
    renderAt('/?sample=settings')
    const card = screen.getByTestId('settings-notifications')
    expect(card).toHaveTextContent('待确认操作')
    expect(card).toHaveTextContent('定时任务失败')
    expect(card).toHaveTextContent('每周用量摘要')
    expect(card.querySelectorAll('[role="switch"]')).toHaveLength(3)
    expect(screen.queryByTestId('settings-notify-completion')).toBeNull()
    expect(screen.queryByTestId('settings-notify-test')).toBeNull()
  })

  it('keeps the isolated sample entry when switching sections', async () => {
    const user = userEvent.setup()
    renderAt('/__sample/settings')
    expect(screen.getByTestId('settings-page')).toHaveAttribute('data-sample', 'true')
    await user.click(screen.getByTestId('settings-nav-models'))
    // The section switch must not drop back to the normal entry, which would
    // hide the fixtures the native case asserts against.
    expect(screen.getByTestId('settings-page')).toHaveAttribute('data-sample', 'true')
    expect(screen.getAllByTestId('settings-provider-row')).toHaveLength(3)
  })

  it('changes the default permission mode and reports it', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=settings#runtime')
    expect(screen.getByTestId('settings-permission-summary')).toHaveTextContent('中风险与高风险确认')
    await user.click(screen.getByRole('radio', { name: /完全控制/ }))
    expect(screen.getByTestId('settings-permission-summary')).toHaveTextContent('完全控制')
    expect(screen.getByTestId('settings-notice')).toHaveTextContent('样例模式：默认权限切换为「完全控制」未接入')
  })

  it('switches the observability tabs and renders their tables', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=settings#observability')
    expect(screen.getByTestId('settings-usage')).toHaveTextContent('6.2M')
    expect(screen.getByTestId('settings-usage')).toHaveTextContent('$58.40')
    expect(screen.getByTestId('settings-audit-chart')).toHaveAttribute('role', 'img')
    expect(
      screen.getByTestId('settings-audit-chart').querySelectorAll('[data-testid="settings-audit-chart-point"]'),
    ).toHaveLength(7)
    expect(screen.getByTestId('settings-audit-by-model').querySelector('svg[role="img"]')).toBeInTheDocument()
    expect(screen.getByTestId('settings-audit-by-agent').querySelector('svg[role="img"]')).toBeInTheDocument()
    await user.click(screen.getByRole('tab', { name: '链路' }))
    expect(screen.getAllByTestId('settings-trace-row')).toHaveLength(4)
    expect(screen.getByTestId('settings-traces')).toHaveTextContent('tr_8f2c91a4')
    await user.click(screen.getByRole('tab', { name: '执行' }))
    expect(screen.getAllByTestId('settings-execution-row')).toHaveLength(4)
    expect(screen.getByTestId('settings-executions')).toHaveTextContent('shell_exec')
  })

  it('renders the security rules, audit rows and environment variables', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=settings#security')
    expect(screen.getByTestId('settings-security-rules')).toHaveTextContent('文件删除与覆盖')
    expect(screen.getByTestId('settings-audit')).toHaveTextContent('敏感参数脱敏')
    expect(screen.getByTestId('settings-data')).toHaveTextContent('清除本地运行数据')
    await user.click(screen.getByTestId('settings-nav-runtime'))
    expect(screen.getAllByTestId('settings-env-row')).toHaveLength(4)
    expect(screen.getByTestId('settings-env')).toHaveTextContent('SENTRY_AUTH_TOKEN')
  })

  it('translates the section list and the provider table', async () => {
    const user = userEvent.setup()
    window.localStorage.setItem('anvil.language', 'en-US')
    renderAt('/?sample=settings#models')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByTestId('settings-nav-models')).toHaveTextContent('Models')
    expect(screen.getByTestId('settings-models')).toHaveTextContent('Available models')
    expect(screen.getAllByTestId('settings-provider-row')[0]).toHaveTextContent('Available')
    await user.click(screen.getByTestId('settings-nav-security'))
    expect(screen.getByTestId('settings-security-rules')).toHaveTextContent('Risk rules')
  })
})

describe('settings responsive contract', () => {
  it('declares the sidebar layout, its collapse and scrollable tables', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/settings/settings.css'), 'utf8')
    expect(css).toContain('grid-template-columns: 188px minmax(0, 1fr)')
    expect(css).toContain('@media (max-width: 900px)')
    expect(css).toContain('@media (max-width: 620px)')
    expect(css).toContain('overflow-x: auto')
    expect(css).toContain('min-width: 0')
  })

  it('keeps the theme cards inside the general pane', () => {
    renderAt('/settings')
    expect(screen.getByRole('heading', { name: '主题' })).toBeInTheDocument()
    expect(screen.queryByTestId('settings-provider-row')).toBeNull()
  })
})

describe('settings runtime extensions', () => {
  const missing = {
    installed: false,
    agentDir: 'C:/Users/A/.pi/agent',
    extensionDir: 'C:/Users/A/.pi/agent/extensions/subagent',
    source: 'C:/pi/node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent',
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
    updateAvailable: false,
    installedDigest: 'aaaa',
    sourceDigest: 'aaaa',
  }

  function installRuntimeHost(status: typeof missing = missing) {
    const calls: string[] = []
    const snapshot = {
      agents: [],
      runtimes: [
        {
          id: 'pi:abc',
          runtimeId: 'pi',
          displayName: 'Pi Agent',
          version: '1.5.0',
          installPath: 'C:/Users/A/AppData/Local/pi-node/current/pi.cmd',
          installSource: 'path',
          configPath: 'C:/Users/A/.pi/agent',
          status: 'available',
          capabilities: {
            models: 'supported',
            customModels: 'supported',
            skills: 'supported',
            tools: 'supported',
            mcp: 'supported',
            sessions: 'supported',
          },
          health: { checkedAt: '2026-11-17T00:00:00Z', latencyMs: 12, detail: null },
          lastSeen: '2026-11-17T00:00:00Z',
          firstSeen: '2026-11-17T00:00:00Z',
          snapshotState: 'fresh',
          adapterRegistered: true,
        },
      ],
      models: [],
      skills: [],
      tools: [],
      mcp: [],
      syncs: [],
      adapterFailures: [],
      scannedAt: '2026-11-17T00:00:00Z',
    }
    const internals = {
      invoke: async (command: string) => {
        calls.push(command)
        if (command === 'catalog_snapshot' || command === 'catalog_sync_inventory') return snapshot
        if (command === 'pi_subagent_status') return status
        if (command === 'pi_subagent_install') return { written: 6, skipped: 0, status: installed }
        if (command === 'pi_subagent_update') return { written: 2, skipped: 3, status: installed }
        if (command === 'session_list') return { sessions: [], total: 0 }
        if (command === 'session_projects') return []
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    return calls
  }

  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
  })

  it('has no shell picker: the interpreter is resolved when a command runs', async () => {
    const calls = installRuntimeHost()
    renderAt('/settings#runtime')
    await screen.findByTestId('settings-runtime')
    // No shellPath to configure means no control here and no host reads for it.
    expect(screen.queryByTestId('settings-shell-select')).not.toBeInTheDocument()
    expect(calls).not.toContain('shell_state')
    expect(calls).not.toContain('shell_set')
  })

  it('installs the subagent at startup, so the runtime page has no install card', async () => {
    const calls = installRuntimeHost()
    renderAt('/settings#runtime')
    await screen.findByTestId('settings-runtime')
    // Delegation ships with the bundled runtime: the host installs it before
    // the page opens, and the runtime page no longer offers to manage it.
    expect(screen.queryByTestId('settings-extensions')).not.toBeInTheDocument()
    expect(calls).not.toContain('pi_subagent_install')
  })

})
