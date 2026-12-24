import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { MemoryRouter, Route, Routes, useLocation } from 'react-router-dom'
import { normalizeAgent, type CatalogAgent, type CatalogSnapshot } from '../../../catalog/client'
import { LanguageProvider } from '../../../i18n/LanguageProvider'

const agent = (id: string, name: string, extra: Partial<CatalogAgent> = {}): CatalogAgent =>
  normalizeAgent({
    id,
    name,
    slug: id,
    description: '',
    runtimeId: 'pi',
    modelId: 'auto/fast',
    isDefault: id === 'default',
    updatedAt: '2026-11-14T00:00:00Z',
    ...extra,
  } as CatalogAgent)

const agents = [agent('default', 'Default Agent'), agent('agent-1', '代码助手')]

const snapshot: CatalogSnapshot = {
  runtimes: [
    {
      id: 'pi:tools',
      runtimeId: 'pi',
      displayName: 'Pi Agent',
      version: '1.2.3',
      installPath: 'D://tools//pi',
      installSource: 'path',
      configPath: null,
      status: 'available',
      capabilities: {},
      health: {},
      lastSeen: '2026-11-14T00:00:00Z',
      firstSeen: '2026-11-14T00:00:00Z',
      snapshotState: 'ready',
      adapterRegistered: true,
    },
  ],
  models: [
    {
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
      updatedAt: '2026-11-14T00:00:00Z',
      hasCredential: false,
    },
    {
      runtimeId: 'pi',
      modelId: 'auto/deep',
      displayName: 'Deep',
      origin: 'discovered',
      protocol: null,
      endpoint: null,
      verified: true,
      verifiedAt: null,
      isDefault: false,
      enabled: false,
      updatedAt: '2026-11-14T00:00:00Z',
      hasCredential: false,
    },
  ],
  agents,
  skills: [
    {
      runtimeId: 'pi',
      name: 'code-review',
      description: '按 diff 出具风险分级',
      root: '~/.pi/skills',
      path: 'D:/skills/code-review.md',
      state: 'valid',
      reason: null,
      updatedAt: '2026-11-14T00:00:00Z',
    },
    {
      runtimeId: 'pi',
      name: 'release-notes',
      description: '生成发布说明',
      root: '~/.pi/skills',
      path: 'D:/skills/release-notes.md',
      state: 'valid',
      reason: null,
      updatedAt: '2026-11-14T00:00:00Z',
    },
    {
      runtimeId: 'pi',
      name: 'test-plan',
      description: '列出回归用例',
      root: '~/.pi/skills',
      path: 'D:/skills/test-plan.md',
      state: 'valid',
      reason: null,
      updatedAt: '2026-11-14T00:00:00Z',
    },
  ],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-11-14T00:00:00Z',
} as unknown as CatalogSnapshot

const mocks = vi.hoisted(() => ({
  loadCatalog: vi.fn(),
  saveCatalogAgent: vi.fn(),
  deleteCatalogAgent: vi.fn(),
  loadAgentRuns: vi.fn(),
  refreshCatalog: vi.fn(),
  loadProviders: vi.fn(),
}))

vi.mock('../../../catalog/client', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../../catalog/client')>()
  return { ...actual, ...mocks }
})

import AgentsLive from '../AgentsLive'

function LocationProbe() {
  const location = useLocation()
  return <span data-testid="location-probe">{`${location.pathname}${location.search}`}</span>
}

function renderPage() {
  return render(
    <MemoryRouter initialEntries={['/agents']}>
      <LanguageProvider>
        <Routes>
          <Route
            path="/agents"
            element={
              <>
                <AgentsLive />
                <LocationProbe />
              </>
            }
          />
          <Route path="/chat" element={<LocationProbe />} />
        </Routes>
      </LanguageProvider>
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  vi.clearAllMocks()
  mocks.loadCatalog.mockResolvedValue(snapshot)
  mocks.saveCatalogAgent.mockResolvedValue(snapshot)
  mocks.deleteCatalogAgent.mockResolvedValue(snapshot)
  mocks.loadAgentRuns.mockResolvedValue([])
  mocks.refreshCatalog.mockResolvedValue(snapshot)
  mocks.loadProviders.mockResolvedValue({ compactionEnabled: false })
})

afterEach(cleanup)

