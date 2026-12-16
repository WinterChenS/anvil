import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { LanguageProvider } from '../../i18n/LanguageProvider'
import type { TauriInternals } from '../../host/tauri'
import {
  CatalogProvidersPanel,
  providerMatches,
  sortProviders,
} from '../ProvidersPanel'
import type { ProviderAccount, ProviderSnapshot } from '../client'

interface HostCall {
  command: string
  args?: Record<string, unknown>
}

function account(patch: Partial<ProviderAccount> & { id: string; name: string }): ProviderAccount {
  return {
    baseUrl: null,
    api: 'openai-completions',
    keyEnv: null,
    supportsKey: true,
    oauthLabel: null,
    oauthSubscription: false,
    extra: [],
    credential: null,
    source: 'builtin',
    baseUrlOverride: null,
    keyHint: null,
    models: [],
    ...patch,
  }
}

function providersFixture(): ProviderSnapshot {
  return {
    accounts: [
      account({
        id: 'anthropic',
        name: 'Anthropic',
        baseUrl: 'https://api.anthropic.com',
        api: 'anthropic-messages',
        keyEnv: 'ANTHROPIC_API_KEY',
        oauthLabel: 'Claude Pro/Max',
        oauthSubscription: true,
      }),
      account({
        id: 'deepseek',
        name: 'DeepSeek',
        keyEnv: 'DEEPSEEK_API_KEY',
        credential: 'api_key',
        keyHint: '••••1234',
      }),
      account({
        id: 'cloudflare-workers-ai',
        name: 'Cloudflare Workers AI',
        keyEnv: 'CLOUDFLARE_API_KEY',
        extra: [{ env: 'CLOUDFLARE_ACCOUNT_ID', label: 'Account ID', required: true }],
      }),
      account({
        id: 'my-gateway',
        name: 'my-gateway',
        source: 'custom',
        baseUrl: 'http://127.0.0.1:8080/v1',
        credential: 'api_key',
        keyHint: '••••9999',
        models: ['qwen3-coder', 'second-model'],
        modelLimits: [
          {
            id: 'qwen3-coder',
            contextWindow: 1_000_000,
            maxTokens: 384_000,
            overridden: true,
            reasoning: true,
            thinkingLevels: ['off', 'low', 'high'],
            reserveTokens: 16_384,
            keepRecentTokens: 20_000,
          },
        ],
      }),
    ],
    authPath: '/home/u/.pi/agent/auth.json',
    modelsPath: '/home/u/.pi/agent/models.json',
    customApis: ['openai-completions', 'anthropic-messages'],
    warnings: [],
  }
}

/**
 * What a provider answers when asked for its models.
 *
 * The numbers are the point: a model list without them is why a synced model
 * used to arrive needing a guess, and why the limits dialog had nothing to show
 * for a provider the reader had not corrected yet.
 */
function modelListFixture(providerId = 'my-gateway') {
  return {
    providerId,
    source: 'endpoint',
    models: [
      {
        id: 'qwen3-coder',
        name: 'qwen3-coder',
        protocol: null,
        endpoint: null,
        contextWindow: 1_000_000,
        maxTokens: 384_000,
      },
      {
        id: 'second-model',
        name: 'Second Model',
        protocol: null,
        endpoint: null,
        contextWindow: 32_768,
        maxTokens: 8_192,
      },
    ],
  }
}

type Handler = (event: unknown) => void

