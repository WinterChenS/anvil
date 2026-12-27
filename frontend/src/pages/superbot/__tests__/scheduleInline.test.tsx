import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter, useLocation } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { emptySuperbotContext, type SuperbotCommand, type SuperbotSnapshot } from '../client'
import type { ScheduleDraft, ScheduleRecord, ScheduleView } from '../../schedules/client'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function scheduleRecord(overrides: Partial<ScheduleRecord> = {}): ScheduleRecord {
  return {
    id: 'sc-1',
    name: '每日站会提醒',
    cron: '0 9 * * 1-5',
    timeZone: 'Asia/Shanghai',
    utcOffsetMinutes: 480,
    agentId: 'agent-9',
    agentName: 'Anvil',
    runtimeId: 'pi',
    model: 'auto/deepseek-v4.1-flash',
    prompt: '汇总今天的站会要点',
    permission: 'high',
    outputTarget: 'im',
    channelId: 'ding-channel',
    channelPeerKey: 'peer-42',
    notifyChannelId: 'notify-ch',
    notifyChannelPeerKey: 'notify-peer',
    enabled: true,
    lastRunAt: '2026-01-05T01:00:00Z',
    lastStatus: 'success',
    lastDurationMs: 1200,
    nextRunAt: '2026-01-06T01:00:00Z',
    consecutiveFailures: 0,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
    ...overrides,
  }
}

function scheduleView(schedules: ScheduleRecord[]): ScheduleView {
  return {
    schedules,
    runs: [],
    stats: {
      total: schedules.length,
      enabled: schedules.filter((row) => row.enabled).length,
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

function scheduleTask(
  taskId: string,
  attachments: Array<{
    scheduleId: string
    name: string
    cron?: string
    nextRunAt?: string
    detail?: string
  }>,
): SuperbotSnapshot['tasks'][number] {
  return {
    id: taskId,
    kind: 'action',
    title: '动作 create_schedule',
    status: 'completed',
    detail: '已创建定时任务',
    attachments: attachments.map((attachment) => ({ kind: 'schedule' as const, ...attachment })),
  }
}

function snapshotWith(tasks: SuperbotSnapshot['tasks']): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    proactiveAutoReply: false,
    idleMinutes: 60,
    busy: false,
    messages: [],
    tasks,
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    goals: [],
    context: emptySuperbotContext(),
    capabilities: { version: 1, actions: [], capabilities: [] },
  }
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  schedules?: ScheduleView
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? snapshotWith([]))
  let scheduleState = clone(options.schedules ?? scheduleView([]))
  let overviewFailure: string | null = null
  let overviewGate: Promise<void> | null = null
  let saveFailure: string | null = null
  let saveGate: Promise<void> | null = null
  let toggleFailure: string | null = null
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
      const request = args?.request as SuperbotCommand
      if (request?.type === 'configure') {
        current = {
          ...current,
          enabled: request.enabled ?? current.enabled,
          proactive: request.proactive ?? current.proactive,
          proactiveAutoReply: request.proactiveAutoReply ?? current.proactiveAutoReply,
          idleMinutes: request.idleMinutes ?? current.idleMinutes,
        }
      }
      return clone(current)
    }
    if (command === 'schedule_overview') {
      if (overviewGate) await overviewGate
      if (overviewFailure) throw overviewFailure
      return clone(scheduleState)
    }
    if (command === 'schedule_save') {
      if (saveGate) await saveGate
      if (saveFailure) throw saveFailure
      const draft = args?.draft as ScheduleDraft
      const existing = scheduleState.schedules.find((row) => row.id === draft.id)
      const saved: ScheduleRecord = {
        ...(existing ?? scheduleRecord({ id: draft.id ?? 'sc-new' })),
        name: draft.name,
        cron: draft.cron,
        timeZone: draft.timeZone,
        utcOffsetMinutes: draft.utcOffsetMinutes,
        agentId: draft.agentId,
        prompt: draft.prompt,
        permission: draft.permission,
        outputTarget: draft.outputTarget,
        channelId: draft.channelId,
        channelPeerKey: draft.channelPeerKey,
        notifyChannelId: draft.notifyChannelId,
        notifyChannelPeerKey: draft.notifyChannelPeerKey,
        enabled: draft.enabled,
        nextRunAt: draft.enabled ? existing?.nextRunAt || '2026-01-07T01:00:00Z' : '',
        updatedAt: '2026-01-06T02:00:00Z',
      }
      scheduleState = {
        ...scheduleState,
        schedules: scheduleState.schedules.some((row) => row.id === saved.id)
          ? scheduleState.schedules.map((row) => (row.id === saved.id ? saved : row))
          : [...scheduleState.schedules, saved],
      }
      return clone(saved)
    }
    if (command === 'schedule_toggle') {
      if (toggleFailure) throw toggleFailure
      const id = String(args?.id ?? '')
      const enabled = Boolean(args?.enabled)
      const existing = scheduleState.schedules.find((row) => row.id === id)
      if (!existing) throw `schedule ${id} does not exist`
      const saved: ScheduleRecord = {
        ...existing,
        enabled,
        nextRunAt: enabled ? existing.nextRunAt || '2026-01-07T01:00:00Z' : '',
        updatedAt: '2026-01-06T02:00:00Z',
      }
      scheduleState = {
        ...scheduleState,
        schedules: scheduleState.schedules.map((row) => (row.id === id ? saved : row)),
      }
      return clone(saved)
    }
    if (command === 'schedule_calendar') {
      return { month: String(args?.month ?? ''), day: String(args?.day ?? ''), days: [], runs: [] }
    }
    if (command === 'catalog_snapshot') {
      return {
        runtimes: [],
        models: [],
        agents: [],
        skills: [],
        tools: [],
        mcp: [],
        syncs: [],
        adapterFailures: [],
        scannedAt: null,
      }
    }
    if (command === 'get_preferences') return { resolved: 'light', language: 'zh-CN' }
    if (command === 'session_list') return { sessions: [], total: 0 }
    if (command === 'session_projects') return []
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
    commands: (name: string) => calls.filter((call) => call.command === name),
    argsOf: (name: string) => calls.find((call) => call.command === name)?.args,
    lastArgsOf: (name: string) => [...calls].reverse().find((call) => call.command === name)?.args,
    setSnapshot: (next: SuperbotSnapshot) => {
      current = clone(next)
    },
    triggerEvent: (event: string, payload: unknown = {}) => {
      const listener = listeners.get(event)
      if (!listener) throw new Error(`${event} listener is not registered`)
      listener({ event, id: 0, payload })
    },
    triggerChanged: (payload: unknown = { changed: true }) => {
      const listener = listeners.get('anvil://superbot-changed')
      if (!listener) throw new Error('anvil://superbot-changed listener is not registered')
      listener({ event: 'anvil://superbot-changed', id: 0, payload })
    },
    setOverviewFailure: (next: string | null) => {
      overviewFailure = next
    },
    setOverviewGate: (next: Promise<void> | null) => {
      overviewGate = next
    },
    setSaveFailure: (next: string | null) => {
      saveFailure = next
    },
    setSaveGate: (next: Promise<void> | null) => {
      saveGate = next
    },
    setToggleFailure: (next: string | null) => {
      toggleFailure = next
    },
    setSchedules: (next: ScheduleView) => {
      scheduleState = clone(next)
    },
    listenerCount: (event: string) => (listeners.has(event) ? 1 : 0),
  }
}

