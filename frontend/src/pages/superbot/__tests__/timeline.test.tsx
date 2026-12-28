import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter, useNavigate } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  parseSuperbotSnapshot,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../client'
import { PREF_SUPERBOT_TASK_DEBUG } from '../../../preferences/flags'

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

interface HostOptions {
  snapshot?: SuperbotSnapshot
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
    calls,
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

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function timelineRows(): HTMLElement[] {
  const ol = screen.getByTestId('superbot-messages')
  return Array.from(ol.children) as HTMLElement[]
}

function timelineKeys(): string[] {
  return timelineRows().map((node) => node.dataset.timelineKey ?? 'missing-key')
}

function rowByKey(key: string): HTMLElement {
  const row = timelineRows().find((node) => node.dataset.timelineKey === key)
  if (!row) throw new Error(`timeline row ${key} not found in ${timelineKeys().join(', ')}`)
  return row
}

function timelineDomState(): { keys: string[]; rows: string[] } {
  const rows = timelineRows().map((element) => {
    const text = (element.textContent ?? '').replace(/\s+/g, ' ').trim()
    const testIds = Array.from(element.querySelectorAll('[data-testid]'))
      .map((child) => child.getAttribute('data-testid'))
      .join(',')
    return [
      element.dataset.timelineKey ?? 'missing-key',
      element.getAttribute('data-role') ?? '',
      testIds,
      text,
      Array.from(element.querySelectorAll('[data-selected-index]'))
        .map((card) => card.getAttribute('data-selected-index'))
        .join(','),
      Array.from(element.querySelectorAll('[data-selected]'))
        .map((card) => card.getAttribute('data-selected'))
        .join(','),
      Array.from(element.querySelectorAll('[data-resolved]'))
        .map((card) => card.getAttribute('data-resolved'))
        .join(','),
    ].join('|')
  })
  return { keys: timelineKeys(), rows }
}

function RouteHarness() {
  const navigate = useNavigate()
  return (
    <>
      <button data-testid="route-away" onClick={() => navigate('/agents')}>
        离开
      </button>
      <button data-testid="route-back" onClick={() => navigate('/superbot')}>
        返回
      </button>
      <AppRoutes />
    </>
  )
}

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

describe('strict chronological timeline', () => {
  it('keeps unresolved cards at the original assistant reply and puts a later reply below them', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    installHost({
      snapshot: snapshot({
        messages: [
          { id: 'u1', role: 'user', text: '帮我创建 Bot', at: NOW - 3000 },
          { id: 'a1', role: 'assistant', text: '需要你确认创建只读 Bot。', at: NOW - 2900 },
          { id: 'u2', role: 'user', text: '先只读就好，另外也查一下价格', at: NOW },
          { id: 'a2', role: 'assistant', text: '收到补充；确认卡仍等你处理。', at: NOW + 200 },
        ],
        tasks: [
          {
            id: 't-await',
            kind: 'action',
            title: '动作 create_bot',
            status: 'awaiting_approval',
            detail: '等待用户确认',
            anchorMessageId: 'a1',
            createdAt: NOW - 2900,
          },
          {
            id: 't-done',
            kind: 'action',
            title: '动作 list_models',
            status: 'completed',
            detail: '已读取模型列表',
            anchorMessageId: 'a1',
            createdAt: NOW - 2900,
          },
          {
            id: 't-later',
            kind: 'browser',
            title: '查价格',
            status: 'running',
            detail: '读取报价页面',
            anchorMessageId: 'a2',
            createdAt: NOW + 200,
          },
        ],
        approvals: [
          {
            id: 'ap-live',
            title: '确认动作：create_bot',
            preview: '创建只读 Bot',
            expiresAt: NOW + 300_000,
            anchorMessageId: 'a1',
            createdAt: NOW - 2900,
          },
        ],
        pending: [
          {
            id: 'p-live',
            title: '选择范围',
            background: '只读或可写',
            options: ['只读', '可写'],
            next: '按所选创建',
            at: NOW - 2900,
            anchorMessageId: 'a1',
          },
        ],
      }),
    })
    renderAt()
    const a1Row = await screen.findByTestId('superbot-message-a1')
    const u2Row = screen.getByTestId('superbot-message-u2')
    const a2Row = screen.getByTestId('superbot-message-a2')

    // The awaiting-approval twin yields to the in-bubble card; the completed
    // task stays inline right after its anchored reply, before later messages.
    expect(screen.getByTestId('superbot-approval-ap-live').closest('.sb-message')).toBe(a1Row)
    expect(screen.getByTestId('superbot-pending-p-live').closest('.sb-message')).toBe(a1Row)
    expect(screen.queryByTestId('superbot-task-t-await')).toBeNull()
    expect(screen.getByTestId('superbot-task-t-done')).toBeInTheDocument()
    expect(timelineKeys()).toEqual([
      'message:u1',
      'message:a1',
      'tasks:t-done',
      'message:u2',
      'message:a2',
      'tasks:t-later',
    ])

    // The new user reply is below the approval/pending cards, and the newer
    // assistant reply does not move those unresolved cards.
    const ordered = timelineKeys()
    expect(ordered.indexOf('message:u2')).toBeGreaterThan(ordered.indexOf('message:a1'))
    expect(ordered.indexOf('message:a2')).toBeGreaterThan(ordered.indexOf('message:u2'))
    expect(a1Row.contains(screen.getByTestId('superbot-approval-ap-live'))).toBe(true)
    expect(a2Row.contains(screen.getByTestId('superbot-approval-ap-live'))).toBe(false)
    expect(
      screen.getByTestId('superbot-task-t-done').compareDocumentPosition(u2Row) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
  })

  it('keeps host message array order when a later persisted timestamp is stale (Flow B regression)', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    installHost({
      snapshot: snapshot({
        messages: [
          { id: 'u1', role: 'user', text: '帮我登录后继续', at: NOW },
          { id: 'a-handoff', role: 'assistant', text: '这个页面需要你登录', at: NOW },
          {
            id: 'a-ack',
            role: 'assistant',
            text: '已收到凭证保存成功，正在重新派发浏览器任务',
            at: NOW + 190_000,
          },
          { id: 'a-complete', role: 'assistant', text: '已完成原浏览器任务', at: NOW },
        ],
        tasks: [
          {
            id: 't-6',
            kind: 'browser',
            title: '重新登录继续任务',
            status: 'completed',
            detail: '已使用已保存凭证登录并继续完成原任务',
            anchorMessageId: 'a-ack',
            createdAt: NOW + 190_000,
          },
        ],
      }),
    })
    renderAt()
    await screen.findByTestId('superbot-message-a-complete')
    // The stale completion timestamp (NOW) must not move the later array item
    // above the earlier ack message (NOW + 190s); its anchored task stays under
    // the ack and before the completion report.
    expect(timelineKeys()).toEqual([
      'message:u1',
      'message:a-handoff',
      'message:a-ack',
      'tasks:t-6',
      'message:a-complete',
    ])
  })

  it('interleaves anchorless synthetic cards, host echoes and tasks by real host time', async () => {
    window.localStorage.setItem(PREF_SUPERBOT_TASK_DEBUG, '1')
    installHost({
      snapshot: snapshot({
        messages: [
          { id: 'u1', role: 'user', text: '发送通知', at: NOW - 4000 },
          { id: 'a1', role: 'assistant', text: '请确认发送。', at: NOW - 3900 },
          { id: 'u2', role: 'user', text: '可以发，另外记录一下。', at: NOW + 1000 },
        ],
        tasks: [
          {
            id: 't-anchorless',
            kind: 'browser',
            title: '查历史记录',
            status: 'completed',
            detail: '已读取',
            anchorMessageId: null,
            createdAt: NOW - 1000,
          },
        ],
        approvalHistory: [
          {
            id: 'ap-host',
            taskId: 'task-host',
            anchorMessageId: 'a1',
            title: '确认动作：send_channel',
            preview: '向值班群发送',
            decision: 'approved',
            decidedAt: NOW - 500,
          },
        ],
        pendingHistory: [
          {
            id: 'p-synthetic',
            title: '选择发布窗口',
            background: '今晚或明早',
            options: ['今晚', '明早'],
            next: '按窗口继续',
            selectedIndex: 1,
            selectedText: '明早',
            anchorMessageId: null,
            at: NOW - 1500,
          },
        ],
        pending: [
          {
            id: 'p-live-synthetic',
            title: '选择颜色',
            background: '蓝或绿',
            options: ['蓝', '绿'],
            next: '按颜色继续',
            at: NOW - 200,
            anchorMessageId: null,
          },
        ],
      }),
    })
    renderAt()
    const a1Row = await screen.findByTestId('superbot-message-a1')
    expect(within(a1Row).getByTestId('superbot-approval-ap-host')).toHaveAttribute(
      'data-selected',
      'approve',
    )
    expect(timelineKeys()).toEqual([
      'message:u1',
      'message:a1',
      'synthetic:p:p-synthetic',
      'tasks:t-anchorless',
      'echo:approval:ap-host',
      'synthetic:p:p-live-synthetic',
      'message:u2',
    ])
    // The resolved selection card stays at its original assistant anchor; its
    // real echo sits after the earlier task and before the later user reply.
    const echoRow = rowByKey('echo:approval:ap-host')
    expect(echoRow).toHaveAttribute('data-source', 'host')
    expect(echoRow).toHaveTextContent('批准执行')
    expect(echoRow.compareDocumentPosition(a1Row) & Node.DOCUMENT_POSITION_PRECEDING).toBeTruthy()
    expect(
      echoRow.compareDocumentPosition(screen.getByTestId('superbot-message-u2')) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy()
    const selectedSynthetic = rowByKey('synthetic:p:p-synthetic')
    expect(within(selectedSynthetic).getByTestId('superbot-pending-p-synthetic')).toHaveAttribute(
      'data-selected-index',
      '1',
    )
    const liveSynthetic = rowByKey('synthetic:p:p-live-synthetic')
    expect(within(liveSynthetic).getByTestId('superbot-pending-p-live-synthetic')).toHaveAttribute(
      'data-selected-index',
      'none',
    )
  })

  it('places host compaction markers between messages at their recorded time', async () => {
    installHost({
      snapshot: snapshot({
        messages: [
          { id: 'u1', role: 'user', text: '开始', at: NOW - 4000 },
          { id: 'a1', role: 'assistant', text: '前几轮已完成。', at: NOW - 3000 },
          { id: 'u2', role: 'user', text: '继续', at: NOW - 1000 },
        ],
        context: {
          ...emptySuperbotContext(),
          summary: {
            text: '摘要',
            throughMessageId: 'a1',
            coveredMessages: 9,
            updatedAt: NOW - 1500,
            trigger: 'manual',
          },
          compactions: [
            {
              id: 'cmp-auto',
              at: NOW - 2500,
              trigger: 'auto',
              throughMessageId: 'a1',
              coveredMessages: 5,
              beforeChars: 9000,
              afterChars: 1000,
            },
            {
              id: 'cmp-manual',
              at: NOW - 1500,
              trigger: 'manual',
              throughMessageId: 'a1',
              coveredMessages: 4,
              beforeChars: 8000,
              afterChars: 900,
            },
          ],
          totalMessages: 3,
          uncompactedMessages: 3,
          contextChars: 200,
          estimatedTokens: 100,
          triggerChars: 10000,
          keepRecentMessages: 4,
          windowTokens: null,
          compacting: false,
        },
      }),
    })
    renderAt()
    await screen.findByTestId('superbot-message-a1')
    expect(timelineKeys()).toEqual([
      'message:u1',
      'message:a1',
      'compaction:cmp-auto',
      'compaction:cmp-manual',
      'message:u2',
    ])
    const autoRow = rowByKey('compaction:cmp-auto')
    expect(autoRow).toHaveAttribute('data-testid', 'superbot-compaction-marker')
    expect(autoRow).toHaveAttribute('data-trigger', 'auto')
    expect(autoRow).toHaveTextContent('上下文已自动压缩 · 覆盖 5 条消息')
    expect(autoRow.classList.contains('sb-message')).toBe(false)
    expect(autoRow.querySelector('.sb-bubble')).toBeNull()
    expect(autoRow.querySelector('article')).toBeNull()
    const manualRow = rowByKey('compaction:cmp-manual')
    expect(manualRow).toHaveAttribute('data-trigger', 'manual')
    expect(manualRow).toHaveTextContent('上下文已手动压缩 · 覆盖 4 条消息')
    expect(
      screen.getByTestId('superbot-message-u2').compareDocumentPosition(autoRow) &
        Node.DOCUMENT_POSITION_PRECEDING,
    ).toBeTruthy()
  })
})

describe('non-blocking generic cards and free-text replies', () => {
  it('never blocks the composer, never auto-closes by text, and leaves approval authority UI-only', async () => {
    const base = snapshot({
      messages: [
        { id: 'u1', role: 'user', text: '帮我定供应商', at: NOW - 2000 },
        { id: 'a1', role: 'assistant', text: '请选择或直接告诉我你的想法。', at: NOW - 1900 },
      ],
      tasks: [
        {
          id: 't-await',
          kind: 'action',
          title: '动作 send_channel',
          status: 'awaiting_approval',
          detail: '等待用户确认',
          anchorMessageId: 'a1',
          createdAt: NOW - 1900,
        },
      ],
      approvals: [
        {
          id: 'ap-1',
          title: '确认动作：send_channel',
          preview: '向值班群发送',
          expiresAt: Date.now() + 300_000,
          anchorMessageId: 'a1',
          createdAt: NOW - 1900,
        },
      ],
      pending: [
        {
          id: 'p-1',
          title: '选择供应商',
          background: '两家报价差异 12%',
          options: ['选 A', '选 B'],
          next: '按所选继续',
          at: NOW - 1900,
          anchorMessageId: 'a1',
        },
      ],
    })
    const host = installHost({ snapshot: base })
    const user = userEvent.setup()
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')
    await screen.findByTestId('superbot-pending-p-1')
    await screen.findByTestId('superbot-approval-ap-1')
    expect(composer).not.toBeDisabled()
    expect(screen.getByTestId('superbot-send')).toBeDisabled()

    // Any arbitrary text is a normal message: the cards neither block sending
    // nor get resolved by keyword/option matching on the frontend.
    await user.type(composer, '我更倾向第二家，预算五万内')
    expect(screen.getByTestId('superbot-send')).not.toBeDisabled()
    await user.keyboard('{Enter}')
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'send',
        text: '我更倾向第二家，预算五万内',
        attachments: [],
      }),
    )
    expect(host.commandCalls().some((call) => call.type === 'choose_pending')).toBe(false)
    expect(host.commandCalls().some((call) => call.type === 'decide')).toBe(false)
    expect(screen.getByTestId('superbot-pending-p-1')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-approval-ap-1')).toBeInTheDocument()

    // Even an exact option label is only a normal message until host state
    // changes; no heuristic closes the card.
    await user.type(composer, '选 A')
    await user.keyboard('{Enter}')
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'send', text: '选 A', attachments: [] }),
    )
    expect(host.commandCalls().some((call) => call.type === 'choose_pending')).toBe(false)
    expect(screen.getByTestId('superbot-pending-p-1')).toBeInTheDocument()

    // Typed text can never authorize an approval; decide stays UI-only.
    await user.type(composer, '批准执行')
    await user.keyboard('{Enter}')
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'send', text: '批准执行', attachments: [] }),
    )
    expect(host.commandCalls().some((call) => call.type === 'decide')).toBe(false)
    expect(screen.getByTestId('superbot-approval-ap-1')).toHaveAttribute('data-selected', 'none')
    expect(screen.getByTestId('superbot-approve-ap-1')).toBeEnabled()

    // The host/model later clears the pending item generically after the
    // free-text reply: the card disappears while real messages remain.
    const cleared = snapshot({
      ...base,
      messages: [
        ...base.messages,
        { id: 'u2', role: 'user', text: '我更倾向第二家，预算五万内', at: NOW + 500 },
        { id: 'a2', role: 'assistant', text: '已按你的文字决定继续。', at: NOW + 700 },
      ],
      tasks: [],
      pending: [],
    })
    host.setSnapshot(cleared)
    await act(async () => host.triggerChanged())
    await waitFor(() => expect(screen.queryByTestId('superbot-pending-p-1')).toBeNull())
    expect(screen.getByTestId('superbot-message-u2')).toHaveTextContent('我更倾向第二家')
    expect(screen.getByTestId('superbot-message-a2')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-approval-ap-1')).toBeInTheDocument()

    // The trusted UI button is still the only approval path.
    await user.click(screen.getByTestId('superbot-approve-ap-1'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({ type: 'decide', id: 'ap-1', approve: true }),
    )
  })

  it('renders a pending card with optional/missing options as a generic card', async () => {
    const generic = {
      ...snapshot(),
      messages: [{ id: 'a1', role: 'assistant', text: '需要你决定。', at: NOW - 1000 }],
      pending: [
        {
          id: 'p-no-options',
          title: '确认部署窗口',
          background: '今晚或明早',
          next: '请直接回复你的选择',
          at: NOW - 1000,
          anchorMessageId: 'a1',
        },
      ],
    } as unknown as SuperbotSnapshot
    const parsed = parseSuperbotSnapshot(clone(generic))
    expect(parsed.pending[0].options).toEqual([])
    installHost({ snapshot: generic })
    renderAt()
    const card = await screen.findByTestId('superbot-pending-p-no-options')
    expect(card).toHaveTextContent('确认部署窗口')
    expect(within(card).queryAllByRole('button')).toHaveLength(0)
    expect(screen.getByText('也可以不选', { exact: false })).toBeInTheDocument()
    expect(screen.getByTestId('superbot-composer')).not.toBeDisabled()
  })

  it('parses timeline anchors/timestamps strictly and keeps legacy snapshots valid', () => {
    const legacy = {
      ...snapshot(),
      approvals: [
        { id: 'ap-legacy', title: '确认', preview: '预览', expiresAt: NOW },
      ],
      tasks: [
        { id: 't-legacy', kind: 'browser', title: '旧任务', status: 'completed', detail: '完成' },
      ],
      pending: [
        { id: 'p-legacy', title: '旧待决策', background: '背景', options: ['A'], next: 'N', at: NOW, anchorMessageId: null },
      ],
    }
    const parsedLegacy = parseSuperbotSnapshot(legacy)
    expect(parsedLegacy.approvals[0].anchorMessageId).toBeUndefined()
    expect(parsedLegacy.approvals[0].createdAt).toBeUndefined()
    expect(parsedLegacy.tasks[0].anchorMessageId).toBeUndefined()
    expect(parsedLegacy.tasks[0].createdAt).toBeUndefined()

    const current = parseSuperbotSnapshot({
      ...legacy,
      approvals: [
        {
          id: 'ap-new',
          title: '确认',
          preview: '预览',
          expiresAt: NOW + 1,
          anchorMessageId: null,
          createdAt: NOW,
        },
      ],
      tasks: [
        {
          id: 't-new',
          kind: 'action',
          title: '新任务',
          status: 'running',
          detail: '',
          anchorMessageId: 'a1',
          createdAt: NOW,
        },
      ],
    })
    expect(current.approvals[0].anchorMessageId).toBeNull()
    expect(current.approvals[0].createdAt).toBe(NOW)
    expect(current.tasks[0].anchorMessageId).toBe('a1')
    expect(current.tasks[0].createdAt).toBe(NOW)

    expect(() =>
      parseSuperbotSnapshot({
        ...legacy,
        approvals: [{ id: 'ap-bad', title: 'x', preview: 'y', expiresAt: NOW, anchorMessageId: 7 }],
      }),
    ).toThrow(/anchorMessageId/)
    expect(() =>
      parseSuperbotSnapshot({
        ...legacy,
        tasks: [
          { id: 't-bad', kind: 'browser', title: 'x', status: 'running', detail: '', createdAt: -1 },
        ],
      }),
    ).toThrow(/createdAt/)
  })
})