function installHost(
  overrides: Partial<Record<string, (args?: Record<string, unknown>) => unknown>> = {},
) {
  const calls: HostCall[] = []
  const handlers = new Map<number, Handler>()
  let nextId = 0
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      const override = overrides[command]
      if (override) return override(args)
      if (command === 'pi_providers') return providersFixture()
      if (command === 'pi_provider_set_key') return providersFixture()
      if (command === 'pi_provider_logout') return providersFixture()
      if (command === 'pi_provider_custom_save') return providersFixture()
      if (command === 'pi_provider_custom_remove') return providersFixture()
      if (command === 'pi_provider_model_limits') return providersFixture()
      if (command === 'pi_provider_models') return modelListFixture(args?.providerId as string)
      if (command === 'pi_provider_login') return 'session-1'
      return null
    },
    transformCallback: (callback: Handler) => {
      const id = ++nextId
      handlers.set(id, callback)
      return id
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return {
    calls,
    emit: (payload: unknown) => {
      for (const handler of handlers.values()) handler({ payload })
    },
  }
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

describe('provider accounts panel', () => {
  it('lists the providers pi supports with the credential stored for each', async () => {
    installHost()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    const panel = await screen.findByTestId('catalog-providers')
    expect(within(panel).getByText('已连接 2 / 4 个 pi 支持的供应商')).toBeTruthy()

    const deepseek = screen.getByTestId('provider-row-deepseek')
    expect(within(deepseek).getByText('DeepSeek')).toBeTruthy()
    expect(within(deepseek).getByText('已存 Key ••••1234')).toBeTruthy()
    expect(within(deepseek).getByTestId('provider-logout-deepseek')).toBeTruthy()

    // A provider that can sign in offers both ways, and says which plan it is.
    const anthropic = screen.getByTestId('provider-row-anthropic')
    expect(within(anthropic).getByTestId('provider-key-anthropic')).toBeTruthy()
    expect(within(anthropic).getByTestId('provider-login-anthropic')).toBeTruthy()
    expect(within(anthropic).getByText('Claude Pro/Max · Pro')).toBeTruthy()

    // A custom provider is recognisable and removable, not "not installed".
    const custom = screen.getByTestId('provider-row-my-gateway')
    expect(within(custom).getByText('自定义')).toBeTruthy()
    // A provider can carry hundreds of models: the row shows a few as tags and
    // counts the rest, instead of printing the whole list into the cell.
    expect(within(custom).getByTestId('provider-models-my-gateway')).toBeTruthy()
    expect(within(custom).getByText('qwen3-coder')).toBeTruthy()
    expect(within(custom).getByText('second-model')).toBeTruthy()
    expect(within(custom).getByTestId('provider-limits-badge-my-gateway')).toHaveTextContent(
      '上限 ×1',
    )
    expect(within(custom).getByTestId('provider-remove-my-gateway')).toBeTruthy()
  })

  it('filters by name and by connection state', async () => {
    installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )
    await screen.findByTestId('provider-row-anthropic')

    await user.type(screen.getByLabelText('搜索供应商'), 'cloud')
    await waitFor(() => expect(screen.queryByTestId('provider-row-deepseek')).toBeNull())
    expect(screen.getByTestId('provider-row-cloudflare-workers-ai')).toBeTruthy()

    await user.clear(screen.getByLabelText('搜索供应商'))
    await user.click(screen.getByRole('button', { name: '已连接' }))
    await waitFor(() => expect(screen.queryByTestId('provider-row-anthropic')).toBeNull())
    expect(screen.getByTestId('provider-row-deepseek')).toBeTruthy()
    expect(screen.getByTestId('provider-row-my-gateway')).toBeTruthy()
  })

  it('saves a key with the extra values the provider needs', async () => {
    const host = installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-key-cloudflare-workers-ai'))
    const dialog = await screen.findByTestId('provider-key-dialog')
    await user.type(within(dialog).getByLabelText('API Key'), 'cf-token-1')
    await user.type(within(dialog).getByLabelText('Account ID'), 'acc-9')
    await user.click(within(dialog).getByTestId('provider-key-save'))

    await waitFor(() => {
      const call = host.calls.find((entry) => entry.command === 'pi_provider_set_key')
      expect(call).toBeTruthy()
      expect(call?.args).toMatchObject({
        providerId: 'cloudflare-workers-ai',
        key: 'cf-token-1',
        env: [{ name: 'CLOUDFLARE_ACCOUNT_ID', value: 'acc-9' }],
      })
    })
    await waitFor(() => expect(screen.queryByTestId('provider-key-dialog')).toBeNull())
  })

  it('refuses an empty key before calling the host', async () => {
    const host = installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-key-deepseek'))
    const dialog = await screen.findByTestId('provider-key-dialog')
    await user.click(within(dialog).getByTestId('provider-key-save'))
    expect(await within(dialog).findByText('请填写 API Key')).toBeTruthy()
    expect(host.calls.some((entry) => entry.command === 'pi_provider_set_key')).toBe(false)
  })

  it('submits a custom provider with the model ids as chips', async () => {
    const host = installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('catalog-providers-custom'))
    const dialog = await screen.findByTestId('provider-custom-dialog')
    await user.type(within(dialog).getByLabelText('供应商 ID'), 'intranet')
    await user.type(within(dialog).getByLabelText('端点地址'), 'http://10.0.0.2:8080/v1')
    await user.type(within(dialog).getByLabelText('模型 ID'), 'qwen3-coder{enter}gpt-5.6-sol')
    await user.type(within(dialog).getByLabelText('API Key（可选）'), 'sk-local')
    await user.click(within(dialog).getByTestId('provider-custom-save'))

    await waitFor(() => {
      const call = host.calls.find((entry) => entry.command === 'pi_provider_custom_save')
      expect(call).toBeTruthy()
      expect(call?.args).toMatchObject({
        draft: {
          id: 'intranet',
          baseUrl: 'http://10.0.0.2:8080/v1',
          api: 'openai-completions',
          apiKey: 'sk-local',
          models: ['qwen3-coder', 'gpt-5.6-sol'],
        },
      })
    })
  })

  it('requires a model id for a custom provider', async () => {
    const host = installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('catalog-providers-custom'))
    const dialog = await screen.findByTestId('provider-custom-dialog')
    await user.type(within(dialog).getByLabelText('供应商 ID'), 'intranet')
    await user.type(within(dialog).getByLabelText('端点地址'), 'http://10.0.0.2:8080/v1')
    await user.click(within(dialog).getByTestId('provider-custom-save'))
    expect(await within(dialog).findByText('至少填写一个模型 ID')).toBeTruthy()
    expect(host.calls.some((entry) => entry.command === 'pi_provider_custom_save')).toBe(false)
  })

  it('merges a fetched model list with the ids already typed', async () => {
    const host = installHost({
      pi_provider_models_fetch: () => ({
        models: ['gpt-5.6-sol', 'qwen3-coder', 'deepseek-v4'],
        attempts: [
          { label: 'bearer', url: 'http://10.0.0.2:8080/v1/models', status: 200, models: 3, detail: null },
        ],
      }),
    })
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('catalog-providers-custom'))
    const dialog = await screen.findByTestId('provider-custom-dialog')
    await user.type(within(dialog).getByLabelText('供应商 ID'), 'intranet')
    await user.type(within(dialog).getByLabelText('端点地址'), 'http://10.0.0.2:8080/v1')
    await user.type(within(dialog).getByLabelText('模型 ID'), 'my-internal-model{enter}')
    await user.type(within(dialog).getByLabelText('API Key（可选）'), 'sk-local')
    await user.click(within(dialog).getByTestId('provider-custom-sync'))

    await waitFor(() =>
      expect(host.calls.some((entry) => entry.command === 'pi_provider_models_fetch')).toBe(true),
    )
    const call = host.calls.find((entry) => entry.command === 'pi_provider_models_fetch')
    expect(call?.args).toMatchObject({
      draft: {
        baseUrl: 'http://10.0.0.2:8080/v1',
        api: 'openai-completions',
        apiKey: 'sk-local',
      },
    })

    // A sync offers a checklist; nothing lands in the field until the reader
    // says so. All three are new, so all three start checked.
    const picker = await within(dialog).findByTestId('provider-custom-model-picker')
    expect(within(dialog).getByTestId('provider-custom-sync-note')).toHaveTextContent('已获取 3 个模型')
    expect(within(picker).getByText('gpt-5.6-sol')).toBeTruthy()
    expect(within(picker).getByText('qwen3-coder')).toBeTruthy()
    expect(within(picker).getByText('deepseek-v4')).toBeTruthy()
    await user.click(within(picker).getByTestId('provider-custom-models-add'))

    const field = within(dialog).getByTestId('provider-custom-models')
    expect(field).toHaveTextContent('my-internal-model')
    expect(field).toHaveTextContent('gpt-5.6-sol')
    expect(field).toHaveTextContent('deepseek-v4')
    expect(within(dialog).queryByTestId('provider-custom-model-picker')).toBeNull()

    await user.click(within(dialog).getByTestId('provider-custom-save'))
    await waitFor(() => {
      const saved = host.calls.find((entry) => entry.command === 'pi_provider_custom_save')
      expect(saved?.args).toMatchObject({
        draft: {
          models: ['my-internal-model', 'gpt-5.6-sol', 'qwen3-coder', 'deepseek-v4'],
        },
      })
    })
  })

  it('marks a fetched id the reader already added instead of adding it twice', async () => {
    installHost({
      pi_provider_models_fetch: () => ({
        models: ['qwen3-coder', 'gpt-5.6-sol'],
        attempts: [],
      }),
    })
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('catalog-providers-custom'))
    const dialog = await screen.findByTestId('provider-custom-dialog')
    await user.type(within(dialog).getByLabelText('端点地址'), 'http://10.0.0.2:8080/v1')
    await user.type(within(dialog).getByLabelText('模型 ID'), 'qwen3-coder{enter}')
    await user.click(within(dialog).getByTestId('provider-custom-sync'))

    const picker = await within(dialog).findByTestId('provider-custom-model-picker')
    const row = within(picker).getByText('qwen3-coder').closest('label') as HTMLElement
    expect(row).toHaveTextContent('已添加')
    expect(within(row).getByRole('checkbox')).toBeDisabled()
    // Only the one new id is offered, so the add button counts one.
    expect(within(picker).getByTestId('provider-custom-models-add')).toHaveTextContent(
      '添加选中的 1 个',
    )
  })

  it('reports what the sync tried when the provider lists nothing', async () => {
    installHost({
      pi_provider_models_fetch: () => ({
        models: [],
        attempts: [
          { label: 'bearer', url: 'http://10.0.0.2/models', status: 401, models: 0, detail: 'credential rejected' },
        ],
      }),
    })
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('catalog-providers-custom'))
    const dialog = await screen.findByTestId('provider-custom-dialog')
    await user.type(within(dialog).getByLabelText('端点地址'), 'http://10.0.0.2')
    await user.click(within(dialog).getByTestId('provider-custom-sync'))
    const error = await within(dialog).findByTestId('provider-custom-sync-error')
    expect(error).toHaveTextContent('没有获取到模型')
    expect(error).toHaveTextContent('credential rejected')
  })

  it('follows a browser sign-in through the host event stream', async () => {
    const host = installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-login-anthropic'))
    const dialog = await screen.findByTestId('provider-login-dialog')
    await waitFor(() =>
      expect(host.calls.some((entry) => entry.command === 'pi_provider_login')).toBe(true),
    )

    host.emit({
      sessionId: 'session-1',
      providerId: 'anthropic',
      kind: 'auth_url',
      url: 'https://claude.ai/oauth/authorize?x=1',
      instructions: 'Complete login in your browser',
      options: [],
    })

    await waitFor(() =>
      expect(within(dialog).getByTestId('provider-login-open')).toBeTruthy(),
    )
    expect(within(dialog).getByText('Complete login in your browser')).toBeTruthy()
    // The page opens the authorization URL itself, in the system browser.
    await waitFor(() =>
      expect(
        host.calls.some(
          (entry) =>
            entry.command === 'open_external' &&
            entry.args?.url === 'https://claude.ai/oauth/authorize?x=1',
        ),
      ).toBe(true),
    )

    host.emit({
      sessionId: 'session-1',
      providerId: 'anthropic',
      kind: 'done',
      options: [],
    })
    await waitFor(() =>
      expect(within(dialog).getByTestId('provider-login-done')).toHaveTextContent(
        'Anthropic 已登录',
      ),
    )
  })

  it('keeps a sign-in event that arrives before the command returns', async () => {
    // node loads pi's provider catalogue before the spawn call can answer, so
    // the authorization URL can beat the session id to the page. It used to be
    // dropped, and the dialog sat on "starting" while the browser never opened.
    const overrides: Record<string, (args?: Record<string, unknown>) => unknown> = {}
    const host = installHost(overrides)
    overrides.pi_provider_login = () => {
      host.emit({
        sessionId: 'session-1',
        providerId: 'anthropic',
        kind: 'auth_url',
        url: 'https://claude.ai/oauth/authorize?early=1',
        instructions: 'Complete login in your browser',
        options: [],
      })
      return 'session-1'
    }
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-login-anthropic'))
    const dialog = await screen.findByTestId('provider-login-dialog')
    await waitFor(() =>
      expect(within(dialog).getByTestId('provider-login-open')).toBeTruthy(),
    )
    await waitFor(() =>
      expect(
        host.calls.some(
          (entry) =>
            entry.command === 'open_external' &&
            entry.args?.url === 'https://claude.ai/oauth/authorize?early=1',
        ),
      ).toBe(true),
    )
  })

  it('answers a prompt the sign-in is waiting on', async () => {
    const host = installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-login-anthropic'))
    const dialog = await screen.findByTestId('provider-login-dialog')
    await waitFor(() =>
      expect(host.calls.some((entry) => entry.command === 'pi_provider_login')).toBe(true),
    )

    host.emit({
      sessionId: 'session-1',
      providerId: 'anthropic',
      kind: 'prompt',
      promptId: '1',
      promptKind: 'manual_code',
      message: 'Paste the redirect URL',
      options: [],
    })

    const answer = await within(dialog).findByTestId('provider-login-answer')
    await user.type(answer, 'http://localhost:53692/callback?code=abc')
    await user.click(within(dialog).getByTestId('provider-login-submit'))

    await waitFor(() => {
      const call = host.calls.find((entry) => entry.command === 'pi_provider_login_submit')
      expect(call?.args).toMatchObject({
        sessionId: 'session-1',
        promptId: '1',
        value: 'http://localhost:53692/callback?code=abc',
      })
    })
  })

  it('cancels the sign-in when the dialog closes', async () => {
    const host = installHost()
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-login-anthropic'))
    await screen.findByTestId('provider-login-dialog')
    await waitFor(() =>
      expect(host.calls.some((entry) => entry.command === 'pi_provider_login')).toBe(true),
    )
    await user.click(screen.getByTestId('provider-login-close'))
    await waitFor(() =>
      expect(
        host.calls.some(
          (entry) =>
            entry.command === 'pi_provider_login_cancel' &&
            entry.args?.sessionId === 'session-1',
        ),
      ).toBe(true),
    )
  })

  it('offers the provider catalogue and syncs picked ids, including installed ones', async () => {
    const imported: { providerId: string; models: unknown }[] = []
    const applied: unknown[] = []
    installHost({
      pi_provider_models: () => ({
        providerId: 'deepseek',
        source: 'catalogue',
        models: [
          {
            id: 'deepseek-flash',
            name: 'DeepSeek V4.1 Flash',
            protocol: 'openai-completions',
            endpoint: 'https://api.deepseek.com',
          },
          {
            id: 'deepseek-v4-pro',
            name: 'DeepSeek V4 Pro',
            protocol: 'openai-completions',
            endpoint: 'https://api.deepseek.com',
          },
        ],
      }),
      pi_provider_models_import: (args) => {
        imported.push(args as { providerId: string; models: unknown })
        return {}
      },
    })
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel installed={['deepseek-flash']} onCatalog={(snapshot) => applied.push(snapshot)} />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-sync-deepseek'))
    const dialog = await screen.findByTestId('provider-models-dialog')
    // One of the two is already in the catalog. It stays selectable: a second
    // sync has to refresh its window and thinking ladder, not skip it.
    const existing = within(dialog).getByText('DeepSeek V4.1 Flash').closest('label')
    expect(existing).toHaveTextContent('已添加')
    expect(within(existing as HTMLElement).getByRole('checkbox')).not.toBeDisabled()
    expect(within(dialog).getByTestId('provider-models-add')).toHaveTextContent('同步选中的 2 个')

    await user.click(within(dialog).getByTestId('provider-models-add'))
    await waitFor(() => expect(imported).toHaveLength(1))
    expect(imported[0].providerId).toBe('deepseek')
    expect(imported[0].models).toEqual([
      {
        id: 'deepseek-flash',
        name: 'DeepSeek V4.1 Flash',
        protocol: 'openai-completions',
        endpoint: 'https://api.deepseek.com',
      },
      {
        id: 'deepseek-v4-pro',
        name: 'DeepSeek V4 Pro',
        protocol: 'openai-completions',
        endpoint: 'https://api.deepseek.com',
      },
    ])
    // The import answer is the new catalog: the page applies it instead of
    // re-reading a runtime that just changed.
    expect(applied).toHaveLength(1)
    expect(await screen.findByText('已同步 DeepSeek 的 2 个模型')).toBeTruthy()
  })

  it('re-syncs a custom provider even when every id is already installed', async () => {
    const imported: { providerId: string; models: unknown }[] = []
    installHost({
      pi_provider_models: () => ({
        providerId: 'my-gateway',
        source: 'endpoint',
        models: [
          {
            id: 'qwen3-coder',
            name: 'qwen3-coder',
            protocol: 'openai-completions',
            endpoint: 'https://gateway.example/v1',
            contextWindow: 500_000,
            maxTokens: 128_000,
            thinkingLevels: ['off', 'low', 'high'],
          },
        ],
      }),
      pi_provider_models_import: (args) => {
        imported.push(args as { providerId: string; models: unknown })
        return {}
      },
    })
    const user = userEvent.setup()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel installed={['qwen3-coder']} />
      </LanguageProvider>,
    )

    await user.click(await screen.findByTestId('provider-sync-my-gateway'))
    const dialog = await screen.findByTestId('provider-models-dialog')
    expect(within(dialog).getByTestId('provider-models-add')).toHaveTextContent('同步选中的 1 个')
    await user.click(within(dialog).getByTestId('provider-models-add'))
    await waitFor(() => expect(imported).toHaveLength(1))
    expect(imported[0].models).toEqual([
      {
        id: 'qwen3-coder',
        name: 'qwen3-coder',
        protocol: 'openai-completions',
        endpoint: 'https://gateway.example/v1',
        contextWindow: 500_000,
        maxTokens: 128_000,
        thinkingLevels: ['off', 'low', 'high'],
      },
    ])
  })

  it('will not sync a provider that has no credential yet', async () => {
    installHost()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )
    const button = await screen.findByTestId('provider-sync-cloudflare-workers-ai')
    expect(button).toBeDisabled()
    expect(button).toHaveAttribute('title', '先配置凭据，再同步模型')
  })

  it('surfaces a broken credential store instead of showing an empty list', async () => {
    installHost({
      pi_providers: () => ({
        ...providersFixture(),
        accounts: [],
        warnings: ['/home/u/.pi/agent/auth.json does not parse (expected value at line 1)'],
      }),
    })
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )
    expect(await screen.findByTestId('catalog-providers-warning')).toHaveTextContent(
      'auth.json does not parse',
    )
  })
})