function LocationProbe() {
  const location = useLocation()
  return (
    <div data-testid="test-location" hidden>
      {location.pathname}
      {location.search}
    </div>
  )
}

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <LocationProbe />
      <AppRoutes />
    </MemoryRouter>,
  )
}

async function expandCard(
  user: ReturnType<typeof userEvent.setup>,
  card: HTMLElement,
  scheduleId = 'sc-1',
) {
  await user.click(within(card).getByTestId(`superbot-attachment-schedule-view-${scheduleId}`))
  const panel = await within(card).findByTestId(
    `superbot-attachment-schedule-panel-${scheduleId}`,
  )
  await within(panel).findByTestId(`superbot-attachment-schedule-name-${scheduleId}`)
  return panel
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

describe('inline schedule attachment editor', () => {
  it('expands in place with a loading state, reads the real record and displays read-only host facts', async () => {
    const host = installHost({
      snapshot: snapshotWith([
        scheduleTask('task-1', [
          {
            scheduleId: 'sc-1',
            name: '每日站会提醒',
            cron: '0 9 * * 1-5',
            nextRunAt: '2026-01-06T01:00:00Z',
            detail: 'Asia/Shanghai',
          },
        ]),
      ]),
      schedules: scheduleView([
        scheduleRecord({ id: 'sc-2', name: '周报汇总', cron: '0 18 * * 5' }),
        scheduleRecord({ id: 'sc-1' }),
      ]),
    })
    const user = userEvent.setup()
    renderAt()
    expect(screen.getByTestId('test-location')).toHaveTextContent('/superbot')
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    await user.click(screen.getByTestId('superbot-sidebar-toggle'))
    await screen.findByTestId('superbot-side-schedules')
    const viewButton = within(card).getByTestId('superbot-attachment-schedule-view-sc-1')
    expect(viewButton).toHaveAttribute('aria-expanded', 'false')
    const overviewBefore = host.commands('schedule_overview').length
    let release!: () => void
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    host.setOverviewGate(gate)
    await user.click(viewButton)
    const panel = await within(card).findByTestId('superbot-attachment-schedule-panel-sc-1')
    expect(panel).toHaveAttribute('data-load', 'loading')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-loading-sc-1'),
    ).toHaveTextContent('正在读取预定任务详情…')
    expect(within(panel).queryByTestId('superbot-attachment-schedule-name-sc-1')).toBeNull()
    await act(async () => {
      release()
    })
    const nameInput = await within(panel).findByTestId('superbot-attachment-schedule-name-sc-1')
    expect(nameInput).toHaveValue('每日站会提醒')
    expect(panel).toHaveAttribute('data-load', 'ready')
    await waitFor(() => expect(host.commands('schedule_overview').length).toBeGreaterThan(overviewBefore))
    expect(host.lastArgsOf('schedule_overview')).toEqual({
      utcOffsetMinutes: -new Date().getTimezoneOffset(),
    })
    expect(viewButton).toHaveAttribute('aria-expanded', 'true')
    expect(viewButton).toHaveTextContent('收起预定任务')
    expect(screen.getByTestId('test-location')).toHaveTextContent('/superbot')
    expect(screen.queryByTestId('schedules-page')).toBeNull()
    expect(screen.getByTestId('superbot-page')).toBeInTheDocument()

    const facts = within(panel).getByTestId('superbot-attachment-schedule-facts-sc-1')
    expect(facts).toHaveTextContent('Anvil')
    expect(facts).toHaveTextContent('agent-9')
    expect(facts).toHaveTextContent('pi/auto/deepseek-v4.1-flash')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-permission-sc-1'),
    ).toHaveTextContent('高风险确认')
    expect(
      within(panel)
        .getByTestId('superbot-attachment-schedule-fact-permission-sc-1')
        .querySelector('dd'),
    ).toHaveAttribute('data-value', 'high')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-output-sc-1'),
    ).toHaveTextContent('IM 渠道')
    expect(
      within(panel)
        .getByTestId('superbot-attachment-schedule-fact-output-sc-1')
        .querySelector('dd'),
    ).toHaveAttribute('data-value', 'im')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-channel-sc-1'),
    ).toHaveTextContent('ding-channel')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-recipient-sc-1'),
    ).toHaveTextContent('peer-42')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-notify-channel-sc-1'),
    ).toHaveTextContent('notify-ch')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-notify-recipient-sc-1'),
    ).toHaveTextContent('notify-peer')
    const nextRun = within(panel)
      .getByTestId('superbot-attachment-schedule-fact-next-run-sc-1')
      .querySelector('time')
    expect(nextRun?.getAttribute('datetime')).toBe('2026-01-06T01:00:00Z')
    const lastRun = within(panel)
      .getByTestId('superbot-attachment-schedule-fact-last-run-sc-1')
      .querySelector('time')
    expect(lastRun?.getAttribute('datetime')).toBe('2026-01-05T01:00:00Z')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-last-status-sc-1'),
    ).toHaveTextContent('success')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-id-sc-1'),
    ).toHaveTextContent('sc-1')

    expect(within(panel).queryByRole('combobox')).toBeNull()
    expect(within(panel).getAllByRole('textbox')).toHaveLength(4)
    expect(within(panel).getByTestId('superbot-attachment-schedule-enabled-sc-1')).toBeChecked()
    expect(card).toHaveAttribute('data-enabled', 'true')
    expect(within(card).getByTestId('superbot-attachment-schedule-state-sc-1')).toHaveTextContent(
      '启用中',
    )
    expect(card.querySelector('h4')).toHaveTextContent('每日站会提醒')
  })

  it('shows an inline load error with retry when schedule_overview rejects', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    await user.click(screen.getByTestId('superbot-sidebar-toggle'))
    await screen.findByTestId('superbot-side-schedules')
    host.setOverviewFailure('schedules offline')
    await user.click(within(card).getByTestId('superbot-attachment-schedule-view-sc-1'))
    const panel = await within(card).findByTestId('superbot-attachment-schedule-panel-sc-1')
    const error = await within(panel).findByTestId('superbot-attachment-schedule-load-error-sc-1')
    expect(error).toHaveAttribute('role', 'alert')
    expect(error).toHaveTextContent('读取预定任务失败：schedules offline')
    expect(within(panel).getByTestId('superbot-attachment-schedule-retry-sc-1')).toHaveTextContent(
      '重试',
    )
    expect(screen.getByTestId('test-location')).toHaveTextContent('/superbot')

    host.setOverviewFailure(null)
    await user.click(within(panel).getByTestId('superbot-attachment-schedule-retry-sc-1'))
    expect(
      await within(panel).findByTestId('superbot-attachment-schedule-name-sc-1'),
    ).toHaveValue('每日站会提醒')
    expect(
      within(panel).queryByTestId('superbot-attachment-schedule-load-error-sc-1'),
    ).toBeNull()
  })

  it('shows a visible inline not-found error with retry when schedule_overview has no row for the card', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord({ id: 'sc-2', name: '周报汇总' })]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    await user.click(screen.getByTestId('superbot-sidebar-toggle'))
    await screen.findByTestId('superbot-side-schedules')
    await user.click(within(card).getByTestId('superbot-attachment-schedule-view-sc-1'))
    const panel = await within(card).findByTestId('superbot-attachment-schedule-panel-sc-1')
    const error = await within(panel).findByTestId('superbot-attachment-schedule-load-error-sc-1')
    expect(error).toHaveAttribute('role', 'alert')
    expect(error).toHaveTextContent('未找到预定任务 sc-1')
    expect(
      within(panel).queryByTestId('superbot-attachment-schedule-name-sc-1'),
    ).toBeNull()

    host.setSchedules(scheduleView([scheduleRecord({ id: 'sc-1' })]))
    await user.click(within(panel).getByTestId('superbot-attachment-schedule-retry-sc-1'))
    expect(
      await within(panel).findByTestId('superbot-attachment-schedule-name-sc-1'),
    ).toHaveValue('每日站会提醒')
  })

  it('edits fields and saves the exact full draft preserving host-owned fields, card and sidebar values', async () => {
    const host = installHost({
      snapshot: snapshotWith([
        scheduleTask('task-1', [
          {
            scheduleId: 'sc-1',
            name: '每日站会提醒',
            cron: '0 9 * * 1-5',
            nextRunAt: '2026-01-06T01:00:00Z',
            detail: 'Asia/Shanghai',
          },
        ]),
      ]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    await user.click(screen.getByTestId('superbot-sidebar-toggle'))
    await screen.findByTestId('superbot-side-schedules')
    const panel = await expandCard(user, card)
    const nameInput = within(panel).getByTestId('superbot-attachment-schedule-name-sc-1')
    const cronInput = within(panel).getByTestId('superbot-attachment-schedule-cron-sc-1')
    const timeZoneInput = within(panel).getByTestId('superbot-attachment-schedule-timezone-sc-1')
    const promptInput = within(panel).getByTestId('superbot-attachment-schedule-prompt-sc-1')

    await user.clear(nameInput)
    await user.type(nameInput, '  每日站会总结  ')
    await user.clear(cronInput)
    await user.type(cronInput, '  30 9 * * 1-5  ')
    await user.clear(timeZoneInput)
    await user.type(timeZoneInput, '  Asia/Tokyo  ')
    await user.clear(promptInput)
    await user.type(promptInput, '  汇总今日站会  ')
    const overviewBefore = host.commands('schedule_overview').length
    await user.click(within(panel).getByTestId('superbot-attachment-schedule-save-sc-1'))

    await waitFor(() => expect(host.commands('schedule_save')).toHaveLength(1))
    expect(host.argsOf('schedule_save')).toEqual({
      draft: {
        id: 'sc-1',
        name: '每日站会总结',
        cron: '30 9 * * 1-5',
        timeZone: 'Asia/Tokyo',
        utcOffsetMinutes: -new Date().getTimezoneOffset(),
        agentId: 'agent-9',
        prompt: '汇总今日站会',
        permission: 'high',
        outputTarget: 'im',
        channelId: 'ding-channel',
        channelPeerKey: 'peer-42',
        notifyChannelId: 'notify-ch',
        notifyChannelPeerKey: 'notify-peer',
        enabled: true,
      },
    })
    expect(
      await within(panel).findByTestId('superbot-attachment-schedule-status-sc-1'),
    ).toHaveTextContent('已保存「每日站会总结」')
    expect(nameInput).toHaveValue('每日站会总结')
    expect(cronInput).toHaveValue('30 9 * * 1-5')
    expect(timeZoneInput).toHaveValue('Asia/Tokyo')
    expect(promptInput).toHaveValue('汇总今日站会')
    await waitFor(() => expect(card.querySelector('h4')).toHaveTextContent('每日站会总结'))
    expect(card).toHaveTextContent('30 9 * * 1-5')
    expect(card).toHaveTextContent('Asia/Tokyo')
    await waitFor(() =>
      expect(screen.getByTestId('superbot-schedule-sc-1')).toHaveTextContent('每日站会总结'),
    )
    expect(screen.getByTestId('superbot-schedule-sc-1')).toHaveTextContent('30 9 * * 1-5')
    await waitFor(() => expect(host.commands('schedule_overview').length).toBeGreaterThan(overviewBefore))
    expect(screen.getByTestId('test-location')).toHaveTextContent('/superbot')
    expect(screen.queryByTestId('schedules-page')).toBeNull()
  })

  it('falls back to the trimmed name when the prompt is empty', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const panel = await expandCard(user, card)
    const nameInput = within(panel).getByTestId('superbot-attachment-schedule-name-sc-1')
    const promptInput = within(panel).getByTestId('superbot-attachment-schedule-prompt-sc-1')
    await user.clear(nameInput)
    await user.type(nameInput, '  晨会提醒  ')
    await user.clear(promptInput)
    await user.click(within(panel).getByTestId('superbot-attachment-schedule-save-sc-1'))
    await waitFor(() => expect(host.commands('schedule_save')).toHaveLength(1))
    expect(host.argsOf('schedule_save')).toMatchObject({
      draft: { name: '晨会提醒', prompt: '晨会提醒' },
    })
  })

  it('validates a required name and cron syntax inline without calling schedule_save', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const panel = await expandCard(user, card)
    const nameInput = within(panel).getByTestId('superbot-attachment-schedule-name-sc-1')
    const cronInput = within(panel).getByTestId('superbot-attachment-schedule-cron-sc-1')
    const save = within(panel).getByTestId('superbot-attachment-schedule-save-sc-1')

    await user.clear(nameInput)
    await user.click(save)
    const nameError = await within(panel).findByTestId('superbot-attachment-schedule-error-sc-1')
    expect(nameError).toHaveAttribute('role', 'alert')
    expect(nameError).toHaveTextContent('请填写任务名称')
    expect(host.commands('schedule_save')).toHaveLength(0)
    expect(within(card).getByTestId('superbot-attachment-schedule-panel-sc-1')).toBeInTheDocument()

    await user.type(nameInput, '每日站会')
    await user.clear(cronInput)
    await user.type(cronInput, 'not-a-cron')
    expect(within(panel).getByTestId('superbot-attachment-schedule-cron-hint-sc-1')).toHaveTextContent(
      'cron 表达式无效',
    )
    await user.click(save)
    const cronError = await within(panel).findByTestId('superbot-attachment-schedule-error-sc-1')
    expect(cronError).toHaveTextContent('请填写 5 段 cron 表达式（分 时 日 月 周）')
    expect(host.commands('schedule_save')).toHaveLength(0)
    expect(cronInput).toHaveValue('not-a-cron')
    expect(nameInput).toHaveValue('每日站会')

    await user.clear(cronInput)
    await user.type(cronInput, '0 8 * * 1-5')
    expect(within(panel).getByTestId('superbot-attachment-schedule-cron-hint-sc-1')).toHaveTextContent(
      '下次运行',
    )
    await user.click(save)
    await waitFor(() => expect(host.commands('schedule_save')).toHaveLength(1))
    expect(host.argsOf('schedule_save')).toMatchObject({
      draft: { name: '每日站会', cron: '0 8 * * 1-5' },
    })
  })

  it('keeps the panel open with the draft and an inline alert when schedule_save rejects', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const panel = await expandCard(user, card)
    const nameInput = within(panel).getByTestId('superbot-attachment-schedule-name-sc-1')
    const save = within(panel).getByTestId('superbot-attachment-schedule-save-sc-1')
    host.setSaveFailure('cron: bad step')
    await user.clear(nameInput)
    await user.type(nameInput, '拒绝改名')
    await user.click(save)
    const error = await within(panel).findByTestId('superbot-attachment-schedule-error-sc-1')
    expect(error).toHaveAttribute('role', 'alert')
    expect(error).toHaveTextContent('cron: bad step')
    expect(within(card).getByTestId('superbot-attachment-schedule-panel-sc-1')).toBeInTheDocument()
    expect(nameInput).toHaveValue('拒绝改名')
    expect(save).not.toBeDisabled()
    expect(
      within(panel).queryByTestId('superbot-attachment-schedule-status-sc-1'),
    ).toBeNull()
    expect(host.commands('schedule_save')).toHaveLength(1)
    expect(card.querySelector('h4')).toHaveTextContent('每日站会提醒')

    host.setSaveFailure(null)
    await user.click(save)
    await waitFor(() => expect(host.commands('schedule_save')).toHaveLength(2))
    expect(
      await within(panel).findByTestId('superbot-attachment-schedule-status-sc-1'),
    ).toHaveTextContent('已保存「拒绝改名」')
    expect(
      within(panel).queryByTestId('superbot-attachment-schedule-error-sc-1'),
    ).toBeNull()
  })

  it('disables controls while saving so one host save fires and the composer stays enabled', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const panel = await expandCard(user, card)
    let release!: () => void
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    host.setSaveGate(gate)
    const nameInput = within(panel).getByTestId('superbot-attachment-schedule-name-sc-1')
    await user.clear(nameInput)
    await user.type(nameInput, '保存中')
    const save = within(panel).getByTestId('superbot-attachment-schedule-save-sc-1')
    await user.click(save)
    await waitFor(() => expect(host.commands('schedule_save')).toHaveLength(1))
    expect(panel).toHaveAttribute('data-busy', 'true')
    expect(save).toBeDisabled()
    expect(nameInput).toBeDisabled()
    expect(within(panel).getByTestId('superbot-attachment-schedule-cron-sc-1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-attachment-schedule-timezone-sc-1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-attachment-schedule-prompt-sc-1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-attachment-schedule-enabled-sc-1')).toBeDisabled()
    expect(within(panel).getByTestId('superbot-attachment-schedule-cancel-sc-1')).toBeDisabled()
    expect(within(card).getByTestId('superbot-attachment-schedule-view-sc-1')).toBeDisabled()
    expect(screen.getByTestId('superbot-composer')).not.toBeDisabled()
    await user.click(save)
    expect(host.commands('schedule_save')).toHaveLength(1)
    await act(async () => {
      release()
    })
    expect(
      await within(panel).findByTestId('superbot-attachment-schedule-status-sc-1'),
    ).toHaveTextContent('已保存「保存中」')
    await waitFor(() => expect(panel).toHaveAttribute('data-busy', 'false'))
    expect(save).not.toBeDisabled()
  })

  it('toggles enabled through schedule_toggle, updates the card and refreshes the sidebar', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    await user.click(screen.getByTestId('superbot-sidebar-toggle'))
    await screen.findByTestId('superbot-schedule-sc-1')
    const panel = await expandCard(user, card)
    const enabled = within(panel).getByTestId('superbot-attachment-schedule-enabled-sc-1')
    expect(enabled).toBeChecked()
    const overviewBefore = host.commands('schedule_overview').length
    await user.click(enabled)
    await waitFor(() => expect(host.commands('schedule_toggle')).toHaveLength(1))
    expect(host.argsOf('schedule_toggle')).toMatchObject({ id: 'sc-1', enabled: false })
    await waitFor(() => expect(enabled).not.toBeChecked())
    expect(card).toHaveAttribute('data-enabled', 'false')
    expect(within(card).getByTestId('superbot-attachment-schedule-state-sc-1')).toHaveTextContent(
      '已暂停',
    )
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-enabled-state-sc-1'),
    ).toHaveTextContent('已暂停')
    const pausedNotice = await within(panel).findByTestId(
      'superbot-attachment-schedule-status-sc-1',
    )
    expect(pausedNotice).toHaveTextContent(/^每日站会提醒 已暂停$/)
    expect(pausedNotice).not.toHaveTextContent('已已')
    await waitFor(() => expect(host.commands('schedule_overview').length).toBeGreaterThan(overviewBefore))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-side-schedules-empty')).toHaveTextContent(
        '还没有启用的预定任务',
      ),
    )
    expect(screen.queryByTestId('superbot-schedule-sc-1')).toBeNull()
    expect(host.commands('schedule_save')).toHaveLength(0)
    expect(screen.getByTestId('test-location')).toHaveTextContent('/superbot')

    await user.click(enabled)
    await waitFor(() => expect(host.commands('schedule_toggle')).toHaveLength(2))
    expect(host.lastArgsOf('schedule_toggle')).toMatchObject({ id: 'sc-1', enabled: true })
    await waitFor(() => expect(enabled).toBeChecked())
    expect(card).toHaveAttribute('data-enabled', 'true')
    expect(within(card).getByTestId('superbot-attachment-schedule-state-sc-1')).toHaveTextContent(
      '启用中',
    )
    await waitFor(() =>
      expect(
        within(panel).getByTestId('superbot-attachment-schedule-status-sc-1'),
      ).toHaveTextContent(/^每日站会提醒 启用中$/),
    )
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-status-sc-1'),
    ).not.toHaveTextContent('已已')
    await waitFor(() =>
      expect(screen.getByTestId('superbot-schedule-sc-1')).toHaveTextContent('每日站会提醒'),
    )
    expect(host.commands('schedule_save')).toHaveLength(0)
  })

  it('keeps the enable switch unchanged and shows an inline alert when schedule_toggle rejects', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const panel = await expandCard(user, card)
    host.setToggleFailure('toggle unavailable')
    const enabled = within(panel).getByTestId('superbot-attachment-schedule-enabled-sc-1')
    await user.click(enabled)
    await waitFor(() => expect(host.commands('schedule_toggle')).toHaveLength(1))
    const error = await within(panel).findByTestId('superbot-attachment-schedule-error-sc-1')
    expect(error).toHaveAttribute('role', 'alert')
    expect(error).toHaveTextContent('toggle unavailable')
    expect(enabled).toBeChecked()
    expect(enabled).not.toBeDisabled()
    expect(card).toHaveAttribute('data-enabled', 'true')
    expect(within(card).getByTestId('superbot-attachment-schedule-state-sc-1')).toHaveTextContent(
      '启用中',
    )
    expect(
      within(panel).queryByTestId('superbot-attachment-schedule-status-sc-1'),
    ).toBeNull()
    expect(host.commands('schedule_save')).toHaveLength(0)
  })

  it('cancels without saving or toggling, reverts local edits, and Enter in a field never submits the chat composer', async () => {
    const host = installHost({
      snapshot: snapshotWith([scheduleTask('task-1', [{ scheduleId: 'sc-1', name: '每日站会提醒' }])]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const composer = screen.getByTestId('superbot-composer')
    await user.type(composer, '保持草稿')
    const panel = await expandCard(user, card)
    const nameInput = within(panel).getByTestId('superbot-attachment-schedule-name-sc-1')
    const cronInput = within(panel).getByTestId('superbot-attachment-schedule-cron-sc-1')
    await user.clear(nameInput)
    await user.type(nameInput, '未保存改名')
    await user.clear(cronInput)
    await user.type(cronInput, '5 5 * * *')
    await user.click(nameInput)
    await user.keyboard('{Enter}')
    expect(composer).toHaveValue('保持草稿')
    expect(
      host
        .commands('superbot_command')
        .filter(
          (call) =>
            (call.args?.request as { type?: string } | undefined)?.type === 'send',
        ),
    ).toHaveLength(0)
    expect(within(card).getByTestId('superbot-attachment-schedule-panel-sc-1')).toBeInTheDocument()
    expect(nameInput).toHaveValue('未保存改名')

    const overviewBefore = host.commands('schedule_overview').length
    await user.click(within(panel).getByTestId('superbot-attachment-schedule-cancel-sc-1'))
    expect(within(card).queryByTestId('superbot-attachment-schedule-panel-sc-1')).toBeNull()
    expect(
      within(card).getByTestId('superbot-attachment-schedule-view-sc-1'),
    ).toHaveAttribute('aria-expanded', 'false')
    expect(host.commands('schedule_save')).toHaveLength(0)
    expect(host.commands('schedule_toggle')).toHaveLength(0)
    expect(card.querySelector('h4')).toHaveTextContent('每日站会提醒')

    await expandCard(user, card)
    await waitFor(() => expect(host.commands('schedule_overview').length).toBeGreaterThan(overviewBefore))
    expect(
      within(card).getByTestId('superbot-attachment-schedule-name-sc-1'),
    ).toHaveValue('每日站会提醒')
    expect(
      within(card).getByTestId('superbot-attachment-schedule-cron-sc-1'),
    ).toHaveValue('0 9 * * 1-5')
  })

  it('expands and edits multiple schedule cards independently', async () => {
    const host = installHost({
      snapshot: snapshotWith([
        scheduleTask('task-1', [
          {
            scheduleId: 'sc-1',
            name: '任务一',
            cron: '0 9 * * 1-5',
            nextRunAt: '2026-01-06T01:00:00Z',
            detail: 'Asia/Shanghai',
          },
        ]),
        scheduleTask('task-2', [
          {
            scheduleId: 'sc-2',
            name: '任务二',
            cron: '0 18 * * 5',
            nextRunAt: '2026-01-09T09:00:00Z',
            detail: 'Asia/Shanghai',
          },
        ]),
      ]),
      schedules: scheduleView([
        scheduleRecord({ id: 'sc-1', name: '任务一', cron: '0 9 * * 1-5' }),
        scheduleRecord({ id: 'sc-2', name: '任务二', cron: '0 18 * * 5' }),
      ]),
    })
    const user = userEvent.setup()
    renderAt()
    const card1 = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const card2 = await screen.findByTestId('superbot-attachment-schedule-sc-2')
    const panel1 = await expandCard(user, card1, 'sc-1')
    expect(within(card2).queryByTestId('superbot-attachment-schedule-panel-sc-2')).toBeNull()
    const name1 = within(panel1).getByTestId('superbot-attachment-schedule-name-sc-1')
    await user.clear(name1)
    await user.type(name1, '任务一草稿')

    const panel2 = await expandCard(user, card2, 'sc-2')
    expect(within(card1).getByTestId('superbot-attachment-schedule-panel-sc-1')).toBeInTheDocument()
    expect(name1).toHaveValue('任务一草稿')
    const name2 = within(panel2).getByTestId('superbot-attachment-schedule-name-sc-2')
    expect(name2).toHaveValue('任务二')
    await user.clear(name2)
    await user.type(name2, '任务二已改')
    await user.click(within(panel2).getByTestId('superbot-attachment-schedule-save-sc-2'))
    await waitFor(() => expect(host.commands('schedule_save')).toHaveLength(1))
    expect(host.argsOf('schedule_save')).toMatchObject({
      draft: { id: 'sc-2', name: '任务二已改' },
    })
    await waitFor(() => expect(card2.querySelector('h4')).toHaveTextContent('任务二已改'))
    expect(within(panel1).getByTestId('superbot-attachment-schedule-name-sc-1')).toHaveValue(
      '任务一草稿',
    )
    expect(card1.querySelector('h4')).toHaveTextContent('任务一')

    await user.click(within(card2).getByTestId('superbot-attachment-schedule-view-sc-2'))
    expect(within(card2).queryByTestId('superbot-attachment-schedule-panel-sc-2')).toBeNull()
    expect(within(card1).getByTestId('superbot-attachment-schedule-panel-sc-1')).toBeInTheDocument()
    expect(within(card1).getByTestId('superbot-attachment-schedule-name-sc-1')).toHaveValue(
      '任务一草稿',
    )
  })

  it('keeps an open editor and its unsaved draft across a timeline re-render', async () => {
    const host = installHost({
      snapshot: snapshotWith([
        scheduleTask('task-1', [
          { scheduleId: 'sc-1', name: '每日站会提醒', cron: '0 9 * * 1-5' },
        ]),
      ]),
      schedules: scheduleView([scheduleRecord()]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    const panel = await expandCard(user, card)
    const nameInput = within(panel).getByTestId('superbot-attachment-schedule-name-sc-1')
    await user.clear(nameInput)
    await user.type(nameInput, '跨重渲染草稿')
    await waitFor(() => expect(host.listenerCount('anvil://superbot-changed')).toBe(1))

    host.setSnapshot(
      snapshotWith([
        scheduleTask('task-1', [
          { scheduleId: 'sc-1', name: '每日站会提醒', cron: '0 9 * * 1-5' },
        ]),
        scheduleTask('task-2', [{ scheduleId: 'sc-2', name: '任务二' }]),
      ]),
    )
    await act(async () => {
      host.triggerChanged()
    })
    await screen.findByTestId('superbot-attachment-schedule-sc-2')
    const regrouped = await screen.findByTestId('superbot-attachment-schedule-sc-1')
    expect(
      within(regrouped).getByTestId('superbot-attachment-schedule-panel-sc-1'),
    ).toBeInTheDocument()
    expect(
      within(regrouped).getByTestId('superbot-attachment-schedule-name-sc-1'),
    ).toHaveValue('跨重渲染草稿')
    expect(
      within(regrouped).getByTestId('superbot-attachment-schedule-view-sc-1'),
    ).toHaveAttribute('aria-expanded', 'true')
  })

  it('renders the inline editor labels and controls in English without Chinese copy', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    window.localStorage.setItem('anvil.language.chosen', '1')
    installHost({
      snapshot: snapshotWith([
        {
          id: 'task-1',
          kind: 'action',
          title: 'Action create_schedule',
          status: 'completed',
          detail: 'Created schedule',
          attachments: [
            {
              kind: 'schedule',
              scheduleId: 'sc-en',
              name: 'Daily standup',
              cron: '0 9 * * 1-5',
              nextRunAt: '2026-01-06T01:00:00Z',
              detail: 'Asia/Shanghai',
            },
          ],
        },
      ]),
      schedules: scheduleView([
        scheduleRecord({
          id: 'sc-en',
          name: 'Daily standup',
          prompt: 'Summarize today standup',
        }),
      ]),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await screen.findByTestId('superbot-attachment-schedule-sc-en')
    const panel = await expandCard(user, card, 'sc-en')
    expect(within(card).getByTestId('superbot-attachment-schedule-view-sc-en')).toHaveTextContent(
      'Hide scheduled task',
    )
    expect(within(panel).getByLabelText('Task name')).toHaveValue('Daily standup')
    expect(within(panel).getByLabelText('Plan (cron)')).toHaveValue('0 9 * * 1-5')
    expect(within(panel).getByLabelText('Time zone')).toHaveValue('Asia/Shanghai')
    expect(within(panel).getByLabelText('Instruction')).toHaveValue('Summarize today standup')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-cron-hint-sc-en'),
    ).toHaveTextContent('minute hour day month weekday')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-enabled-sc-en'),
    ).toBeChecked()
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-enabled-state-sc-en'),
    ).toHaveTextContent('Enabled')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-agent-sc-en'),
    ).toHaveTextContent('Anvil · agent-9')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-permission-sc-en'),
    ).toHaveTextContent('High-risk confirmation')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-output-sc-en'),
    ).toHaveTextContent('IM channel')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-next-run-sc-en'),
    ).toHaveTextContent('Next run')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-last-status-sc-en'),
    ).toHaveTextContent('Last run status')
    expect(
      within(panel).getByTestId('superbot-attachment-schedule-fact-id-sc-en'),
    ).toHaveTextContent('Task ID')
    expect(within(panel).getByTestId('superbot-attachment-schedule-save-sc-en')).toHaveTextContent(
      'Save changes',
    )
    expect(within(panel).getByTestId('superbot-attachment-schedule-cancel-sc-en')).toHaveTextContent(
      'Cancel',
    )
    expect(screen.getByTestId('superbot-page').textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
  })
})