describe('exact refresh, re-entry and restart restoration', () => {
  function richSnapshot(): SuperbotSnapshot {
    return snapshot({
      messages: [
        { id: 'm1', role: 'user', text: '帮我安排周会', at: NOW - 6000 },
        { id: 'm2', role: 'assistant', text: '已创建提醒并需要你确认。', at: NOW - 5900 },
        { id: 'm-choice', role: 'user', text: '选 B', at: NOW - 3000 },
        { id: 'm3', role: 'assistant', text: '已按所选继续。', at: NOW - 2000 },
        { id: 'm4', role: 'system', text: 'superbot: 通知已记录', at: NOW - 1000 },
        { id: 'm5', role: 'user', text: '再查一下历史', at: NOW - 500 },
      ],
      tasks: [
        {
          id: 't-sched',
          kind: 'action',
          title: '动作 create_schedule',
          status: 'completed',
          detail: '已创建周会提醒',
          anchorMessageId: 'm2',
          createdAt: NOW - 5900,
          attachments: [
            {
              kind: 'schedule',
              scheduleId: 'sc-1',
              name: '周会',
              cron: '0 9 * * 1',
              nextRunAt: '2026-12-28T01:00:00Z',
              detail: 'Asia/Shanghai',
              recurrence: '每周一',
            },
            {
              kind: 'html',
              name: '周会纪要',
              path: '/tmp/synthetic/meeting.html',
              relative: 'meeting.html',
              ext: 'html',
              typeLabel: 'HTML',
              bytes: 2048,
            },
            {
              kind: 'image',
              name: '周会截图',
              path: '/tmp/synthetic/meeting.png',
              relative: 'meeting.png',
              ext: 'png',
              typeLabel: 'PNG',
              bytes: 4096,
            },
            {
              kind: 'file',
              name: '议程',
              path: '/tmp/synthetic/agenda.pdf',
              relative: 'agenda.pdf',
              ext: 'pdf',
              typeLabel: 'PDF',
              bytes: 1024,
            },
          ],
        },
        {
          id: 't-cred',
          kind: 'browser',
          title: '登录账号',
          status: 'handoff',
          detail: '等待接管',
          anchorMessageId: 'm3',
          createdAt: NOW - 2000,
          attachments: [
            {
              kind: 'credential_request',
              requestId: 'cred-t-cred',
              site: 'https://accounts.example.test',
              displaySite: 'accounts.example.test',
              fields: [
                { key: 'email', type: 'email', label: '邮箱', required: true, secret: false },
                { key: 'password', type: 'password', label: '密码', required: true, secret: true },
              ],
              createdAt: NOW - 2000,
              resolvedAt: NOW - 1000,
              savedAt: NOW - 1000,
              savedFields: ['email', 'password'],
            },
          ],
        },
      ],
      approvalHistory: [
        {
          id: 'ap-old',
          taskId: 't-sched',
          anchorMessageId: 'm2',
          title: '确认动作：create_schedule',
          preview: '创建周会提醒',
          decision: 'approved',
          decidedAt: NOW - 4000,
        },
        {
          id: 'ap-expired',
          taskId: 't-old',
          anchorMessageId: 'm2',
          title: '确认动作：旧动作',
          preview: '已过期',
          decision: 'expired',
          decidedAt: NOW - 4500,
        },
      ],
      pendingHistory: [
        {
          id: 'p-past',
          title: '选择周会时间',
          background: '上午或下午',
          options: ['上午', '下午'],
          next: '按所选创建',
          selectedIndex: 1,
          selectedText: '选 B',
          anchorMessageId: 'm2',
          at: NOW - 3000,
        },
      ],
    })
  }

  it('restores the exact timeline order, selected cards, echoes and attachments after remount, re-entry and reload', async () => {
    const host = installHost({ snapshot: richSnapshot() })
    const first = renderAt()
    await screen.findByTestId('superbot-task-attachments-t-sched')
    await screen.findByTestId('superbot-attachment-schedule-sc-1')
    await screen.findByTestId('superbot-attachment-credential-t-cred-0')
    await waitFor(() =>
      expect(screen.getByTestId('superbot-attachment-thumb-t-sched-2')).toHaveAttribute(
        'data-loaded',
        'true',
      ),
    )
    expect(timelineKeys()).toEqual([
      'message:m1',
      'message:m2',
      'tasks:t-sched',
      'echo:approval:ap-old',
      'message:m-choice',
      'message:m3',
      'tasks:t-cred',
      'message:m4',
      'message:m5',
    ])
    const m2Row = rowByKey('message:m2')
    expect(within(m2Row).getByTestId('superbot-approval-ap-old')).toHaveAttribute(
      'data-selected',
      'approve',
    )
    expect(within(m2Row).getByTestId('superbot-approval-ap-expired')).toHaveAttribute(
      'data-expired',
      'true',
    )
    expect(within(m2Row).getByTestId('superbot-pending-p-past')).toHaveAttribute(
      'data-selected-index',
      '1',
    )
    expect(rowByKey('echo:approval:ap-old')).toHaveAttribute('data-source', 'host')
    expect(rowByKey('echo:approval:ap-old')).toHaveTextContent('批准执行')
    expect(screen.getByTestId('superbot-attachment-credential-t-cred-0')).toHaveAttribute(
      'data-resolved',
      'true',
    )
    expect(screen.getByTestId('superbot-attachment-html-t-sched-1')).toHaveTextContent('周会纪要')
    expect(screen.getByTestId('superbot-attachment-thumb-t-sched-2')).toBeInTheDocument()
    const before = timelineDomState()

    // Reload: unmount and mount the route again against the same host snapshot.
    first.unmount()
    renderAt()
    await screen.findByTestId('superbot-task-attachments-t-sched')
    await screen.findByTestId('superbot-attachment-credential-t-cred-0')
    await waitFor(() =>
      expect(screen.getByTestId('superbot-attachment-thumb-t-sched-2')).toHaveAttribute(
        'data-loaded',
        'true',
      ),
    )
    expect(timelineDomState()).toEqual(before)

    // Re-enter: leave the route and come back through real router navigation.
    cleanup()
    render(
      <MemoryRouter initialEntries={['/superbot']}>
        <RouteHarness />
      </MemoryRouter>,
    )
    await screen.findByTestId('superbot-task-attachments-t-sched')
    await waitFor(() =>
      expect(screen.getByTestId('superbot-attachment-thumb-t-sched-2')).toHaveAttribute(
        'data-loaded',
        'true',
      ),
    )
    expect(timelineDomState()).toEqual(before)
    fireEvent.click(screen.getByTestId('route-away'))
    await screen.findByTestId('agents-page')
    expect(screen.queryByTestId('superbot-page')).toBeNull()
    fireEvent.click(screen.getByTestId('route-back'))
    await screen.findByTestId('superbot-page')
    await screen.findByTestId('superbot-task-attachments-t-sched')
    await screen.findByTestId('superbot-attachment-credential-t-cred-0')
    await waitFor(() =>
      expect(screen.getByTestId('superbot-attachment-thumb-t-sched-2')).toHaveAttribute(
        'data-loaded',
        'true',
      ),
    )
    expect(timelineDomState()).toEqual(before)

    // No duplicate echoes or reordering occurred across the three mounts.
    expect(screen.getAllByTestId('superbot-choice-echo-ap-old')).toHaveLength(1)
    expect(screen.getAllByTestId('superbot-message-m-choice')).toHaveLength(1)
    expect(host.commandCalls().filter((call) => call.type === 'decide')).toEqual([])
  })
})
