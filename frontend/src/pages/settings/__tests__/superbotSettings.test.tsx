import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../../superbot/client'
import { PREF_SUPERBOT_TASK_DEBUG } from '../../../preferences/flags'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function baseSnapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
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
    ...overrides,
  }
}

/** Mirrors the host's `configure` semantics: only supplied fields change. */
function applyConfigure(state: SuperbotSnapshot, request: SuperbotCommand): SuperbotSnapshot {
  if (request.type !== 'configure') return state
  return {
    ...state,
    enabled: request.enabled ?? state.enabled,
    proactive: request.proactive ?? state.proactive,
    proactiveAutoReply: request.proactiveAutoReply ?? state.proactiveAutoReply,
    idleMinutes: request.idleMinutes ?? state.idleMinutes,
  }
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  holdSnapshot?: boolean
  failSnapshot?: () => string | null
  failCommand?: (request: SuperbotCommand) => string | null
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? baseSnapshot())
  let snapshotCalls = 0
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let callbackSeq = 0
  let releaseHold: (() => void) | null = null
  const held = options.holdSnapshot
    ? new Promise<void>((resolve) => {
        releaseHold = resolve
      })
    : null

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
    if (command === 'superbot_snapshot') {
      snapshotCalls += 1
      if (held) await held
      const failure = options.failSnapshot?.()
      if (failure) throw new Error(failure)
      return clone(current)
    }
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      const failure = options.failCommand?.(request)
      if (failure) throw new Error(failure)
      current = clone(applyConfigure(clone(current), request))
      return clone(current)
    }
    return null
  })

  const internals = {
    invoke,
    transformCallback: (callback: (event: unknown) => void) => {
      callbackSeq += 1
      callbacks.set(callbackSeq, callback)
      return callbackSeq
    },
  } as unknown as TauriInternals

  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals,
  })

  return {
    calls,
    snapshotCalls: () => snapshotCalls,
    listenerCount: (event = 'anvil://superbot-changed') => (listeners.has(event) ? 1 : 0),
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
    releaseSnapshot: () => releaseHold?.(),
    setSnapshot(next: SuperbotSnapshot) {
      current = clone(next)
    },
    triggerChanged() {
      const listener = listeners.get('anvil://superbot-changed')
      if (!listener) throw new Error('superbot listener not registered')
      listener({ event: 'anvil://superbot-changed', id: 0, payload: {} })
    },
  }
}