describe('model limits', () => {
  it('writes the window and output budget where pi reads them', async () => {
    const host = installHost()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    const row = await screen.findByTestId('provider-row-my-gateway')
    await userEvent.click(within(row).getByTestId('provider-limits-my-gateway'))

    const dialog = await screen.findByTestId('provider-limits-dialog')
    // The declared window is the number the gauge and pi's compaction threshold
    // both read, so it is shown as it stands before editing.
    const window = within(dialog).getByLabelText('qwen3-coder 的上下文窗口')
    expect(window).toHaveValue('1000000')

    await userEvent.clear(window)
    await userEvent.type(window, '65536')
    await userEvent.click(within(dialog).getByTestId('provider-limits-save'))

    await waitFor(() =>
      expect(host.calls.some((call) => call.command === 'pi_provider_model_limits')).toBe(true),
    )
    const call = host.calls.find((entry) => entry.command === 'pi_provider_model_limits')
    // The command takes one struct argument. Flat keys deserialise to nothing,
    // so this assertion is the one that keeps "save" from failing on the host.
    expect(call?.args).toMatchObject({
      draft: {
        providerId: 'my-gateway',
        modelId: 'qwen3-coder',
        contextWindow: 65536,
        maxTokens: 384000,
      },
    })
  })

  it('lets a provider pi ships with be corrected, starting from its own numbers', async () => {
    const host = installHost()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    // The button used to appear only for custom providers, which is the one
    // case where models.json holds the numbers anyway. A built-in provider's
    // list lives in pi's code, so the correction is an override — and that is
    // exactly the case where the sync cannot help.
    const row = await screen.findByTestId('provider-row-deepseek')
    await userEvent.click(within(row).getByTestId('provider-limits-deepseek'))

    const dialog = await screen.findByTestId('provider-limits-dialog')
    const window = within(dialog).getByLabelText('qwen3-coder 的上下文窗口')
    expect(window).toHaveValue('')
    // The catalogue's number is shown as what it would run under, so the reader
    // can see the value they are about to replace.
    expect(window).toHaveAttribute('placeholder', '1000000')
    expect(within(dialog).getByTestId('provider-limit-qwen3-coder')).toHaveTextContent(
      '自带 1M',
    )

    await userEvent.type(window, '65536')
    await userEvent.click(within(dialog).getByTestId('provider-limits-save'))

    await waitFor(() =>
      expect(host.calls.some((call) => call.command === 'pi_provider_model_limits')).toBe(true),
    )
    const calls = host.calls.filter((call) => call.command === 'pi_provider_model_limits')
    expect(calls).toHaveLength(1)
    expect(calls[0].args).toMatchObject({
      draft: {
        providerId: 'deepseek',
        modelId: 'qwen3-coder',
        contextWindow: 65536,
        maxTokens: null,
      },
    })
  })

  it('saves the thinking ladder and the compaction budget in the same draft', async () => {
    const host = installHost()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    const row = await screen.findByTestId('provider-row-my-gateway')
    await userEvent.click(within(row).getByTestId('provider-limits-my-gateway'))
    const dialog = await screen.findByTestId('provider-limits-dialog')

    // The boxes start from what pi composed, so an untouched ladder is not
    // silently narrowed by opening the dialog.
    expect(within(dialog).getByLabelText('qwen3-coder 的 off 档位')).toBeChecked()
    expect(within(dialog).getByLabelText('qwen3-coder 的 low 档位')).toBeChecked()
    expect(within(dialog).getByLabelText('qwen3-coder 的 high 档位')).toBeChecked()

    await userEvent.click(within(dialog).getByLabelText('qwen3-coder 的 medium 档位'))
    await userEvent.click(within(dialog).getByLabelText('qwen3-coder 的 high 档位'))
    const reserve = within(dialog).getByLabelText('qwen3-coder 的压缩预留 tokens')
    await userEvent.clear(reserve)
    await userEvent.type(reserve, '32768')

    await userEvent.click(within(dialog).getByTestId('provider-limits-save'))
    await waitFor(() =>
      expect(host.calls.some((call) => call.command === 'pi_provider_model_limits')).toBe(true),
    )
    const call = host.calls.find((entry) => entry.command === 'pi_provider_model_limits')
    // One draft carries both files' worth of limits; pi's order, not the tick
    // order, is what goes out.
    expect(call?.args).toMatchObject({
      draft: {
        providerId: 'my-gateway',
        modelId: 'qwen3-coder',
        reasoning: true,
        thinkingLevels: ['off', 'low', 'medium'],
        reserveTokens: 32768,
        keepRecentTokens: 20000,
      },
    })
  })

  it('offers no level boxes for a model that never declared thinking', async () => {
    const host = installHost()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    const row = await screen.findByTestId('provider-row-my-gateway')
    await userEvent.click(within(row).getByTestId('provider-limits-my-gateway'))
    const dialog = await screen.findByTestId('provider-limits-dialog')

    // `second-model` declared nothing about reasoning, so the ladder is not
    // editable: a tick there would offer a level the route may reject.
    expect(within(dialog).getByLabelText('second-model 的 low 档位')).toBeDisabled()

    await userEvent.click(within(dialog).getByLabelText('qwen3-coder 的 low 档位'))
    await userEvent.click(within(dialog).getByLabelText('qwen3-coder 是否支持思考'))
    await userEvent.click(within(dialog).getByTestId('provider-limits-save'))

    await waitFor(() =>
      expect(host.calls.some((call) => call.command === 'pi_provider_model_limits')).toBe(true),
    )
    const call = host.calls.find((entry) => entry.command === 'pi_provider_model_limits')
    // Thinking switched off is one level, which is what pi itself reports for
    // `reasoning: false`.
    expect(call?.args).toMatchObject({
      draft: { reasoning: false, thinkingLevels: ['off'] },
    })
  })

  it('refuses a value that is not a positive whole number', async () => {
    const host = installHost()
    render(
      <LanguageProvider>
        <CatalogProvidersPanel />
      </LanguageProvider>,
    )

    const row = await screen.findByTestId('provider-row-my-gateway')
    await userEvent.click(within(row).getByTestId('provider-limits-my-gateway'))
    const dialog = await screen.findByTestId('provider-limits-dialog')
    const window = within(dialog).getByLabelText('qwen3-coder 的上下文窗口')
    await userEvent.clear(window)
    await userEvent.type(window, '0')
    await userEvent.click(within(dialog).getByTestId('provider-limits-save'))

    expect(await screen.findByTestId('provider-limits-error')).toHaveTextContent('正整数')
    expect(host.calls.some((entry) => entry.command === 'pi_provider_model_limits')).toBe(false)
  })
})

describe('provider ordering helpers', () => {
  it('puts connected providers first, then the ones that can sign in', () => {
    const rows = sortProviders([
      account({ id: 'alpha', name: 'Alpha' }),
      account({ id: 'zulu', name: 'Zulu', credential: 'api_key' }),
      account({ id: 'beta', name: 'Beta', oauthLabel: 'Sign in' }),
    ])
    expect(rows.map((row) => row.id)).toEqual(['zulu', 'beta', 'alpha'])
  })

  it('matches on id and name, case-insensitively', () => {
    const row = account({ id: 'my-gateway', name: 'Internal Gateway' })
    expect(providerMatches(row, 'GATEWAY', 'all')).toBe(true)
    expect(providerMatches(row, 'internal', 'all')).toBe(true)
    expect(providerMatches(row, 'openai', 'all')).toBe(false)
    expect(providerMatches(row, 'anything', 'connected')).toBe(false)
  })
})