describe('agents live page — prototype parity and real persona', () => {
  it('shows the runtime and model bound to each agent', async () => {
    renderPage()
    const list = await screen.findByTestId('agents-live-list')
    const builtIn = within(list).getByTestId('agents-live-row-default')
    expect(builtIn).toHaveTextContent('Default Agent')
    expect(builtIn).toHaveTextContent('auto/fast')
  })

  it('offers the prototype’s five tabs', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    const tabs = screen.getAllByRole('tab').map((node) => node.textContent)
    expect(tabs).toEqual(['基础配置', '指令与工具', '子 Bot 0', '权限边界', '运行记录'])
  })

  it('offers the five animal avatars with their localized names', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    await userEvent.click(screen.getByTestId('agents-live-row-default'))
    const picker = within(screen.getByTestId('agent-field-avatar'))
    const options = picker.getAllByRole('button')
    expect(options).toHaveLength(5)
    expect(options.map((button) => button.getAttribute('aria-label'))).toEqual(['蝙蝠', '鳄鱼', '兔子', '小熊猫', '鲸鱼'])
    expect(options.map((button) => button.querySelector('img')?.getAttribute('src'))).toEqual([
      '/avatars/bot-1.png',
      '/avatars/bot-2.png',
      '/avatars/bot-3.png',
      '/avatars/bot-4.png',
      '/avatars/bot-5.png',
    ])
    await userEvent.click(options[3])
    expect(options[3]).toHaveAttribute('aria-pressed', 'true')
  })

  it('does not show a selected sub agent as its own child or let it edit the parent policy', async () => {
    const sub = agent('agent-sub', '侦察员', {
      groupKind: 'sub',
      description: '只读侦察',
      delegatedFrom: 'default',
    })
    mocks.loadCatalog.mockResolvedValue({ ...snapshot, agents: [...agents, sub] } as CatalogSnapshot)
    renderPage()
    await screen.findByTestId('agents-live-list')

    await userEvent.click(screen.getByTestId('agents-live-row-agent-sub'))
    await userEvent.click(screen.getByRole('tab', { name: '子 Bot 0' }))
    expect(screen.getByTestId('agent-sub-nested')).toHaveTextContent('pi 不支持')
    expect(screen.getByTestId('agent-sub-empty')).toHaveTextContent('没有下级子 Bot')
    expect(screen.queryByLabelText('委派策略')).toBeNull()
    expect(screen.queryByLabelText('并发上限')).toBeNull()

    // The main agent keeps its child list and its own policy control.
    await userEvent.click(screen.getByTestId('agents-live-row-default'))
    await userEvent.click(screen.getByRole('tab', { name: '子 Bot 1' }))
    expect(screen.getByLabelText('委派策略')).toBeTruthy()
    expect(screen.getAllByText('侦察员').length).toBeGreaterThan(1)
  })

  it('saves the persona: system prompt, thinking level, tool switch and skill', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')

    await userEvent.selectOptions(screen.getByLabelText('思考深度'), 'high')
    await userEvent.click(screen.getByRole('tab', { name: '指令与工具' }))

    const prompt = screen.getByLabelText('System prompt')
    await userEvent.type(prompt, '你是迁移工程师')
    await userEvent.click(screen.getByRole('button', { name: '{{repo_path}}' }))
    await userEvent.click(screen.getByRole('switch', { name: /bash 启用/ }))
    await userEvent.click(screen.getByRole('checkbox', { name: 'code-review' }))

    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    const draft = mocks.saveCatalogAgent.mock.calls[0][0]
    expect(draft.id).toBe('default')
    expect(draft.thinking).toBe('high')
    expect(draft.systemPrompt).toContain('你是迁移工程师')
    expect(draft.systemPrompt).toContain('{{repo_path}}')
    expect(draft.tools).not.toContain('bash')
    expect(draft.skills).toContain('code-review')
  })

  it('selects all skills in one click and clears them just as fast', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    await userEvent.click(screen.getByRole('tab', { name: '指令与工具' }))

    const selectAll = screen.getByTestId('agent-skill-select-all')
    const clearAll = screen.getByTestId('agent-skill-clear-all')
    await userEvent.click(selectAll)

    expect(screen.getByTestId('agent-skill-counter')).toHaveTextContent('已选 3 / 3')
    for (const name of ['code-review', 'release-notes', 'test-plan']) {
      expect(screen.getByRole('checkbox', { name })).toBeChecked()
    }
    expect(selectAll).toBeDisabled()

    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    expect(mocks.saveCatalogAgent.mock.calls[0][0].skills).toHaveLength(3)

    await userEvent.click(clearAll)
    expect(screen.getByTestId('agent-skill-counter')).toHaveTextContent('已选 0 / 3')
    expect(clearAll).toBeDisabled()
    expect(screen.getByRole('checkbox', { name: 'code-review' })).not.toBeChecked()
  })

  it('binds the agent to another model from the runtime’s real catalog', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    await userEvent.selectOptions(screen.getByLabelText('模型'), 'auto/deep')
    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    expect(mocks.saveCatalogAgent.mock.calls[0][0]).toMatchObject({ modelId: 'auto/deep', runtimeId: 'pi' })
  })

  it('offers pi’s thinking levels in English and no runtime field of its own', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    // One runtime is bundled, so the question "which runtime?" has no honest
    // alternatives left to show.
    expect(screen.queryByTestId('agents-live-runtime')).toBeNull()

    const thinking = screen.getByTestId('agent-field-thinking') as HTMLSelectElement
    expect([...thinking.options].map((option) => option.textContent)).toEqual([
      'Off',
      'Minimal',
      'Low',
      'Medium',
      'High',
      'Extra high',
      'Max',
    ])

    // The value is pi's own flag, so the bot runs with exactly what the editor
    // shows — including the levels the old four-option list did not offer.
    await userEvent.selectOptions(thinking, 'xhigh')
    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    expect(mocks.saveCatalogAgent.mock.calls[0][0]).toMatchObject({ thinking: 'xhigh' })
  })

  it('reads the context window off the bound model instead of offering a preset', async () => {
    // The window pi runs is the model's, corrected in 设置 → 模型 → 模型限制. A
    // 200K/400K/1M list here was saved with the bot and read by nobody.
    mocks.loadCatalog.mockResolvedValue({
      ...snapshot,
      models: snapshot.models.map((model) =>
        model.modelId === 'auto/fast' ? { ...model, contextWindow: 1_000_000 } : model,
      ),
    } as CatalogSnapshot)
    renderPage()
    await screen.findByTestId('agents-live-list')

    expect(screen.getByTestId('agent-field-context')).toHaveTextContent('1M')
    expect(screen.queryByRole('combobox', { name: '上下文窗口' })).toBeNull()

    // A model nobody wrote a window for says exactly that, instead of borrowing
    // a number the runtime will not use.
    await userEvent.selectOptions(screen.getByLabelText('模型'), 'auto/deep')
    expect(screen.getByTestId('agent-field-context')).toHaveTextContent('由模型决定')
  })

  it('reports pi’s global auto-compaction switch and offers no per-bot toggle', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')

    // One switch for the whole install: the page can only report it, and
    // `settings.json` is where it changes.
    expect(await screen.findByTestId('agent-compact-state')).toHaveTextContent('全局：已关闭')
    expect(screen.queryByTestId('agent-switch-compact')).toBeNull()
  })

  it('offers the thinking levels the bound model declared, and no others', async () => {
    // Model sync reports what each model accepts. `auto/fast` declares a narrow
    // ladder; `auto/deep` says nothing, which is not the same as "off only".
    mocks.loadCatalog.mockResolvedValue({
      ...snapshot,
      models: snapshot.models.map((model) =>
        model.modelId === 'auto/fast' ? { ...model, thinkingLevels: ['off', 'low', 'high'] } : model,
      ),
    } as CatalogSnapshot)
    renderPage()
    await screen.findByTestId('agents-live-list')

    const thinking = () => screen.getByTestId('agent-field-thinking') as HTMLSelectElement
    expect([...thinking().options].map((option) => option.textContent)).toEqual([
      'Off',
      'Low',
      'High',
    ])

    // Binding a model with nothing synced restores the whole ladder: the editor
    // must not decide on its own that this model can only think at one level.
    await userEvent.selectOptions(screen.getByLabelText('模型'), 'auto/deep')
    await waitFor(() =>
      expect([...thinking().options].map((option) => option.textContent)).toEqual([
        'Off',
        'Minimal',
        'Low',
        'Medium',
        'High',
        'Extra high',
        'Max',
      ]),
    )
  })

  it('persists the permission, sub-agent and non-enforceable fields too', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    await userEvent.click(screen.getByRole('tab', { name: '权限边界' }))
    await userEvent.click(screen.getByRole('radio', { name: /只读/ }))
    await userEvent.type(screen.getByLabelText('可写目录'), 'docs/**')
    expect(screen.getByTestId('agent-permission-limit')).toHaveTextContent('不会强制拦截')

    await userEvent.click(screen.getByRole('tab', { name: /子 Bot/ }))
    // The hint now describes the real mechanism: a file pi reads, plus a roster
    // in the parent's prompt — not "saved but never used".
    expect(screen.getByTestId('agent-sub-limit')).toHaveTextContent('~/.pi/agent/agents')
    expect(screen.getByTestId('agent-sub-dir')).toHaveTextContent('主 Bot 的名单里就有它')
    await userEvent.selectOptions(screen.getByLabelText('委派策略'), 'explicit')

    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    expect(mocks.saveCatalogAgent.mock.calls[0][0]).toMatchObject({
      permission: 'readonly',
      writableDirs: 'docs/**',
      delegationPolicy: 'explicit',
    })
  })

  it('reads run records from the ledger instead of showing sample rows', async () => {
    mocks.loadAgentRuns.mockResolvedValue([
      {
        sessionId: 's-1',
        title: '迁移评估',
        at: '2026-11-14T00:00:00Z',
        turns: 3,
        toolCalls: 5,
        tokens: 1200,
        status: 'idle',
        kind: 'main',
        agentName: 'Default Agent',
        runKey: 's-1',
      },
    ])
    renderPage()
    await screen.findByTestId('agents-live-list')
    await userEvent.click(screen.getByRole('tab', { name: '运行记录' }))
    // id and slug both go down: the ledger stores the slug, the row has an id.
    expect(mocks.loadAgentRuns).toHaveBeenCalledWith('default', 20, 'default')
    expect(screen.getByTestId('agent-runs-table')).toHaveTextContent('主 Bot')
    expect(await screen.findByText('迁移评估')).toBeTruthy()
    expect(screen.getByTestId('agent-runs-table')).toHaveTextContent('1200')
  })

  it('refuses a nameless agent and creates a named one', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    await userEvent.click(screen.getByTestId('agents-live-new'))
    await userEvent.click(screen.getByTestId('agent-save'))
    expect(await screen.findByTestId('agents-live-error')).toHaveTextContent('请填写 Bot 名称')
    expect(mocks.saveCatalogAgent).not.toHaveBeenCalled()

    await userEvent.type(screen.getByLabelText('名称'), '研究助手')
    await userEvent.type(screen.getByLabelText('标识'), 'research')
    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    expect(mocks.saveCatalogAgent.mock.calls[0][0]).toMatchObject({
      name: '研究助手',
      slug: 'research',
      runtimeId: 'pi',
      modelId: 'auto/fast',
    })
  })

  it('deletes a saved agent only after a second click and never the built-in one', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    expect(screen.queryByTestId('agent-delete')).toBeNull()
    await userEvent.click(screen.getByTestId('agents-live-row-agent-1'))
    const remove = screen.getByTestId('agent-delete')
    await userEvent.click(remove)
    expect(mocks.deleteCatalogAgent).not.toHaveBeenCalled()
    await userEvent.click(screen.getByTestId('agent-delete'))
    await waitFor(() => expect(mocks.deleteCatalogAgent).toHaveBeenCalledWith('agent-1'))
  })

  it('starts a conversation with the saved agent in the URL', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')
    await userEvent.click(screen.getByTestId('agent-start-chat'))
    expect(await screen.findByTestId('location-probe')).toHaveTextContent('/chat?agent=default')
  })
})

