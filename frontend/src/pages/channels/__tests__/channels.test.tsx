import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { ChannelOverview } from '../client'

const longError = '钉钉鉴权失败：invalid appKey or appSecret（已脱敏，不含任何密钥内容）'

function makeOverview(): ChannelOverview {
  return {
    types: [
      {
        id: 'DINGTALK_BOT',
        name: '钉钉机器人',
        description: '钉钉企业内部应用机器人（Stream 模式）',
        capabilities: ['receive', 'reply', 'attachment'],
        fields: [
          { key: 'appKey', label: 'AppKey', hint: 'Client ID', placeholder: 'ding...', kind: 'text', secret: false, required: true, options: [] },
          { key: 'appSecret', label: 'AppSecret', hint: 'Client Secret；修改时留空表示不改', placeholder: '', kind: 'password', secret: true, required: true, options: [] },
          { key: 'robotCode', label: 'RobotCode', hint: '通常与 AppKey 相同', placeholder: 'ding...', kind: 'text', secret: false, required: true, options: [] },
          { key: 'allowedStaffIds', label: '允许的发送者 StaffId', hint: 'senderStaffId 白名单，逗号或换行分隔', placeholder: 'staffId1, staffId2', kind: 'text', secret: false, required: true, options: [] },
          { key: 'allowedGroupIds', label: '允许的群 ConversationId（可选）', hint: '留空 = 不使用群聊', placeholder: '', kind: 'text', secret: false, required: false, options: [] },
          {
            key: 'permission',
            label: '渠道权限',
            hint: '默认跟随绑定的 Agent 权限',
            placeholder: '',
            kind: 'select',
            secret: false,
            required: false,
            options: [
              { value: 'inherit', label: '跟随 Agent 权限' },
              { value: 'readonly', label: '只读' },
              { value: 'full', label: '完全访问（允许写入、命令和生成产物）' },
            ],
          },
        ],
      },
    ],
    channels: [
      {
        id: 'ch_1',
        kind: 'DINGTALK_BOT',
        kindName: '钉钉机器人',
        name: '值班渠道',
        agentId: 'agent-1',
        agentName: '值班助手',
        enabled: true,
        status: 'running',
        lastError: null,
        lastConnectedAt: '2026-12-23T10:00:00Z',
        config: {
          appKey: 'ding-key',
          appSecret: '',
          robotCode: 'robot-code',
          allowedStaffIds: 'staff-1',
          allowedGroupIds: '',
          permission: 'inherit',
        },
        secretsSet: ['appSecret'],
        peerCount: 1,
        createdAt: '2026-12-20T09:00:00Z',
        updatedAt: '2026-12-23T10:00:00Z',
      },
      {
        id: 'ch_2',
        kind: 'DINGTALK_BOT',
        kindName: '钉钉机器人',
        name: '备用渠道',
        agentId: 'agent-2',
        agentName: '文档助手',
        enabled: false,
        status: 'error',
        lastError: longError,
        lastConnectedAt: null,
        config: {
          appKey: 'ding-key-2',
          appSecret: '',
          robotCode: 'robot-code-2',
          allowedStaffIds: 'staff-2',
          allowedGroupIds: 'cid-9',
          permission: 'full',
        },
        secretsSet: ['appSecret'],
        peerCount: 0,
        createdAt: '2026-12-20T09:00:00Z',
        updatedAt: '2026-12-23T10:00:00Z',
      },
    ],
    agents: [
      { id: 'agent-1', name: '值班助手', runtimeId: 'pi', modelId: 'auto', permission: 'readonly', enabled: true },
      { id: 'agent-2', name: '文档助手', runtimeId: 'pi', modelId: 'auto', permission: 'readonly', enabled: true },
      { id: 'agent-3', name: '停用助手', runtimeId: 'pi', modelId: 'auto', permission: 'readonly', enabled: false },
    ],
  }
}

function makePeers() {
  return [
    { peerKey: 'staff-1', peerKind: 'direct', peerName: '张三', sessionId: 'sess-1', lastActiveAt: '2026-12-23T10:05:00Z' },
    { peerKey: 'cid-1', peerKind: 'group', peerName: '值班群', sessionId: 'sess-2', lastActiveAt: '2026-12-23T09:05:00Z' },
  ]
}

