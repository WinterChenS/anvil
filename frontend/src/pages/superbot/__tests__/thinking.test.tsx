import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { act, cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { SuperbotSnapshot } from '../client'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function snapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    idleMinutes: 60,
    busy: true,
    messages: [],
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    capabilities: { version: 1, actions: [], capabilities: [] },
    ...overrides,
  }
}

function installHost(initial: SuperbotSnapshot) {
  let current = clone(initial)
  let failSnapshot: string | null = null
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let seq = 0
  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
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
      if (failSnapshot) throw new Error(failSnapshot)
      return clone(current)
    }
    if (command === 'superbot_command') return clone(current)
    if (command === 'schedule_overview') {
      return {
        schedules: [],
        runs: [],
        stats: {
          total: 0,
          enabled: 0,
          running: 0,
          todayRuns: 0,
          weekRuns: 0,
          weekFailed: 0,
          successRate: null,
          avgDurationMs: null,
          nextRunAt: null,
        },
        trend: [],
      }
    }
    return null
  })
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: {
      invoke,
      transformCallback: (callback: (event: unknown) => void) => {
        seq += 1
        callbacks.set(seq, callback)
        return seq
      },
    } as unknown as TauriInternals,
  })
  return {
    setSnapshot(next: SuperbotSnapshot) {
      current = clone(next)
    },
    setFailSnapshot(message: string | null) {
      failSnapshot = message
    },
    triggerChanged() {
      const listener = listeners.get('anvil://superbot-changed')
      if (!listener) throw new Error('superbot listener not registered')
      listener({ event: 'anvil://superbot-changed', id: 0, payload: {} })
    },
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

describe('thinking emoji placeholder', () => {
  it('shows one animated emoji while busy after the latest user message and exposes no process text', async () => {
    installHost(
      snapshot({
        messages: [
          { id: 'a0', role: 'assistant', text: '较早的回复', at: 500 },
          { id: 'u1', role: 'user', text: '帮我创建 Bot', at: 1000 },
        ],
        tasks: [
          { id: 't1', kind: 'action', title: '动作 create_bot', status: 'running', detail: '执行中' },
        ],
      }),
    )
    renderAt()
    const placeholder = await screen.findByTestId('superbot-thinking-placeholder')
    expect(placeholder).toHaveClass('sb-message', 'sb-message-assistant', 'sb-message-thinking')
    const emoji = placeholder.querySelector('.sb-thinking-emoji')
    expect(emoji).not.toBeNull()
    expect(emoji?.textContent).toBe('✨')
    expect(placeholder.querySelector('.sb-thinking-bubble')).toHaveAttribute('role', 'status')
    expect(placeholder.textContent).toContain('正在处理…')
    expect(placeholder.textContent).not.toContain('动作 create_bot')
    expect(placeholder.textContent).not.toContain('执行中')
    expect(placeholder.textContent).not.toMatch(/工具|搜索|思考|调用|thinking|search|tool/i)
    expect((placeholder.textContent?.match(/[\u2728]/g) ?? []).length).toBe(1)
    // Task cards stay separate real records alongside the placeholder.
    expect(screen.getByTestId('superbot-task-t1')).toHaveTextContent('动作 create_bot')
  })

  it('hides the placeholder when the next assistant reply arrives or the bot settles', async () => {
    const host = installHost(
      snapshot({
        messages: [{ id: 'u1', role: 'user', text: '帮我创建 Bot', at: 1000 }],
      }),
    )
    renderAt()
    await screen.findByTestId('superbot-thinking-placeholder')

    host.setSnapshot(
      snapshot({
        busy: true,
        messages: [
          { id: 'u1', role: 'user', text: '帮我创建 Bot', at: 1000 },
          { id: 'a1', role: 'assistant', text: '已准备好。', at: 2000 },
        ],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull())

    host.setSnapshot(
      snapshot({
        busy: false,
        messages: [{ id: 'u2', role: 'user', text: '再来一次', at: 3000 }],
      }),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await waitFor(() => expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull())
  })

  it('does not show the placeholder when disabled, already answered, or the snapshot read fails', async () => {
    installHost(
      snapshot({
        enabled: false,
        busy: true,
        messages: [{ id: 'u1', role: 'user', text: '未启用', at: 1000 }],
      }),
    )
    const view = renderAt()
    await screen.findByTestId('superbot-disabled')
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    view.unmount()

    const answered = installHost(
      snapshot({
        busy: true,
        messages: [
          { id: 'u1', role: 'user', text: '问', at: 1000 },
          { id: 'a1', role: 'assistant', text: '答', at: 2000 },
        ],
      }),
    )
    const second = renderAt()
    await screen.findByTestId('superbot-message-a1')
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    answered.setSnapshot(
      snapshot({
        messages: [{ id: 'u2', role: 'user', text: '新问题', at: 3000 }],
      }),
    )
    await act(async () => {
      answered.triggerChanged()
    })
    await screen.findByTestId('superbot-thinking-placeholder')
    answered.setFailSnapshot('ledger unavailable')
    await act(async () => {
      answered.triggerChanged()
    })
    await screen.findByTestId('superbot-error')
    expect(screen.queryByTestId('superbot-thinking-placeholder')).toBeNull()
    second.unmount()
  })

  it('defines restrained transform/opacity animations with a reduced-motion opt-out', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/superbot/superbot.css'), 'utf8')
    for (const token of [
      '.sb-message-thinking',
      '.sb-thinking-bubble',
      '.sb-thinking-emoji',
      '@keyframes sb-user-enter',
      '@keyframes sb-assistant-enter',
      '@keyframes sb-thinking-bounce',
      '@keyframes sb-check-pop',
      'scroll-behavior: smooth',
    ]) {
      expect(css, token).toContain(token)
    }
    const userBlock = css.slice(css.indexOf('.sb-bubble-user {'), css.indexOf('}', css.indexOf('.sb-bubble-user {')))
    expect(userBlock).toContain('animation: sb-user-enter')
    const assistantBlock = css.slice(
      css.indexOf('.sb-bubble-assistant {'),
      css.indexOf('}', css.indexOf('.sb-bubble-assistant {')),
    )
    expect(assistantBlock).toContain('animation: sb-assistant-enter')
    expect(css).toContain('.sb-approval-choice.is-selected')
    if (css.includes('will-change')) expect(css).toContain('will-change: transform')
    const reduced = css.slice(css.lastIndexOf('@media (prefers-reduced-motion: reduce)'))
    expect(reduced).toContain('scroll-behavior: auto')
    expect(reduced).toContain('.sb-thinking-emoji')
    expect(reduced).toContain('animation: none')
    expect(reduced).toContain('transition: none')
    // Animations remain transform/opacity-only (no layout properties keyed).
    for (const keyframe of ['sb-user-enter', 'sb-assistant-enter', 'sb-check-pop']) {
      const body = css.slice(css.indexOf(`@keyframes ${keyframe}`))
      const end = body.indexOf('}')
      const block = body.slice(0, body.indexOf('\n  }\n', end) + 4)
      expect(block).not.toMatch(/\b(?:top|left|right|bottom|width|height|margin|padding):/)
    }
    expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla|oklch|oklab|lab|lch)\(/)
  })
})