function renderAt(url = '/settings#superbot') {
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

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('settings super bot section availability', () => {
  it('reports honest unavailable on a plain browser entry with no host', async () => {
    renderAt()
    const panel = await screen.findByTestId('settings-superbot-panel')
    expect(panel).toHaveAttribute('data-state', 'unavailable')
    expect(screen.getByTestId('settings-superbot-unavailable')).toHaveTextContent(
      '当前页面无法读取本机超级 Bot 状态',
    )
    expect(screen.queryByRole('switch')).toBeNull()
    expect(screen.queryByTestId('settings-superbot-idle-input')).toBeNull()
    expect(screen.queryByTestId('settings-superbot-error')).toBeNull()
  })

  it('reports honest unavailable on the sample route even when a host exists', async () => {
    const host = installHost({ snapshot: baseSnapshot({ enabled: true }) })
    renderAt('/__sample/settings#superbot')
    const panel = await screen.findByTestId('settings-superbot-panel')
    expect(panel).toHaveAttribute('data-state', 'unavailable')
    expect(screen.getByTestId('settings-superbot-unavailable')).toBeInTheDocument()
    expect(screen.queryByRole('switch')).toBeNull()
    expect(host.snapshotCalls()).toBe(0)
    expect(host.commandCalls()).toEqual([])
  })
})

describe('settings super bot controls', () => {
  it('shows loading then the real host snapshot with dependent controls disabled', async () => {
    const host = installHost({
      snapshot: baseSnapshot({ enabled: false, proactive: true, idleMinutes: 60 }),
      holdSnapshot: true,
    })
    renderAt()
    const panel = await screen.findByTestId('settings-superbot-panel')
    expect(panel).toHaveAttribute('data-state', 'loading')
    expect(screen.getByTestId('settings-superbot-loading')).toHaveTextContent(
      '正在读取超级 Bot 状态…',
    )

    act(() => host.releaseSnapshot())
    await waitFor(() => expect(panel).toHaveAttribute('data-state', 'ready'))
    expect(screen.getByTestId('settings-superbot-enabled')).toHaveAttribute('aria-checked', 'false')
    expect(screen.getByTestId('settings-superbot-enabled')).toBeEnabled()
    expect(screen.getByTestId('settings-superbot-proactive')).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByTestId('settings-superbot-proactive')).toBeDisabled()
    expect(screen.getByTestId('settings-superbot-proactive-reply')).toBeDisabled()
    expect(screen.getByTestId('settings-superbot-proactive-reply')).toHaveAccessibleDescription(
      /默认关闭/,
    )
    expect(screen.getByTestId('settings-superbot-idle-input')).toBeDisabled()
    expect(screen.getByTestId('settings-superbot-idle-input')).toHaveValue(60)
    expect(screen.getByTestId('settings-superbot-idle-apply')).toBeDisabled()
    expect(screen.queryByTestId('settings-superbot-error')).toBeNull()
  })

  it('sends configure for enable, proactive and proactive reply and applies host responses', async () => {
    const host = installHost({ snapshot: baseSnapshot({ enabled: false }) })
    const user = userEvent.setup()
    renderAt()
    const panel = await screen.findByTestId('settings-superbot-panel')
    await waitFor(() => expect(panel).toHaveAttribute('data-state', 'ready'))

    const enabled = screen.getByTestId('settings-superbot-enabled')
    expect(enabled).toHaveAccessibleName('启用超级 Bot')
    expect(enabled).toHaveAttribute('aria-checked', 'false')
    await user.click(enabled)
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'configure', enabled: true }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('settings-superbot-enabled')).toHaveAttribute('aria-checked', 'true'),
    )
    expect(screen.getByTestId('settings-superbot-proactive')).toBeEnabled()
    expect(screen.getByTestId('settings-superbot-idle-input')).toBeEnabled()
    expect(screen.getByTestId('settings-superbot-proactive-reply')).toBeDisabled()

    await user.click(screen.getByTestId('settings-superbot-proactive'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'configure', proactive: true }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('settings-superbot-proactive')).toHaveAttribute(
        'aria-checked',
        'true',
      ),
    )
    expect(screen.getByTestId('settings-superbot-proactive-reply')).toBeEnabled()

    await user.click(screen.getByTestId('settings-superbot-proactive-reply'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'configure', proactiveAutoReply: true }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('settings-superbot-proactive-reply')).toHaveAttribute(
        'aria-checked',
        'true',
      ),
    )

    await user.click(screen.getByTestId('settings-superbot-enabled'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'configure', enabled: false }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('settings-superbot-enabled')).toHaveAttribute(
        'aria-checked',
        'false',
      ),
    )
    expect(screen.getByTestId('settings-superbot-proactive')).toBeDisabled()
    expect(screen.getByTestId('settings-superbot-proactive-reply')).toBeDisabled()
    expect(screen.getByTestId('settings-superbot-idle-input')).toBeDisabled()
    expect(screen.getByTestId('settings-superbot-idle-apply')).toBeDisabled()
  })

  it('validates idle minutes (1..=1440) before sending configure', async () => {
    const host = installHost({ snapshot: baseSnapshot({ enabled: true, idleMinutes: 60 }) })
    const user = userEvent.setup()
    renderAt()
    const input = await screen.findByTestId('settings-superbot-idle-input')
    const apply = screen.getByTestId('settings-superbot-idle-apply')
    const idleCommands = () =>
      host.commandCalls().filter((call) => call.type === 'configure' && 'idleMinutes' in call)

    await user.clear(input)
    await user.type(input, '0')
    await user.click(apply)
    expect(screen.getByTestId('settings-superbot-idle-error')).toHaveTextContent('1 到 1440')
    expect(input).toHaveAttribute('aria-invalid', 'true')
    expect(idleCommands()).toEqual([])

    await user.clear(input)
    await user.type(input, '1441')
    await user.click(apply)
    expect(screen.getByTestId('settings-superbot-idle-error')).toBeInTheDocument()
    expect(idleCommands()).toEqual([])

    await user.clear(input)
    await user.click(apply)
    expect(screen.getByTestId('settings-superbot-idle-error')).toBeInTheDocument()
    expect(idleCommands()).toEqual([])

    await user.type(input, '45')
    expect(screen.queryByTestId('settings-superbot-idle-error')).toBeNull()
    await user.click(apply)
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'configure', idleMinutes: 45 }),
    )
    await waitFor(() => expect(input).toHaveValue(45))
    expect(input).toHaveAttribute('aria-invalid', 'false')
    expect(screen.queryByTestId('settings-superbot-idle-error')).toBeNull()
  })

  it('shows a safe load failure with retry and recovers', async () => {
    let fail = true
    const host = installHost({
      snapshot: baseSnapshot({ enabled: true }),
      failSnapshot: () => (fail ? 'ledger unavailable' : null),
    })
    const user = userEvent.setup()
    renderAt()
    const error = await screen.findByTestId('settings-superbot-error')
    expect(error).toHaveTextContent('读取超级 Bot 状态失败：ledger unavailable')
    expect(screen.getByTestId('settings-superbot-retry')).toHaveTextContent('重试')
    expect(screen.queryByRole('switch')).toBeNull()

    fail = false
    await user.click(screen.getByTestId('settings-superbot-retry'))
    await waitFor(() => expect(screen.getByTestId('settings-superbot-enabled')).toBeInTheDocument())
    expect(screen.queryByTestId('settings-superbot-error')).toBeNull()
    expect(host.snapshotCalls()).toBe(2)
  })

  it('keeps a failed configure safe without leaking snapshot summary text', async () => {
    const SECRET_SUMMARY = '内部摘要正文不应出现在错误区'
    installHost({
      snapshot: baseSnapshot({
        enabled: false,
        context: {
          ...emptySuperbotContext(),
          summary: {
            text: SECRET_SUMMARY,
            throughMessageId: 'm-1',
            coveredMessages: 1,
            updatedAt: 1,
            trigger: 'auto',
          },
        },
      }),
      failCommand: (request) => (request.type === 'configure' ? 'superbot: 当前不可写入' : null),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('settings-superbot-enabled')
    await user.click(screen.getByTestId('settings-superbot-enabled'))
    const alert = await screen.findByTestId('settings-superbot-action-error')
    expect(alert).toHaveTextContent('操作失败：superbot: 当前不可写入')
    expect(alert).not.toHaveTextContent(SECRET_SUMMARY)
    expect(screen.getByTestId('settings-superbot-enabled')).toHaveAttribute('aria-checked', 'false')
  })

  it('refreshes controls when the host sends a changed invalidation', async () => {
    const host = installHost({ snapshot: baseSnapshot({ enabled: false }) })
    renderAt()
    const panel = await screen.findByTestId('settings-superbot-panel')
    await waitFor(() => expect(panel).toHaveAttribute('data-state', 'ready'))
    await waitFor(() => expect(host.listenerCount()).toBe(1))
    expect(screen.getByTestId('settings-superbot-enabled')).toHaveAttribute('aria-checked', 'false')

    host.setSnapshot(baseSnapshot({ enabled: true, proactive: true, idleMinutes: 90 }))
    await act(async () => host.triggerChanged())
    await waitFor(() =>
      expect(screen.getByTestId('settings-superbot-enabled')).toHaveAttribute('aria-checked', 'true'),
    )
    expect(screen.getByTestId('settings-superbot-proactive')).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByTestId('settings-superbot-proactive')).toBeEnabled()
    expect(screen.getByTestId('settings-superbot-idle-input')).toHaveValue(90)
  })

  it('toggles the local task debug preference off by default and persists it without a host command', async () => {
    const host = installHost({ snapshot: baseSnapshot({ enabled: true }) })
    const user = userEvent.setup()
    const view = renderAt()
    const panel = await screen.findByTestId('settings-superbot-panel')
    await waitFor(() => expect(panel).toHaveAttribute('data-state', 'ready'))
    const toggle = screen.getByTestId('settings-superbot-task-debug')
    expect(toggle).toHaveAttribute('role', 'switch')
    expect(toggle).toHaveAccessibleName('显示任务调试信息')
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect(toggle).toHaveAccessibleDescription(/默认关闭/)
    expect(window.localStorage.getItem(PREF_SUPERBOT_TASK_DEBUG)).toBeNull()
    expect(host.commandCalls()).toEqual([])

    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    expect(window.localStorage.getItem(PREF_SUPERBOT_TASK_DEBUG)).toBe('1')
    expect(host.commandCalls()).toEqual([])

    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect(window.localStorage.getItem(PREF_SUPERBOT_TASK_DEBUG)).toBe('0')

    await user.click(toggle)
    view.unmount()
    renderAt()
    const restoredPanel = await screen.findByTestId('settings-superbot-panel')
    await waitFor(() => expect(restoredPanel).toHaveAttribute('data-state', 'ready'))
    expect(screen.getByTestId('settings-superbot-task-debug')).toHaveAttribute('aria-checked', 'true')
    expect(host.commandCalls()).toEqual([])
  })

  it('renders the section and controls in English without Chinese copy', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    installHost({ snapshot: baseSnapshot({ enabled: false, proactive: false }) })
    renderAt()
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByTestId('settings-nav-superbot')).toHaveTextContent('Super Bot')
    const panel = screen.getByTestId('settings-superbot-panel')
    await waitFor(() => expect(panel).toHaveAttribute('data-state', 'ready'))
    expect(screen.getByRole('switch', { name: 'Enable Super Bot' })).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Proactive follow-ups' })).toBeDisabled()
    expect(screen.getByTestId('settings-superbot-idle-input')).toBeDisabled()
    expect(panel.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(panel.textContent ?? '').not.toMatch(/(?:settings|superbot)\.[a-z]/)
  })
})