function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

type HostOptions = {
  overview?: ChannelOverview
  peers?: ReturnType<typeof makePeers>
  failOverview?: string
  failAction?: { command: string; message: string }
}

function installHost(options: HostOptions = {}) {
  let overview = options.overview ?? makeOverview()
  let peers = options.peers ?? makePeers()
  const callbacks = new Map<number, (payload: unknown) => void>()
  const listeners = new Map<string, (payload: unknown) => void>()
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (options.failAction && command === options.failAction.command) {
      throw new Error(options.failAction.message)
    }
    if (command === 'plugin:event|listen') {
      const handler = Number(args?.handler)
      const event = String(args?.event ?? '')
      const callback = callbacks.get(handler)
      if (callback) listeners.set(event, callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'channels_overview') {
      if (options.failOverview) throw new Error(options.failOverview)
      return overview
    }
    if (command === 'channel_save') {
      const draft = args?.draft as Record<string, unknown>
      const id = (draft.id as string | undefined) ?? 'ch_new'
      const existing = overview.channels.find((row) => row.id === draft.id)
      const row = {
        ...(existing ?? overview.channels[0]),
        id,
        kind: String(draft.kind),
        name: String(draft.name),
        agentId: String(draft.agentId),
        agentName: overview.agents.find((agent) => agent.id === draft.agentId)?.name ?? '',
        enabled: Boolean(draft.enabled),
        status: existing?.status ?? 'stopped',
        config: draft.config as Record<string, string>,
        secretsSet: ['appSecret'],
      }
      overview = {
        ...overview,
        channels: existing
          ? overview.channels.map((item) => (item.id === id ? row : item))
          : [...overview.channels, row],
      }
      return overview
    }
    if (command === 'channel_toggle') {
      const id = String(args?.id)
      const enabled = Boolean(args?.enabled)
      overview = {
        ...overview,
        channels: overview.channels.map((row) =>
          row.id === id ? { ...row, enabled, status: enabled ? 'starting' : 'stopped' } : row,
        ),
      }
      return overview
    }
    if (command === 'channel_restart') return overview
    if (command === 'channel_delete') {
      const id = String(args?.id)
      overview = { ...overview, channels: overview.channels.filter((row) => row.id !== id) }
      return overview
    }
    if (command === 'channel_peers') {
      if (options.failAction && options.failAction.command === 'channel_peers') {
        throw new Error(options.failAction.message)
      }
      return peers
    }
    if (command === 'channel_rename_peer') {
      const key = String(args?.peerKey)
      const name = String(args?.name)
      peers = peers.map((peer) => (peer.peerKey === key ? { ...peer, peerName: name } : peer))
      return peers
    }
    if (command === 'channel_push') return 1
    return null
  })

  const internals = {
    invoke,
    transformCallback: (callback: (payload: unknown) => void) => {
      const id = callbacks.size + 1
      callbacks.set(id, canonicalEventCallback(callback))
      return id
    },
  } as unknown as TauriInternals
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals,
  })

  return {
    invoke,
    calls,
    trigger(event: string, payload: unknown = {}) {
      const listener = listeners.get(event)
      if (!listener) throw new Error(`no listener for ${event}`)
      listener(payload)
    },
    listenerCount(event = 'anvil://channels') {
      return listeners.has(event) ? 1 : 0
    },
  }
}

