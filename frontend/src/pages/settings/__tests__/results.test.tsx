// Settings, told apart: a saved setting, a probe that passed, a probe that did
// not, and an authorization that failed.
//
// These run through the settings page itself, because that is where a reader
// meets the results: the models pane is reached from the section list, the
// meeting pane from the recorder, and every outcome is rendered by the page the
// reader is actually looking at. The host is mocked at the command boundary, so
// the assertions can also count what was asked for.

import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

const runtime = {
  id: 'pi:abc',
  runtimeId: 'pi',
  displayName: 'Pi Agent',
  version: '1.5.0',
  installPath: 'C:/pi/pi.cmd',
  installSource: 'path',
  configPath: 'C:/Users/A/.pi/agent',
  status: 'available',
  capabilities: {},
  health: { checkedAt: '2026-12-13T00:00:00Z', latencyMs: 12, detail: null },
  lastSeen: '2026-12-13T00:00:00Z',
  firstSeen: '2026-12-13T00:00:00Z',
  snapshotState: 'fresh',
  adapterRegistered: true,
}

const model = {
  runtimeId: 'pi',
  modelId: 'auto/fast',
  displayName: 'Fast',
  origin: 'discovered',
  protocol: null,
  endpoint: null,
  verified: true,
  verifiedAt: null,
  isDefault: true,
  enabled: true,
  updatedAt: '2026-12-13T00:00:00Z',
  hasCredential: true,
}

const provider = {
  id: 'anthropic',
  name: 'Anthropic',
  baseUrl: 'https://api.anthropic.com',
  api: 'anthropic-messages',
  keyEnv: 'ANTHROPIC_API_KEY',
  supportsKey: true,
  oauthLabel: 'Claude Pro/Max',
  oauthSubscription: true,
  extra: [],
  credential: null,
  source: 'builtin',
  baseUrlOverride: null,
  keyHint: null,
  models: [],
}

/**
 * The host a settings page talks to: one runtime with one model, one provider
 * that can be signed in, an audit ledger, and whatever outcomes the test asks
 * for on the two probes.
 */
function installHost(
  options: {
    verify?: { ok: boolean; detail?: string }
    login?: 'ok' | 'fail'
    exportAudit?: 'ok' | 'fail'
    revealAudit?: 'ok' | 'fail'
  } = {},
): Call[] {
  const calls: Call[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'catalog_snapshot':
        case 'catalog_sync_inventory':
        // A sync answers with the catalog it just rescanned; a `null` here is
        // how the page would lose every row it was showing.
        case 'catalog_sync':
        case 'catalog_refresh':
          return {
            agents: [],
            runtimes: [runtime],
            models: [model],
            skills: [],
            tools: [],
            mcp: [],
            syncs: [],
            adapterFailures: [],
            scannedAt: '2026-12-13T00:00:00Z',
          }
        case 'catalog_verify_model':
          return options.verify ?? { ok: true, detail: null }
        case 'pi_providers':
          return {
            accounts: [provider],
            authPath: 'C:/Users/A/.pi/agent/auth.json',
            modelsPath: 'C:/Users/A/.pi/agent/models.json',
            customApis: ['openai-completions'],
            warnings: [],
          }
        case 'pi_provider_login':
          if (options.login === 'fail') throw new Error('OAuth 启动失败：端口被占用')
          return 'session-1'
        case 'session_audit':
          return {
            period: '30',
            since: '2026-11-13',
            today: '2026-12-13',
            usage: { days: [], by_model: [], by_agent: [], totals: { calls: 0, tools: 0, tokens: 0, input: 0, output: 0, cached: 0, reported: false } },
            traces: [],
            executions: [],
          }
        case 'session_audit_export':
          if (options.exportAudit === 'fail') throw new Error('磁盘写入失败')
          return { path: 'D:/anvil-temp/audit.csv', rows: 12 }
        case 'library_reveal':
          if (options.revealAudit === 'fail') throw new Error('Finder 拒绝访问')
          return null
        default:
          return null
      }
    },
    transformCallback: (callback: (event: unknown) => void) => {
      void callback
      return 1
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const of = (calls: Call[], command: string) => calls.filter((call) => call.command === command)

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the results the models pane reports', () => {
  it('says a model check passed, and says so again when it fails', async () => {
    installHost({ verify: { ok: true } })
    renderAt('/settings#models')
    await screen.findByTestId('catalog-models')

    await userEvent.click(await screen.findByRole('button', { name: '验证' }))
    expect(await screen.findByText('auto/fast 验证通过')).toBeInTheDocument()

    cleanup()
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
    installHost({ verify: { ok: false, detail: 'HTTP 401' } })
    renderAt('/settings#models')
    await screen.findByTestId('catalog-models')
    await userEvent.click(await screen.findByRole('button', { name: '验证' }))
    // The two outcomes are different sentences, not one banner with a colour.
    expect(await screen.findByText('验证未通过：HTTP 401')).toBeInTheDocument()
    expect(screen.queryByText('auto/fast 验证通过')).toBeNull()
  })

  it('reports a refused authorization without claiming the provider connected', async () => {
    const calls = installHost({ login: 'fail' })
    renderAt('/settings#models')
    await screen.findByTestId('catalog-providers')

    await userEvent.click(await screen.findByRole('button', { name: '网页登录' }))
    const dialog = await screen.findByTestId('provider-login-dialog')
    expect(await within(dialog).findByText(/OAuth 启动失败/)).toBeInTheDocument()
    // Nothing was written: the failure did not reach a credential command.
    expect(of(calls, 'pi_provider_login')).toHaveLength(1)
    expect(of(calls, 'pi_provider_set_key')).toHaveLength(0)
  })

  it('keeps the models pane when the reader leaves the section and comes back', async () => {
    const calls = installHost()
    renderAt('/settings#models')
    await screen.findByTestId('catalog-models')
    const firstRead = of(calls, 'catalog_snapshot').length

    await userEvent.click(screen.getByTestId('settings-nav-general'))
    expect(screen.getByTestId('settings-workspace')).toBeInTheDocument()
    await userEvent.click(screen.getByTestId('settings-nav-models'))
    await screen.findByTestId('catalog-models')
    // The pane is rebuilt from the host, not from a cached half-render.
    expect(of(calls, 'catalog_snapshot').length).toBeGreaterThan(firstRead)
    expect(screen.getByTestId('settings-models')).toHaveTextContent('auto/fast')
  })
})

