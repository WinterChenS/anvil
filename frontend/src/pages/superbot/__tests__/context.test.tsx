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
  type SuperbotContextState,
  type SuperbotSnapshot,
} from '../client'
import { buildSuperbotTimeline } from '../timeline'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

const NOW = 1_767_578_400_000

function contextState(overrides: Partial<SuperbotContextState> = {}): SuperbotContextState {
  return {
    summary: null,
    compactions: [],
    totalMessages: 12,
    uncompactedMessages: 8,
    contextChars: 4_200,
    estimatedTokens: 2_100,
    triggerChars: 10_000,
    keepRecentMessages: 4,
    windowTokens: 128_000,
    compacting: false,
    ...overrides,
  }
}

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
    context: contextState(),
    capabilities: { version: 1, actions: [], capabilities: [] },
    ...overrides,
  }
}

/** Raw wire snapshot used to prove legacy tolerance and strict present-field checks. */
function rawSnapshot(): Record<string, unknown> {
  return {
    enabled: true,
    proactive: false,
    idleMinutes: 60,
    busy: false,
    messages: [],
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    goals: [],
    capabilities: { version: 1, actions: [], capabilities: [] },
  }
}

function rawContext(overrides: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    summary: null,
    compactions: [],
    totalMessages: 14,
    uncompactedMessages: 8,
    contextChars: 4_200,
    estimatedTokens: 2_100,
    triggerChars: 10_000,
    keepRecentMessages: 4,
    windowTokens: 128_000,
    compacting: false,
    ...overrides,
  }
}

const SAMPLE_COMPACTION = {
  id: 'cmp-1',
  at: NOW - 2_000,
  trigger: 'auto',
  throughMessageId: 'm-5',
  coveredMessages: 5,
  beforeChars: 9_000,
  afterChars: 1_200,
}