describe('the editor while a change is open', () => {
  it('weighs the save button by whether there is anything to save', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')

    // Nothing typed: the accent belongs to nothing here, and the row is what is
    // on screen.
    const save = screen.getByTestId('agent-save')
    expect(save).toHaveAttribute('data-dirty', 'false')
    expect(save.className).not.toContain('agents-btn-primary')
    expect(screen.queryByTestId('agent-dirty')).toBeNull()

    await userEvent.type(screen.getByTestId('agent-field-name'), '·编辑')
    expect(screen.getByTestId('agent-dirty')).toHaveTextContent('有未保存的更改')
    expect(screen.getByTestId('agent-save')).toHaveAttribute('data-dirty', 'true')
    expect(screen.getByTestId('agent-save').className).toContain('agents-btn-primary')

    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    await waitFor(() => expect(screen.queryByTestId('agent-dirty')).toBeNull())
    expect(screen.getByTestId('agent-save')).toHaveAttribute('data-dirty', 'false')
  })

  it('keeps what was typed while the reader looks at another tab', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')

    await userEvent.type(screen.getByTestId('agent-field-name'), '·二号')
    await userEvent.click(screen.getByRole('tab', { name: '指令与工具' }))
    await userEvent.type(screen.getByLabelText('System prompt'), '别改我')
    await userEvent.click(screen.getByRole('tab', { name: '基础配置' }))

    expect(screen.getByTestId('agent-field-name')).toHaveValue('Default Agent·二号')
    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(1))
    // One save wrote both edits, and the second tab's text went with them.
    expect(mocks.saveCatalogAgent.mock.calls[0][0]).toMatchObject({
      name: 'Default Agent·二号',
      systemPrompt: '别改我',
    })
  })

  it('restores unsaved edits after switching bot and back, without saving', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')

    await userEvent.type(screen.getByTestId('agent-field-name'), '·草稿')
    await userEvent.click(screen.getByTestId('agents-live-row-agent-1'))
    // The other bot opens as it is stored: no edit leaks across rows.
    expect(screen.getByTestId('agent-field-name')).toHaveValue('代码助手')
    expect(screen.queryByTestId('agent-dirty')).toBeNull()

    await userEvent.click(screen.getByTestId('agents-live-row-default'))
    expect(screen.getByTestId('agent-field-name')).toHaveValue('Default Agent·草稿')
    expect(screen.getByTestId('agent-dirty')).toBeInTheDocument()
    // Restoring a draft is not a write.
    expect(mocks.saveCatalogAgent).not.toHaveBeenCalled()
  })

  it('keeps the fields and reports the reason when the host refuses a save', async () => {
    mocks.saveCatalogAgent.mockRejectedValueOnce(new Error('磁盘写入失败'))
    renderPage()
    await screen.findByTestId('agents-live-list')

    await userEvent.type(screen.getByTestId('agent-field-name'), '·改名')
    await userEvent.click(screen.getByTestId('agent-save'))

    const banner = await screen.findByTestId('agents-live-error')
    expect(banner).toHaveTextContent('磁盘写入失败')
    // Nothing was written, so nothing is retyped: the field still holds the edit
    // and the button still says there is one.
    expect(screen.getByTestId('agent-field-name')).toHaveValue('Default Agent·改名')
    expect(screen.getByTestId('agent-dirty')).toBeInTheDocument()
    expect(banner).toHaveFocus()

    await userEvent.click(screen.getByTestId('agent-save'))
    await waitFor(() => expect(mocks.saveCatalogAgent).toHaveBeenCalledTimes(2))
    await waitFor(() => expect(screen.queryByTestId('agents-live-error')).toBeNull())
    expect(mocks.saveCatalogAgent.mock.calls[1][0]).toMatchObject({ name: 'Default Agent·改名' })
  })

  it('takes the reader back to the field that stopped the save', async () => {
    renderPage()
    await screen.findByTestId('agents-live-list')

    await userEvent.clear(screen.getByTestId('agent-field-name'))
    await userEvent.click(screen.getByRole('tab', { name: '权限边界' }))
    await userEvent.click(screen.getByTestId('agent-save'))

    expect(screen.getByTestId('agents-live-error')).toHaveTextContent('请填写 Bot 名称')
    // The field lives on the basic tab, so the page switches back to it and the
    // cursor lands in the input, not on the button.
    expect(screen.getByTestId('agent-field-name')).toHaveFocus()
    expect(mocks.saveCatalogAgent).not.toHaveBeenCalled()
  })

  it('names the missing model instead of leaving the summary blank', async () => {
    mocks.loadCatalog.mockResolvedValue({
      ...snapshot,
      agents: [agent('default', 'Default Agent', { modelId: '' })],
    } as CatalogSnapshot)
    renderPage()
    await screen.findByTestId('agents-live-list')

    const detail = screen.getByTestId('agents-detail')
    // Same sentence the chat page's empty state uses: LIVE-03 shortened it, and
    // the bot card must not keep its own longer wording.
    expect(within(detail).getByText('尚未启用模型')).toBeInTheDocument()
    // The list row says it too: an empty value there read as an empty gap.
    expect(screen.getByTestId('agents-live-row-default')).toHaveTextContent('未启用模型')
  })

  it('keeps the draft open when the narrow layout goes back to the list', async () => {
    const original = window.matchMedia
    window.matchMedia = ((query: string) => ({
      matches: query.includes('900px'),
      media: query,
      onchange: null,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      addListener: () => undefined,
      removeListener: () => undefined,
      dispatchEvent: () => false,
    })) as unknown as typeof window.matchMedia
    try {
      renderPage()
      await screen.findByTestId('agents-live-list')
      expect(screen.getByTestId('agents-layout')).toHaveAttribute('data-mobile-pane', 'detail')

      await userEvent.type(screen.getByTestId('agent-field-name'), '·窄窗')
      await userEvent.click(screen.getByTestId('agents-back'))
      expect(screen.getByTestId('agents-layout')).toHaveAttribute('data-mobile-pane', 'list')

      await userEvent.click(screen.getByTestId('agents-live-row-default'))
      expect(screen.getByTestId('agents-layout')).toHaveAttribute('data-mobile-pane', 'detail')
      // Going back to the list is navigation, not a discard.
      expect(screen.getByTestId('agent-field-name')).toHaveValue('Default Agent·窄窗')
    } finally {
      window.matchMedia = original
    }
  })
})