describe('the page-level result bar', () => {
  it('marks a finished export as a success and a refused one as a failure', async () => {
    const calls = installHost({ exportAudit: 'ok' })
    renderAt('/settings#security')
    await userEvent.click(await screen.findByTestId('settings-audit-generate'))
    const ok = await screen.findByTestId('settings-notice')
    expect(ok).toHaveAttribute('data-kind', 'ok')
    expect(ok).toHaveAttribute('role', 'status')
    expect(ok).toHaveTextContent('D:/anvil-temp/audit.csv')
    await userEvent.click(await screen.findByTestId('settings-notice-reveal'))
    await waitFor(() => {
      const reveal = of(calls, 'library_reveal')
      expect(reveal).toHaveLength(1)
      expect(reveal[0].args).toEqual({ path: 'D:/anvil-temp/audit.csv' })
    })

    cleanup()
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
    installHost({ exportAudit: 'fail' })
    renderAt('/settings#security')
    await userEvent.click(await screen.findByTestId('settings-audit-generate'))
    const failed = await screen.findByTestId('settings-notice')
    // A failed export is an alert, not a quiet status line with the same tone
    // as a stored setting.
    expect(failed).toHaveAttribute('data-kind', 'error')
    expect(failed).toHaveAttribute('role', 'alert')
    expect(failed).toHaveTextContent('磁盘写入失败')
  })

  it('turns a failed folder reveal into an error notice', async () => {
    const calls = installHost({ exportAudit: 'ok', revealAudit: 'fail' })
    renderAt('/settings#security')
    await userEvent.click(await screen.findByTestId('settings-audit-generate'))
    await userEvent.click(await screen.findByTestId('settings-notice-reveal'))
    await waitFor(() => expect(of(calls, 'library_reveal')).toHaveLength(1))
    const failed = await screen.findByTestId('settings-notice')
    expect(failed).toHaveAttribute('data-kind', 'error')
    expect(failed).toHaveAttribute('role', 'alert')
    expect(failed).toHaveTextContent('无法打开文件夹：Finder 拒绝访问')
    expect(screen.queryByTestId('settings-notice-reveal')).toBeNull()
  })

  it('does not show the folder action for a sample export', async () => {
    renderAt('/?sample=settings#security')
    await userEvent.click(await screen.findByTestId('settings-audit-generate'))
    expect(screen.getByTestId('settings-notice')).toHaveTextContent('样例模式：审计日志导出未接入')
    expect(screen.queryByTestId('settings-notice-reveal')).toBeNull()
  })
})

describe('the way in and back', () => {
  it('goes from the recorder to the meeting pane and back to the recorder', async () => {
    installHost()
    renderAt('/meetings')
    await userEvent.click(await screen.findByRole('link', { name: '会议设置' }))
    expect(await screen.findByTestId('settings-meeting')).toBeInTheDocument()
    expect(screen.getByTestId('settings-nav-meeting')).toHaveAttribute('aria-current', 'true')

    await userEvent.click(screen.getAllByRole('link', { name: '会议' })[0])
    await waitFor(() => expect(screen.getByRole('button', { name: '开始录制' })).toBeInTheDocument())
  })

  it('reaches the meeting pane from a deep link, as the recorder writes it', async () => {
    installHost()
    renderAt('/settings#meeting')
    expect(await screen.findByTestId('settings-meeting')).toBeInTheDocument()
    expect(screen.getByTestId('settings-nav-meeting')).toHaveAttribute('aria-current', 'true')
  })
})
