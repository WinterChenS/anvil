import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  parseSuperbotSnapshot,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../client'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

const NOW = 1_767_578_400_000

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

function pendingItem(overrides: Partial<SuperbotSnapshot['pending'][number]> = {}) {
  return {
    id: 'pending-3',
    title: '选择供应商',
    background: '两家报价差异 12%',
    options: ['选 A', '选 B'],
    next: '按所选供应商继续',
    at: NOW,
    anchorMessageId: 'm2',
    ...overrides,
  }
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  failCommand?: (request: SuperbotCommand) => string | null
  holdCommand?: (request: SuperbotCommand) => Promise<void> | null
  onCommand?: (request: SuperbotCommand, current: SuperbotSnapshot) => SuperbotSnapshot
}

function applyHostCommand(state: SuperbotSnapshot, request: SuperbotCommand): SuperbotSnapshot {
  switch (request.type) {
    case 'choose_pending': {
      const item = state.pending.find((row) => row.id === request.id)
      if (!item) throw new Error(`superbot: 待决策事项 ${request.id} 不存在或已处理`)
      if (
        !Number.isInteger(request.optionIndex) ||
        request.optionIndex < 0 ||
        request.optionIndex >= item.options.length
      ) {
        throw new Error(`superbot: 待决策事项 ${request.id} 的选项序号无效`)
      }
      const selectedText = item.options[request.optionIndex]
      return {
        ...state,
        pending: state.pending.filter((row) => row.id !== request.id),
        messages: [
          ...state.messages,
          {
            id: `msg-choice-${state.messages.length + 1}`,
            role: 'user',
            text: selectedText,
            at: NOW + 1000,
          },
        ],
        pendingHistory: [
          {
            id: item.id,
            title: item.title,
            background: item.background,
            options: item.options,
            next: item.next,
            selectedIndex: request.optionIndex,
            selectedText,
            anchorMessageId: item.anchorMessageId,
            at: NOW + 1000,
          },
          ...state.pendingHistory,
        ],
      }
    }
    case 'configure':
    case 'send':
    case 'steer':
    case 'stop':
    case 'handoff':
    case 'decide':
    case 'activity':
    case 'compact':
    case 'goal_update':
    case 'goal_delete':
    case 'visible':
      return state
  }
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? snapshot())
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let callbackSeq = 0

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (command === 'plugin:event|listen') {
      const id = Number(args?.handler)
      const event = String(args?.event ?? '')
      const callback = callbacks.get(id)
      if (callback) listeners.set(event, callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'superbot_snapshot') return clone(current)
    if (command === 'superbot_command') {
      const request = args?.request as SuperbotCommand
      const failure = options.failCommand?.(request)
      if (failure) throw new Error(failure)
      const hold = options.holdCommand?.(request)
      if (hold) await hold
      current = clone(options.onCommand?.(request, clone(current)) ?? applyHostCommand(current, request))
      return clone(current)
    }
    if (command === 'schedule_overview') return { schedules: [], runs: [], stats: null, trend: [] }
    if (command === 'browser_tabs') return null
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
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
  }
}

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const BASE_MESSAGES: SuperbotSnapshot['messages'] = [
  { id: 'm1', role: 'user', text: '帮我在两家供应商里定一个', at: NOW - 2000 },
  { id: 'm2', role: 'assistant', text: '请选择你更倾向的方案。', at: NOW - 1000 },
]

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('structured pending choices', () => {
  it('renders blue pill options inside the anchored assistant bubble and sends a real choose_pending', async () => {
    const host = installHost({
      snapshot: snapshot({ messages: BASE_MESSAGES, pending: [pendingItem()] }),
    })
    const user = userEvent.setup()
    renderAt()
    const assistantRow = await screen.findByTestId('superbot-message-m2')
    const bubble = assistantRow.querySelector('.sb-bubble-assistant') as HTMLElement
    const card = within(bubble).getByTestId('superbot-pending-pending-3')
    expect(card).toHaveTextContent('选择供应商')
    expect(card).toHaveTextContent('两家报价差异 12%')
    expect(card).toHaveTextContent('按所选供应商继续')
    expect(card).toHaveAttribute('data-anchor', 'm2')
    expect(card).toHaveAttribute('data-selected-index', 'none')
    expect(card).toHaveAttribute('data-resolved', 'false')
    const choices = within(card).getAllByRole('button')
    expect(choices).toHaveLength(2)
    expect(choices[0]).toHaveClass('sb-pending-choice', 'is-primary')
    expect(choices[1]).toHaveClass('sb-pending-choice', 'is-primary')
    expect(choices[0]).not.toHaveClass('is-selected')
    expect(screen.getByText('选择会作为你的真实消息发给超级 Bot', { exact: false })).toBeInTheDocument()

    await user.click(within(card).getByTestId('superbot-pending-option-pending-3-1'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'choose_pending',
        id: 'pending-3',
        optionIndex: 1,
      }),
    )
    await waitFor(() =>
      expect(screen.getByTestId('superbot-pending-pending-3')).toHaveAttribute(
        'data-selected-index',
        '1',
      ),
    )
    const selectedCard = screen.getByTestId('superbot-pending-pending-3')
    expect(selectedCard.closest('.sb-message')).toBe(assistantRow)
    expect(selectedCard).toHaveAttribute('data-resolved', 'true')
    const selected = screen.getByTestId('superbot-pending-option-pending-3-1')
    const other = screen.getByTestId('superbot-pending-option-pending-3-0')
    expect(selected).toHaveClass('is-selected')
    expect(selected).toBeDisabled()
    expect(selected).toHaveAttribute('aria-pressed', 'true')
    expect(selected.querySelector('.sb-pending-check')).not.toBeNull()
    expect(other).toHaveClass('is-dimmed')
    expect(other).toBeDisabled()
    expect(other).toHaveAttribute('aria-pressed', 'false')

    // The real host-appended user message is the only echo; no synthetic duplicate.
    const userRows = screen.getAllByRole('listitem').filter((row) => row.dataset.role === 'user')
    expect(userRows.filter((row) => row.textContent?.includes('选 B'))).toHaveLength(1)
    expect(screen.getByTestId('superbot-message-msg-choice-3')).toHaveTextContent('选 B')
    expect(screen.queryByTestId('superbot-pending-echo-pending-3')).toBeNull()
    const sends = host.commandCalls().filter((call) => call.type === 'choose_pending')
    expect(sends).toHaveLength(1)
    // Disabled choices never fire a second command.
    await user.click(other)
    await user.click(selected)
    expect(host.commandCalls().filter((call) => call.type === 'choose_pending')).toHaveLength(1)
  })

  it('shows the optimistic selection and echo while the command is in flight, then settles without duplicates', async () => {
    let release: (() => void) | null = null
    const hold = new Promise<void>((resolve) => {
      release = resolve
    })
    const host = installHost({
      snapshot: snapshot({ messages: BASE_MESSAGES, pending: [pendingItem()] }),
      holdCommand: (request) => (request.type === 'choose_pending' ? hold : null),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-pending-pending-3')
    await user.click(screen.getByTestId('superbot-pending-option-pending-3-0'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-pending-pending-3')).toHaveAttribute(
        'data-selected-index',
        '0',
      ),
    )
    const inFlight = screen.getByTestId('superbot-pending-pending-3')
    expect(screen.getByTestId('superbot-pending-option-pending-3-0')).toHaveClass('is-selected')
    expect(screen.getByTestId('superbot-pending-option-pending-3-1')).toHaveClass(
      'is-dimmed',
    )
    for (const button of within(inFlight).getAllByRole('button')) expect(button).toBeDisabled()
    const optimistic = screen.getByTestId('superbot-pending-echo-pending-3')
    expect(optimistic).toHaveAttribute('data-role', 'user')
    expect(optimistic).toHaveAttribute('data-local', 'true')
    expect(optimistic).toHaveTextContent('选 A')
    expect(host.commandCalls().filter((call) => call.type === 'choose_pending')).toHaveLength(1)

    await act(async () => {
      release?.()
    })
    await waitFor(() =>
      expect(screen.getByTestId('superbot-message-msg-choice-3')).toHaveTextContent('选 A'),
    )
    expect(screen.queryByTestId('superbot-pending-echo-pending-3')).toBeNull()
    const userRows = screen.getAllByRole('listitem').filter((row) => row.dataset.role === 'user')
    expect(userRows.filter((row) => row.textContent?.includes('选 A'))).toHaveLength(1)
    expect(screen.getByTestId('superbot-pending-pending-3')).toHaveAttribute(
      'data-selected-index',
      '0',
    )
  })

  it('restores the selected card and real echo from persisted pendingHistory after remount', async () => {
    installHost({
      snapshot: snapshot({
        messages: [
          ...BASE_MESSAGES,
          { id: 'msg-choice-3', role: 'user', text: '选 B', at: NOW + 1000 },
        ],
        pendingHistory: [
          {
            id: 'pending-3',
            title: '选择供应商',
            background: '两家报价差异 12%',
            options: ['选 A', '选 B'],
            next: '按所选供应商继续',
            selectedIndex: 1,
            selectedText: '选 B',
            anchorMessageId: 'm2',
            at: NOW + 1000,
          },
        ],
      }),
    })
    renderAt()
    const assistantRow = await screen.findByTestId('superbot-message-m2')
    const card = within(
      assistantRow.querySelector('.sb-bubble-assistant') as HTMLElement,
    ).getByTestId('superbot-pending-pending-3')
    expect(card).toHaveAttribute('data-resolved', 'true')
    expect(card).toHaveAttribute('data-selected-index', '1')
    expect(screen.getByTestId('superbot-pending-option-pending-3-1')).toHaveClass('is-selected')
    expect(screen.getByTestId('superbot-pending-option-pending-3-0')).toHaveClass('is-dimmed')
    const userRows = screen.getAllByRole('listitem').filter((row) => row.dataset.role === 'user')
    expect(userRows.filter((row) => row.textContent?.includes('选 B'))).toHaveLength(1)
    expect(screen.queryByTestId('superbot-pending-echo-pending-3')).toBeNull()

    cleanup()
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__

    // No anchor: history restores in a synthetic assistant bubble.
    installHost({
      snapshot: snapshot({
        pendingHistory: [
          {
            id: 'pending-synthetic',
            title: '选择发布窗口',
            background: '今晚或明早',
            options: ['今晚', '明早'],
            next: '按窗口继续',
            selectedIndex: 1,
            selectedText: '明早',
            anchorMessageId: null,
            at: NOW + 1000,
          },
        ],
      }),
    })
    renderAt()
    const syntheticRow = await screen.findByTestId('superbot-pending-message')
    const syntheticCard = within(syntheticRow).getByTestId('superbot-pending-pending-synthetic')
    expect(syntheticCard).toHaveAttribute('data-selected-index', '1')
    expect(within(syntheticRow).getByText('请选择下面的选项：')).toBeInTheDocument()
  })

  it('renders an anchorless live pending choice in a synthetic assistant bubble', async () => {
    const host = installHost({
      snapshot: snapshot({ pending: [pendingItem({ id: 'pending-9', anchorMessageId: null })] }),
    })
    const user = userEvent.setup()
    renderAt()
    const syntheticRow = await screen.findByTestId('superbot-pending-message')
    expect(syntheticRow).toHaveClass('sb-message-assistant')
    const card = within(syntheticRow).getByTestId('superbot-pending-pending-9')
    expect(card).toHaveAttribute('data-anchor', 'synthetic')
    await user.click(within(card).getByTestId('superbot-pending-option-pending-9-0'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'choose_pending',
        id: 'pending-9',
        optionIndex: 0,
      }),
    )
  })

  it('surfaces expired/invalid and rejected choices without inventing a selection or echo', async () => {
    installHost({
      snapshot: snapshot({
        messages: BASE_MESSAGES,
        pending: [
          pendingItem({ id: 'pending-stale' }),
          pendingItem({ id: 'pending-queued', title: '第二件事', anchorMessageId: 'm2' }),
        ],
      }),
      failCommand: (request) => {
        if (request.type !== 'choose_pending') return null
        return request.id === 'pending-stale'
          ? 'superbot: 待决策事项 pending-stale 不存在或已处理'
          : 'superbot: 待处理消息队列已满'
      },
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-pending-pending-stale')
    await user.click(screen.getByTestId('superbot-pending-option-pending-stale-0'))
    const stale = await screen.findByTestId('superbot-pending-pending-stale')
    await waitFor(() => expect(stale).toHaveAttribute('data-expired', 'true'))
    expect(stale).toHaveTextContent('此待决策事项已失效或已被处理。')
    for (const button of within(stale).getAllByRole('button')) expect(button).toBeDisabled()
    expect(stale).toHaveAttribute('data-selected-index', 'none')
    expect(screen.getByTestId('superbot-pending-expired-pending-stale')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-action-error')).toHaveTextContent('不存在或已处理')

    // Non-expiry rejection keeps the card selectable again, with no false echo.
    await user.click(screen.getByTestId('superbot-pending-option-pending-queued-0'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-action-error')).toHaveTextContent('队列已满'),
    )
    const queued = screen.getByTestId('superbot-pending-pending-queued')
    expect(queued).toHaveAttribute('data-expired', 'false')
    expect(queued).toHaveAttribute('data-selected-index', 'none')
    expect(screen.getByTestId('superbot-pending-option-pending-queued-0')).not.toBeDisabled()
    expect(screen.queryByTestId('superbot-pending-echo-pending-queued')).toBeNull()
    expect(screen.queryByTestId('superbot-pending-echo-pending-stale')).toBeNull()
  })

  it('parses pending snapshots strictly and tolerates older hosts without pending fields', () => {
    const base = snapshot()
    const legacy = { ...base } as Partial<SuperbotSnapshot>
    delete legacy.pending
    delete legacy.pendingHistory
    const parsedLegacy = parseSuperbotSnapshot(legacy)
    expect(parsedLegacy.pending).toEqual([])
    expect(parsedLegacy.pendingHistory).toEqual([])

    const parsed = parseSuperbotSnapshot({
      ...base,
      pending: [pendingItem({ anchorMessageId: null })],
      pendingHistory: [
        {
          id: 'pending-3',
          title: '选择供应商',
          background: '背景',
          options: ['选 A', '选 B'],
          next: '继续',
          selectedIndex: 1,
          selectedText: '选 B',
          anchorMessageId: 'm2',
          at: NOW,
        },
      ],
    })
    expect(parsed.pending[0].anchorMessageId).toBeNull()
    expect(parsed.pendingHistory[0].selectedIndex).toBe(1)

    expect(() => parseSuperbotSnapshot({ ...base, pending: 'nope' })).toThrow(/pending/)
    expect(() =>
      parseSuperbotSnapshot({
        ...base,
        pending: [{ ...pendingItem(), options: ['A', 2] }],
      }),
    ).toThrow(/options/)
    expect(() =>
      parseSuperbotSnapshot({
        ...base,
        pendingHistory: [
          {
            id: 'p',
            title: 't',
            background: 'b',
            options: ['A'],
            next: 'n',
            selectedIndex: -1,
            selectedText: 'A',
            anchorMessageId: null,
            at: NOW,
          },
        ],
      }),
    ).toThrow(/selectedIndex/)
  })

  it('renders pending copy in English and keeps the pillar CSS blue/selected/dimmed', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    window.localStorage.setItem('anvil.language.chosen', '1')
    installHost({
      snapshot: snapshot({
        messages: [
          { id: 'm1', role: 'user', text: 'Pick a vendor', at: NOW - 2000 },
          { id: 'm2', role: 'assistant', text: 'Choose below.', at: NOW - 1000 },
        ],
        pending: [
          pendingItem({
            title: 'Pick a vendor',
            background: '12% price gap',
            options: ['Option A', 'Option B'],
            next: 'Proceed with the choice',
          }),
        ],
      }),
    })
    const page = renderAt()
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    await screen.findByTestId('superbot-pending-pending-3')
    expect(screen.getByText('Next: Proceed with the choice')).toBeInTheDocument()
    expect(
      screen.getByText('Your choice is sent to Super Bot as a real message', { exact: false }),
    ).toBeInTheDocument()
    expect(within(page.container).getByText('Choose below.')).toBeInTheDocument()
    expect(page.container.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)

    const css = (await import('node:fs')).readFileSync(
      `${process.cwd()}/src/pages/superbot/superbot.css`,
      'utf8',
    )
    expect(css).toContain('.sb-pending-choice.is-primary')
    expect(css).toContain('var(--accent-soft)')
    expect(css).toContain('.sb-pending-choice.is-selected')
    expect(css).toContain('.sb-pending-choice.is-dimmed')
    expect(css).toContain('.sb-pending-check')
    expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla|oklch|oklab|lab|lch)\(/)
  })
})