describe('Superbot snapshot context parsing', () => {
  it('fills safe defaults for legacy snapshots without a context field', () => {
    const parsed = parseSuperbotSnapshot(rawSnapshot())
    expect(parsed.context).toEqual(emptySuperbotContext())
    expect(parsed.context).toMatchObject({
      summary: null,
      compactions: [],
      totalMessages: 0,
      uncompactedMessages: 0,
      contextChars: 0,
      estimatedTokens: 0,
      triggerChars: 0,
      keepRecentMessages: 0,
      windowTokens: null,
      compacting: false,
    })
  })

  it('tolerates a present context with the compactions list omitted', () => {
    const context = rawContext()
    delete context.compactions
    const parsed = parseSuperbotSnapshot({ ...rawSnapshot(), context })
    expect(parsed.context.compactions).toEqual([])
    expect(parsed.context.estimatedTokens).toBe(2_100)
    expect(parsed.context.windowTokens).toBe(128_000)
  })

  it('keeps an unknown context window null instead of inventing a value', () => {
    const context = rawContext()
    delete context.windowTokens
    const parsed = parseSuperbotSnapshot({ ...rawSnapshot(), context })
    expect(parsed.context.windowTokens).toBeNull()
  })

  it('parses a full host context object strictly', () => {
    const context = rawContext({
      summary: {
        text: '已确认只读范围与预算',
        throughMessageId: 'm-9',
        coveredMessages: 9,
        updatedAt: NOW - 500,
        trigger: 'auto',
      },
      compactions: [
        SAMPLE_COMPACTION,
        {
          id: 'cmp-2',
          at: NOW - 500,
          trigger: 'manual',
          throughMessageId: 'm-9',
          coveredMessages: 4,
          beforeChars: 8_000,
          afterChars: 1_300,
        },
      ],
      uncompactedMessages: 5,
      estimatedTokens: 3_250,
      compacting: true,
    })
    const parsed = parseSuperbotSnapshot({ ...rawSnapshot(), context })
    expect(parsed.context).toEqual({
      summary: {
        text: '已确认只读范围与预算',
        throughMessageId: 'm-9',
        coveredMessages: 9,
        updatedAt: NOW - 500,
        trigger: 'auto',
      },
      compactions: [
        SAMPLE_COMPACTION,
        {
          id: 'cmp-2',
          at: NOW - 500,
          trigger: 'manual',
          throughMessageId: 'm-9',
          coveredMessages: 4,
          beforeChars: 8_000,
          afterChars: 1_300,
        },
      ],
      totalMessages: 14,
      uncompactedMessages: 5,
      contextChars: 4_200,
      estimatedTokens: 3_250,
      triggerChars: 10_000,
      keepRecentMessages: 4,
      windowTokens: 128_000,
      compacting: true,
    })
  })

  it('parses a context window that is explicitly null', () => {
    const parsed = parseSuperbotSnapshot({
      ...rawSnapshot(),
      context: rawContext({ windowTokens: null }),
    })
    expect(parsed.context.windowTokens).toBeNull()
  })

  it('rejects malformed present context fields instead of guessing', () => {
    const missingSummary = rawContext()
    delete missingSummary.summary
    const cases: Array<[string, unknown, RegExp]> = [
      ['context is not an object', 'context', /context must be an object/],
      ['summary missing', missingSummary, /context\.summary/],
      [
        'summary trigger invalid',
        rawContext({
          summary: {
            text: 'x',
            throughMessageId: null,
            coveredMessages: 1,
            updatedAt: NOW,
            trigger: 'other',
          },
        }),
        /trigger/,
      ],
      [
        'summary throughMessageId not string/null',
        rawContext({
          summary: {
            text: 'x',
            throughMessageId: 7,
            coveredMessages: 1,
            updatedAt: NOW,
            trigger: 'auto',
          },
        }),
        /throughMessageId/,
      ],
      ['compactions not an array', rawContext({ compactions: {} }), /compactions/],
      [
        'summary entry not an object',
        rawContext({ compactions: ['bad'] }),
        /context\.compactions\[0\]/,
      ],
      [
        'compaction trigger invalid',
        rawContext({ compactions: [{ ...SAMPLE_COMPACTION, trigger: 'other' }] }),
        /trigger/,
      ],
      [
        'compaction empty id',
        rawContext({ compactions: [{ ...SAMPLE_COMPACTION, id: '  ' }] }),
        /id/,
      ],
      [
        'compaction negative coveredMessages',
        rawContext({ compactions: [{ ...SAMPLE_COMPACTION, coveredMessages: -1 }] }),
        /coveredMessages/,
      ],
      [
        'compaction fractional beforeChars',
        rawContext({ compactions: [{ ...SAMPLE_COMPACTION, beforeChars: 1.5 }] }),
        /beforeChars/,
      ],
      ['estimatedTokens negative', rawContext({ estimatedTokens: -1 }), /estimatedTokens/],
      ['estimatedTokens string', rawContext({ estimatedTokens: '2100' }), /estimatedTokens/],
      ['windowTokens zero', rawContext({ windowTokens: 0 }), /windowTokens/],
      ['windowTokens string', rawContext({ windowTokens: '128000' }), /windowTokens/],
      ['keepRecentMessages fractional', rawContext({ keepRecentMessages: 1.5 }), /keepRecentMessages/],
      ['compacting not boolean', rawContext({ compacting: 'no' }), /compacting/],
    ]
    for (const [name, context, pattern] of cases) {
      expect(() => parseSuperbotSnapshot({ ...rawSnapshot(), context }), name).toThrow(pattern)
    }
  })
})

describe('compaction timeline entries', () => {
  it('inserts compaction markers into strict chronological order deterministically', () => {
    const built = buildSuperbotTimeline(
      snapshot({
        messages: [
          { id: 'u1', role: 'user', text: '开始', at: NOW - 4_000 },
          { id: 'a1', role: 'assistant', text: '已完成前几轮。', at: NOW - 3_000 },
          { id: 'u2', role: 'user', text: '继续', at: NOW - 1_000 },
          { id: 'a2', role: 'assistant', text: '好的。', at: NOW + 1_000 },
        ],
        context: contextState({
          compactions: [
            {
              id: 'cmp-b',
              at: NOW - 2_000,
              trigger: 'auto',
              throughMessageId: 'm-2',
              coveredMessages: 2,
              beforeChars: 100,
              afterChars: 50,
            },
            {
              id: 'cmp-tie',
              at: NOW - 3_000,
              trigger: 'manual',
              throughMessageId: 'm-2',
              coveredMessages: 2,
              beforeChars: 100,
              afterChars: 50,
            },
            {
              id: 'cmp-c',
              at: NOW - 2_000,
              trigger: 'manual',
              throughMessageId: 'm-3',
              coveredMessages: 1,
              beforeChars: 100,
              afterChars: 50,
            },
          ],
        }),
      }),
      {},
      {},
    )
    expect(built.map((entry) => entry.key)).toEqual([
      'message:u1',
      'message:a1',
      'compaction:cmp-tie',
      'compaction:cmp-b',
      'compaction:cmp-c',
      'message:u2',
      'message:a2',
    ])
    const compactionIds = built.flatMap((entry) =>
      entry.kind === 'compaction' ? [entry.compaction.id] : [],
    )
    expect(compactionIds).toEqual(['cmp-tie', 'cmp-b', 'cmp-c'])
  })

  it('keeps the legacy message timeline unchanged when no context is reported', () => {
    const legacy = parseSuperbotSnapshot({
      ...rawSnapshot(),
      messages: [{ id: 'm1', role: 'user', text: '你好', at: NOW }],
    })
    const built = buildSuperbotTimeline(legacy, {}, {})
    expect(built.map((entry) => entry.key)).toEqual(['message:m1'])
  })
})

