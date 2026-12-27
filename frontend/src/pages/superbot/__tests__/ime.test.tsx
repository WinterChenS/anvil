import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { emptySuperbotContext, type SuperbotCommand, type SuperbotSnapshot } from '../client'

function snapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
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

function installHost(initial: SuperbotSnapshot = snapshot()) {
  let current = JSON.parse(JSON.stringify(initial)) as SuperbotSnapshot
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
    if (command === 'superbot_snapshot') return JSON.parse(JSON.stringify(current))
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      void request
      return JSON.parse(JSON.stringify(current))
    }
    if (command === 'schedule_overview') return { schedules: [], runs: [], stats: null, trend: [] }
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
  return {
    calls,
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
  }
}

function renderAt() {
  return render(
    <MemoryRouter initialEntries={['/superbot']}>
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

describe('IME composition guard', () => {
  it('never sends or clears the draft on an Enter that belongs to IME composition', async () => {
    const host = installHost()
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')
    const form = screen.getByTestId('superbot-composer-form')
    fireEvent.change(composer, { target: { value: '你好世界' } })

    const sendCalls = () => host.commandCalls().filter((call) => call.type === 'send')
    fireEvent.compositionStart(composer)
    fireEvent.keyDown(composer, { key: 'Enter', isComposing: true })
    expect(sendCalls()).toEqual([])
    expect(composer).toHaveValue('你好世界')

    // Some WebViews report only the legacy 229 keyCode for an IME Enter.
    const imeKey = new KeyboardEvent('keydown', {
      key: 'Enter',
      bubbles: true,
      cancelable: true,
    })
    Object.defineProperty(imeKey, 'keyCode', { get: () => 229 })
    fireEvent(composer, imeKey)
    expect(sendCalls()).toEqual([])
    expect(composer).toHaveValue('你好世界')

    // Submitting the form while composing is guarded too.
    fireEvent.submit(form)
    expect(sendCalls()).toEqual([])
    expect(composer).toHaveValue('你好世界')

    // After composition ends, a normal Enter sends once and clears the draft.
    fireEvent.compositionEnd(composer)
    fireEvent.keyDown(composer, { key: 'Enter' })
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'send', text: '你好世界', attachments: [] }),
    )
    await waitFor(() => expect(composer).toHaveValue(''))
    expect(host.commandCalls().filter((call) => call.type === 'send')).toHaveLength(1)
  })

  it('keeps Shift+Enter as a newline and sends on Ctrl+Enter after composition', async () => {
    installHost()
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')
    fireEvent.change(composer, { target: { value: '第一行' } })
    fireEvent.keyDown(composer, { key: 'Enter', shiftKey: true })
    expect(screen.queryByDisplayValue('第一行')).toBeInTheDocument()
    fireEvent.keyDown(composer, { key: 'Enter', ctrlKey: true })
    await waitFor(() => expect(screen.getByTestId('superbot-composer')).toHaveValue(''))
  })
})