/** `listenHost` passes a Tauri-style event envelope to its callback. */
function canonicalEventCallback(callback: (payload: unknown) => void) {
  return (payload: unknown) => {
    if (payload && typeof payload === 'object' && 'payload' in payload) {
      callback((payload as { payload?: unknown }).payload)
    } else {
      callback(payload)
    }
  }
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('channels page', () => {
  it('renders the list, status, agent, peer count, last error and last connected time', async () => {
    const host = installHost()
    renderAt('/channels')

    expect(screen.getByTestId('channels-page')).toHaveAttribute('data-sample', 'false')
    expect(screen.getByTestId('page-marker')).toHaveTextContent('DINGTALK-IM channels · /channels')
    expect(screen.getByRole('heading', { level: 1, name: '渠道' })).toBeInTheDocument()

    await waitFor(() => expect(screen.getAllByTestId('channel-card')).toHaveLength(2))
    expect(host.invoke).toHaveBeenCalledWith('channels_overview', undefined)
    const cards = screen.getAllByTestId('channel-card')
    expect(cards[0]).toHaveAttribute('data-channel', 'ch_1')
    expect(cards[0]).toHaveAttribute('data-status', 'running')
    expect(cards[0]).toHaveTextContent('值班渠道')
    expect(cards[0]).toHaveTextContent('钉钉机器人')
    expect(cards[0]).toHaveTextContent('值班助手')
    expect(cards[0]).toHaveTextContent('运行中')
    expect(cards[0]).toHaveTextContent('已连接')
    expect(cards[1]).toHaveAttribute('data-status', 'error')
    expect(cards[1]).toHaveTextContent('错误')
    expect(cards[1]).toHaveTextContent('未连接')
    const error = within(cards[1]).getByText(longError)
    expect(error).toHaveAttribute('title', longError)
    expect(screen.queryByText('secret-value')).toBeNull()
    expect(screen.queryByText('top-secret')).toBeNull()
  })

  it('shows the empty state with setup steps and keeps the add button available with a host', async () => {
    installHost({ overview: { ...makeOverview(), channels: [] } })
    renderAt('/channels')
    const empty = await screen.findByTestId('channel-empty')
    expect(empty).toHaveTextContent('还没有配置渠道')
    expect(empty).toHaveTextContent('AppKey')
    expect(empty).toHaveTextContent('AppSecret')
    expect(empty).toHaveTextContent('RobotCode')
    expect(empty).toHaveTextContent('白名单')
    expect(screen.getByTestId('channels-add')).toBeEnabled()
  })

  it('explains the unavailable host and disables add outside Tauri', () => {
    renderAt('/channels')
    expect(screen.getByTestId('channels-add')).toBeDisabled()
    expect(screen.getByTestId('channel-host-unavailable')).toHaveTextContent('桌面')
    expect(screen.getByTestId('channel-empty')).toHaveTextContent('还没有配置渠道')
  })

  it('renders an alert when loading the overview fails', async () => {
    installHost({ failOverview: 'catalog is locked' })
    renderAt('/channels')
    const alert = await screen.findByTestId('channel-error')
    expect(alert).toHaveAttribute('role', 'alert')
    expect(alert).toHaveTextContent('catalog is locked')
  })

  it('reloads on anvil://channels and unsubscribes on unmount', async () => {
    const host = installHost()
    const view = renderAt('/channels')
    await screen.findAllByTestId('channel-card')
    await waitFor(() => expect(host.listenerCount()).toBe(1))
    const before = host.calls.filter((call) => call.command === 'channels_overview').length
    host.trigger('anvil://channels', { channelId: 'ch_1', status: 'running' })
    await waitFor(() =>
      expect(host.calls.filter((call) => call.command === 'channels_overview').length).toBeGreaterThan(before),
    )
    view.unmount()
    await waitFor(() =>
      expect(host.calls.some((call) => call.command === 'plugin:event|unlisten')).toBe(true),
    )
  })

  it('creates a channel with dynamic descriptor fields, agent select and permission warning', async () => {
    const user = userEvent.setup()
    const host = installHost()
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')

    await user.click(screen.getByTestId('channels-add'))
    const dialog = screen.getByRole('dialog', { name: '添加渠道' })
    expect(within(dialog).getByTestId('channel-form-name')).toHaveAttribute('placeholder', '例如：值班机器人')

    const agentSelect = within(dialog).getByTestId('channel-form-agent')
    const agentOptions = Array.from(agentSelect.querySelectorAll('option')).map((option) => option.value)
    expect(agentOptions).toEqual(['agent-1', 'agent-2'])
    expect(within(dialog).queryByText('停用助手')).toBeNull()

    await user.type(within(dialog).getByTestId('channel-form-name'), '研发值班')
    await user.selectOptions(agentSelect, 'agent-2')
    await user.type(within(dialog).getByTestId('channel-field-appKey'), 'ding-app-key')
    await user.type(within(dialog).getByTestId('channel-field-appSecret'), 'new-secret')
    await user.type(within(dialog).getByTestId('channel-field-robotCode'), 'robot-code')
    await user.type(within(dialog).getByTestId('channel-field-allowedStaffIds'), 'staff-1, staff-2')
    await user.type(within(dialog).getByTestId('channel-field-allowedGroupIds'), 'cid-1')
    const permissionSelect = within(dialog).getByTestId('channel-field-permission')
    expect(permissionSelect).toHaveValue('inherit')
    expect(Array.from(permissionSelect.querySelectorAll('option')).map((option) => option.textContent)).toEqual([
      '跟随 Agent 权限',
      '只读',
      '完全访问（允许写入、命令和生成产物）',
    ])
    await user.selectOptions(permissionSelect, 'full')
    expect(within(dialog).getByTestId('channel-permission-warning')).toHaveTextContent('完全访问')
    expect(within(dialog).getByTestId('channel-field-permission')).toHaveClass('is-danger')
    expect(within(dialog).getByTestId('channel-form-enabled')).toBeChecked()

    await user.click(within(dialog).getByTestId('channel-form-submit'))

    await waitFor(() => {
      expect(host.invoke).toHaveBeenCalledWith('channel_save', {
        draft: expect.objectContaining({
          kind: 'DINGTALK_BOT',
          name: '研发值班',
          agentId: 'agent-2',
          enabled: true,
          config: expect.objectContaining({
            appKey: 'ding-app-key',
            appSecret: 'new-secret',
            robotCode: 'robot-code',
            allowedStaffIds: 'staff-1, staff-2',
            allowedGroupIds: 'cid-1',
            permission: 'full',
          }),
        }),
      })
    })
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '添加渠道' })).toBeNull())
    expect(screen.getByTestId('channel-notice')).toHaveTextContent('已保存')
  })

  it('edits a channel, masks the stored secret and keeps it when left blank', async () => {
    const user = userEvent.setup()
    const host = installHost()
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')

    await user.click(screen.getByTestId('channel-edit-ch_1'))
    const dialog = screen.getByRole('dialog', { name: '编辑渠道' })
    const name = within(dialog).getByTestId('channel-form-name')
    expect(name).toHaveValue('值班渠道')
    expect(within(dialog).getByTestId('channel-form-agent')).toHaveValue('agent-1')
    expect(within(dialog).getByTestId('channel-field-appKey')).toHaveValue('ding-key')
    expect(within(dialog).getByTestId('channel-field-allowedStaffIds')).toHaveValue('staff-1')
    expect(within(dialog).getByTestId('channel-field-permission')).toHaveValue('inherit')
    const secret = within(dialog).getByTestId('channel-field-appSecret')
    expect(secret).toHaveAttribute('type', 'password')
    expect(secret).toHaveValue('')
    expect(secret).toHaveAttribute('placeholder', '已保存，留空不改')
    expect(within(dialog).getByText('已保存')).toBeInTheDocument()

    await user.clear(name)
    await user.type(name, '值班渠道 2')
    await user.click(within(dialog).getByTestId('channel-form-submit'))

    await waitFor(() => {
      expect(host.invoke).toHaveBeenCalledWith('channel_save', {
        draft: expect.objectContaining({
          id: 'ch_1',
          name: '值班渠道 2',
          enabled: true,
          config: expect.objectContaining({
            appKey: 'ding-key',
            appSecret: '',
            robotCode: 'robot-code',
            allowedStaffIds: 'staff-1',
            allowedGroupIds: '',
            permission: 'inherit',
          }),
        }),
      })
    })
  })

  it('defaults a new channel permission to inherit and saves that payload', async () => {
    const user = userEvent.setup()
    const host = installHost()
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')

    await user.click(screen.getByTestId('channels-add'))
    const dialog = screen.getByRole('dialog', { name: '添加渠道' })
    await user.type(within(dialog).getByTestId('channel-form-name'), '默认跟随')
    await user.type(within(dialog).getByTestId('channel-field-appKey'), 'ding-app-key')
    await user.type(within(dialog).getByTestId('channel-field-appSecret'), 'new-secret')
    await user.type(within(dialog).getByTestId('channel-field-robotCode'), 'robot-code')
    await user.type(within(dialog).getByTestId('channel-field-allowedStaffIds'), 'staff-1')
    const permission = within(dialog).getByTestId('channel-field-permission')
    expect(permission).toHaveValue('inherit')
    expect(within(permission).getByRole('option', { name: '跟随 Agent 权限' })).toBeInTheDocument()
    expect(within(permission).getByRole('option', { name: '只读' })).toBeInTheDocument()
    expect(within(dialog).queryByTestId('channel-permission-warning')).toBeNull()
    expect(within(dialog).getByText('默认跟随绑定的 Agent 权限；显式选择只读或完全访问会覆盖 Agent 设置')).toBeInTheDocument()

    await user.click(within(dialog).getByTestId('channel-form-submit'))
    await waitFor(() => {
      expect(host.invoke).toHaveBeenCalledWith('channel_save', {
        draft: expect.objectContaining({
          kind: 'DINGTALK_BOT',
          name: '默认跟随',
          config: expect.objectContaining({ permission: 'inherit' }),
        }),
      })
    })
  })

  it('validates required fields before calling the host', async () => {
    const user = userEvent.setup()
    const host = installHost()
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')

    await user.click(screen.getByTestId('channels-add'))
    const dialog = screen.getByRole('dialog', { name: '添加渠道' })
    await user.click(within(dialog).getByTestId('channel-form-submit'))
    expect(within(dialog).getByRole('alert')).toHaveTextContent('必填')
    expect(host.invoke).not.toHaveBeenCalledWith('channel_save', expect.anything())
  })

  it('toggles, restarts and deletes with a two-step confirmation', async () => {
    const user = userEvent.setup()
    const host = installHost()
    renderAt('/channels')
    const cards = await screen.findAllByTestId('channel-card')

    await user.click(within(cards[0]).getByTestId('channel-toggle-ch_1'))
    await waitFor(() =>
      expect(host.invoke).toHaveBeenCalledWith('channel_toggle', { id: 'ch_1', enabled: false }),
    )
    expect(screen.getByTestId('channel-notice')).toBeInTheDocument()

    await user.click(screen.getByTestId('channel-restart-ch_1'))
    await waitFor(() => expect(host.invoke).toHaveBeenCalledWith('channel_restart', { id: 'ch_1' }))

    const deleteButton = screen.getByTestId('channel-delete-ch_2')
    await user.click(deleteButton)
    expect(host.invoke).not.toHaveBeenCalledWith('channel_delete', expect.anything())
    expect(deleteButton).toHaveTextContent('确认删除')
    await user.click(deleteButton)
    await waitFor(() =>
      expect(host.invoke).toHaveBeenCalledWith('channel_delete', { id: 'ch_2' }),
    )
    await waitFor(() => expect(screen.getAllByTestId('channel-card')).toHaveLength(1))
    expect(screen.getByTestId('channel-notice')).toHaveTextContent('已删除')
  })

  it('shows the peers dialog, renames a peer and handles an empty peer list', async () => {
    const user = userEvent.setup()
    const host = installHost()
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')

    await user.click(screen.getByTestId('channel-peers-ch_1'))
    const dialog = await screen.findByTestId('channel-peers-dialog')
    expect(dialog).toHaveAttribute('role', 'dialog')
    await waitFor(() => expect(within(dialog).getByText('张三')).toBeInTheDocument())
    expect(within(dialog).getByText('单聊')).toBeInTheDocument()
    expect(within(dialog).getByText('群聊')).toBeInTheDocument()
    expect(within(dialog).getByText('staff-1')).toBeInTheDocument()
    expect(within(dialog).getByText('sess-1')).toBeInTheDocument()
    expect(within(dialog).getByText('值班群')).toBeInTheDocument()
    expect(host.invoke).toHaveBeenCalledWith('channel_peers', { id: 'ch_1' })

    await user.click(within(dialog).getByTestId('channel-peer-rename-staff-1'))
    const input = within(dialog).getByTestId('channel-peer-name-input-staff-1')
    await user.clear(input)
    await user.type(input, '张三丰')
    await user.click(within(dialog).getByTestId('channel-peer-save-staff-1'))

    await waitFor(() =>
      expect(host.invoke).toHaveBeenCalledWith('channel_rename_peer', {
        id: 'ch_1',
        peerKey: 'staff-1',
        name: '张三丰',
      }),
    )
    await waitFor(() => expect(within(dialog).getByText('张三丰')).toBeInTheDocument())
    expect(screen.getByTestId('channel-notice')).toHaveTextContent('已重命名')

    await user.click(within(dialog).getByRole('button', { name: '关闭' }))
    cleanup()

    installHost({ peers: [] })
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')
    await user.click(screen.getByTestId('channel-peers-ch_1'))
    const emptyDialog = await screen.findByTestId('channel-peers-dialog')
    await waitFor(() => expect(emptyDialog).toHaveTextContent('还没有会话'))
  })

  it('pushes a test message to a peer and reports success and failure', async () => {
    const user = userEvent.setup()
    const host = installHost()
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')

    await user.click(screen.getByTestId('channel-peers-ch_1'))
    const dialog = await screen.findByTestId('channel-peers-dialog')
    await waitFor(() => expect(within(dialog).getByTestId('channel-peer-row-staff-1')).toBeInTheDocument())
    const input = within(dialog).getByTestId('channel-peer-push-input-staff-1')
    expect(input).toHaveValue('')
    const button = within(dialog).getByTestId('channel-peer-push-staff-1')
    expect(button).toBeDisabled()

    await user.type(input, '部署完成了')
    expect(button).toBeEnabled()
    await user.click(button)

    await waitFor(() =>
      expect(host.invoke).toHaveBeenCalledWith('channel_push', {
        id: 'ch_1',
        peerKey: 'staff-1',
        text: '部署完成了',
      }),
    )
    await waitFor(() => expect(screen.getByTestId('channel-notice')).toHaveTextContent('已推送'))
    cleanup()

    installHost({ failAction: { command: 'channel_push', message: 'peer unavailable' } })
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')
    await user.click(screen.getByTestId('channel-peers-ch_1'))
    const failedDialog = await screen.findByTestId('channel-peers-dialog')
    await waitFor(() => expect(within(failedDialog).getByTestId('channel-peer-row-staff-1')).toBeInTheDocument())
    await user.type(within(failedDialog).getByTestId('channel-peer-push-input-staff-1'), '重试')
    await user.click(within(failedDialog).getByTestId('channel-peer-push-staff-1'))
    const alert = await within(failedDialog).findByRole('alert')
    expect(alert).toHaveTextContent('peer unavailable')
  })

  it('disables the push test for a disabled channel', async () => {
    const user = userEvent.setup()
    installHost()
    renderAt('/channels')
    await screen.findAllByTestId('channel-card')

    await user.click(screen.getByTestId('channel-peers-ch_2'))
    const dialog = await screen.findByTestId('channel-peers-dialog')
    await waitFor(() => expect(within(dialog).getByTestId('channel-peer-row-staff-1')).toBeInTheDocument())
    expect(within(dialog).getByTestId('channel-peer-push-input-staff-1')).toBeDisabled()
    expect(within(dialog).getByTestId('channel-peer-push-staff-1')).toBeDisabled()
    expect(within(dialog).getByTestId('channel-push-disabled')).toHaveTextContent('渠道未启用')
  })

  it('renders API failures as an alert and translates in English', async () => {
    const user = userEvent.setup()
    installHost({ failAction: { command: 'channel_toggle', message: 'host refused toggle' } })
    renderAt('/channels')
    const cards = await screen.findAllByTestId('channel-card')
    await user.click(within(cards[0]).getByTestId('channel-toggle-ch_1'))
    const alert = await screen.findByTestId('channel-error')
    expect(alert).toHaveAttribute('role', 'alert')
    expect(alert).toHaveTextContent('host refused toggle')
    cleanup()

    window.localStorage.setItem('anvil.language', 'en-US')
    installHost()
    renderAt('/channels')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByRole('heading', { level: 1, name: 'Channels' })).toBeInTheDocument()
    await waitFor(() => expect(screen.getByText('Running')).toBeInTheDocument())
    expect(screen.getAllByText('DingTalk bot')).toHaveLength(2)
    expect(screen.queryByText('钉钉机器人')).toBeNull()
    await user.click(screen.getByTestId('channel-peers-ch_1'))
    const dialog = await screen.findByTestId('channel-peers-dialog')
    await waitFor(() => expect(within(dialog).getByText('Direct')).toBeInTheDocument())
  })
})