interface HostOptions {
  snapshot?: SuperbotSnapshot
  failCommand?: (request: SuperbotCommand) => string | null
  onCommand?: (request: SuperbotCommand, current: SuperbotSnapshot) => SuperbotSnapshot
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
      const callback = callbacks.get(Number(args?.handler))
      if (callback) listeners.set(String(args?.event ?? ''), callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'superbot_snapshot') return clone(current)
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      const failure = options.failCommand?.(request)
      if (failure) throw new Error(failure)
      current = clone(options.onCommand?.(request, clone(current)) ?? current)
      return clone(current)
    }
    if (command === 'schedule_overview') return { schedules: [], runs: [], stats: null, trend: [] }
    if (command === 'read_image_preview') return 'data:image/png;base64,AAAA'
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
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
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

describe('Superbot context bar and compact control', () => {
  it('shows approximate tokens, real or unknown window, compaction counts and an enabled button', async () => {
    const SUMMARY_TEXT = '内部摘要正文不应直接展示'
    const host = installHost({
      snapshot: snapshot({
        context: contextState({
          summary: {
            text: SUMMARY_TEXT,
            throughMessageId: 'm-6',
            coveredMessages: 6,
            updatedAt: NOW - 2_000,
            trigger: 'auto',
          },
          compactions: [
            {
              id: 'cmp-1',
              at: NOW - 2_000,
              trigger: 'auto',
              throughMessageId: 'm-6',
              coveredMessages: 6,
              beforeChars: 9_000,
              afterChars: 1_200,
            },
          ],
          estimatedTokens: 2_100,
          windowTokens: 128_000,
          uncompactedMessages: 8,
          keepRecentMessages: 4,
        }),
      }),
    })
    renderAt()
    const bar = await screen.findByTestId('superbot-context-bar')
    expect(bar).toHaveAttribute('data-compacting', 'false')
    expect(within(bar).getByTestId('superbot-context-tokens')).toHaveTextContent('约 2100 tokens')
    expect(within(bar).getByTestId('superbot-context-window')).toHaveTextContent(
      '上下文窗口 128000',
    )
    expect(within(bar).getByTestId('superbot-context-window')).toHaveAttribute(
      'data-known',
      'true',
    )
    expect(within(bar).getByTestId('superbot-context-compacted')).toHaveTextContent(
      '已压缩 6 条消息 · 共 1 次',
    )
    expect(bar).not.toHaveTextContent(SUMMARY_TEXT)
    const button = within(bar).getByTestId('superbot-compact')
    expect(button).toBeEnabled()
    expect(button).toHaveTextContent('压缩上下文')
    // Reading the bar never sends a compact, send or approval command; only
    // the existing page visibility signal may be emitted on mount.
    expect(
      host
        .commandCalls()
        .filter((call) => call.type !== 'visible' && call.type !== 'activity'),
    ).toEqual([])

    // Unknown window with a host trigger budget is labelled as unknown plus budget.
    host.setSnapshot(
      snapshot({
        context: contextState({ windowTokens: null, triggerChars: 10_000, uncompactedMessages: 8 }),
      }),
    )
    await act(async () => host.triggerChanged())
    await waitFor(() =>
      expect(screen.getByTestId('superbot-context-window')).toHaveTextContent(
        '上下文窗口未知 · 约 10000 字符触发自动压缩',
      ),
    )
    expect(screen.getByTestId('superbot-context-window')).toHaveAttribute('data-known', 'false')

    // A legacy host context reports no real window and no budget; only unknown copy remains.
    host.setSnapshot(snapshot({ context: emptySuperbotContext() }))
    await act(async () => host.triggerChanged())
    await waitFor(() =>
      expect(screen.getByTestId('superbot-context-window')).toHaveTextContent('上下文窗口未知'),
    )
    expect(screen.getByTestId('superbot-context-tokens')).toHaveTextContent('约 0 tokens')
    expect(screen.getByTestId('superbot-context-compacted')).toHaveTextContent(
      '已压缩 0 条消息 · 共 0 次',
    )
    expect(screen.getByTestId('superbot-compact')).toBeDisabled()
  })

  it('disables compact when disabled, busy, compacting or there are too few uncompressed messages', async () => {
    const host = installHost({ snapshot: snapshot() })
    renderAt()
    await waitFor(() => expect(screen.getByTestId('superbot-compact')).toBeEnabled())

    host.setSnapshot(
      snapshot({ context: contextState({ uncompactedMessages: 4, keepRecentMessages: 4 }) }),
    )
    await act(async () => host.triggerChanged())
    await waitFor(() => expect(screen.getByTestId('superbot-compact')).toBeDisabled())

    host.setSnapshot(
      snapshot({ context: contextState({ uncompactedMessages: 0, keepRecentMessages: 4 }) }),
    )
    await act(async () => host.triggerChanged())
    await waitFor(() => expect(screen.getByTestId('superbot-compact')).toBeDisabled())

    host.setSnapshot(snapshot({ context: contextState({ compacting: true }) }))
    await act(async () => host.triggerChanged())
    await waitFor(() =>
      expect(screen.getByTestId('superbot-compact')).toHaveTextContent('正在压缩…'),
    )
    expect(screen.getByTestId('superbot-compact')).toBeDisabled()
    expect(screen.getByTestId('superbot-context-bar')).toHaveAttribute('data-compacting', 'true')

    host.setSnapshot(snapshot({ busy: true }))
    await act(async () => host.triggerChanged())
    await waitFor(() =>
      expect(screen.getByTestId('superbot-compact')).toHaveTextContent('压缩上下文'),
    )
    expect(screen.getByTestId('superbot-compact')).toBeDisabled()
    expect(screen.getByTestId('superbot-context-bar')).toHaveAttribute('data-compacting', 'false')

    host.setSnapshot(snapshot({ enabled: false }))
    await act(async () => host.triggerChanged())
    await waitFor(() => expect(screen.getByTestId('superbot-disabled')).toBeInTheDocument())
    expect(screen.getByTestId('superbot-compact')).toBeDisabled()

    // Restoring an enabled, idle, non-compacting host with enough messages re-enables it.
    host.setSnapshot(snapshot())
    await act(async () => host.triggerChanged())
    await waitFor(() => expect(screen.getByTestId('superbot-compact')).toBeEnabled())
  })

  it('sends the compact command and reflects the host compacting state', async () => {
    const user = userEvent.setup()
    const compacting = snapshot({ context: contextState({ compacting: true }) })
    const host = installHost({
      snapshot: snapshot(),
      onCommand: (request, current) => (request.type === 'compact' ? compacting : current),
    })
    renderAt()
    const button = await screen.findByTestId('superbot-compact')
    expect(button).toBeEnabled()
    await user.click(button)
    await waitFor(() => expect(host.commandCalls()).toContainEqual({ type: 'compact' }))
    await waitFor(() => expect(screen.getByTestId('superbot-compact')).toBeDisabled())
    expect(screen.getByTestId('superbot-compact')).toHaveTextContent('正在压缩…')
    expect(screen.getByTestId('superbot-context-bar')).toHaveAttribute('data-compacting', 'true')
    expect(host.commandCalls().filter((call) => call.type === 'compact')).toHaveLength(1)
    expect(host.commandCalls().some((call) => call.type === 'send')).toBe(false)
  })

  it('shows the safe host rejection without leaking summary text and keeps the button usable', async () => {
    const user = userEvent.setup()
    const SUMMARY_TEXT = '摘要正文不应出现在错误区'
    const host = installHost({
      snapshot: snapshot({
        context: contextState({
          summary: {
            text: SUMMARY_TEXT,
            throughMessageId: 'm-6',
            coveredMessages: 6,
            updatedAt: NOW - 2_000,
            trigger: 'auto',
          },
        }),
      }),
      failCommand: (request) =>
        request.type === 'compact' ? 'superbot: 当前正忙，无法压缩上下文' : null,
    })
    renderAt()
    const button = await screen.findByTestId('superbot-compact')
    await user.click(button)
    const alert = await screen.findByTestId('superbot-action-error')
    expect(alert).toHaveTextContent('操作失败：superbot: 当前正忙，无法压缩上下文')
    expect(alert).not.toHaveTextContent(SUMMARY_TEXT)
    expect(host.commandCalls()).toContainEqual({ type: 'compact' })
    await waitFor(() => expect(screen.getByTestId('superbot-compact')).toBeEnabled())
  })
})

describe('compaction timeline markers in the page', () => {
  it('renders auto and manual separator rows in order without bubbles, cards or avatars', async () => {
    installHost({
      snapshot: snapshot({
        messages: [
          { id: 'u1', role: 'user', text: '开始', at: NOW - 4_000 },
          { id: 'a1', role: 'assistant', text: '前几轮已完成。', at: NOW - 3_000 },
          { id: 'u2', role: 'user', text: '继续', at: NOW - 1_000 },
        ],
        context: contextState({
          summary: {
            text: '摘要',
            throughMessageId: 'a1',
            coveredMessages: 9,
            updatedAt: NOW - 1_500,
            trigger: 'manual',
          },
          compactions: [
            {
              id: 'cmp-auto',
              at: NOW - 2_500,
              trigger: 'auto',
              throughMessageId: 'a1',
              coveredMessages: 5,
              beforeChars: 9_000,
              afterChars: 1_000,
            },
            {
              id: 'cmp-manual',
              at: NOW - 1_500,
              trigger: 'manual',
              throughMessageId: 'a1',
              coveredMessages: 4,
              beforeChars: 8_000,
              afterChars: 900,
            },
          ],
        }),
      }),
    })
    renderAt()
    await screen.findByTestId('superbot-message-a1')
    const markers = screen.getAllByTestId('superbot-compaction-marker')
    expect(markers).toHaveLength(2)
    expect(markers[0]).toHaveAttribute('data-trigger', 'auto')
    expect(markers[0]).toHaveAttribute('data-compaction-id', 'cmp-auto')
    expect(markers[0]).toHaveTextContent('上下文已自动压缩 · 覆盖 5 条消息')
    expect(markers[1]).toHaveAttribute('data-trigger', 'manual')
    expect(markers[1]).toHaveAttribute('data-compaction-id', 'cmp-manual')
    expect(markers[1]).toHaveTextContent('上下文已手动压缩 · 覆盖 4 条消息')
    for (const marker of markers) {
      expect(marker.classList.contains('sb-compaction-marker')).toBe(true)
      expect(marker.classList.contains('sb-message')).toBe(false)
      expect(marker).toHaveAttribute('data-role', 'compaction')
      expect(marker.querySelector('.sb-bubble')).toBeNull()
      expect(marker.querySelector('.sb-bubble-wrap')).toBeNull()
      expect(marker.querySelector('article')).toBeNull()
      expect(marker.querySelector('img')).toBeNull()
      expect(marker.querySelector('time')?.getAttribute('datetime')).toBe(
        new Date(marker === markers[0] ? NOW - 2_500 : NOW - 1_500).toISOString(),
      )
    }
    const rows = Array.from(screen.getByTestId('superbot-messages').children) as HTMLElement[]
    expect(rows.map((row) => row.dataset.timelineKey)).toEqual([
      'message:u1',
      'message:a1',
      'compaction:cmp-auto',
      'compaction:cmp-manual',
      'message:u2',
    ])
    expect(
      markers[0].compareDocumentPosition(screen.getByTestId('superbot-message-u2')) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
    expect(
      markers[1].compareDocumentPosition(screen.getByTestId('superbot-message-a1')) &
        Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy()
  })
})
