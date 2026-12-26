import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { SCHEDULE_EVENT, utcOffsetMinutes, type ScheduleCalendar, type ScheduleCalendarRun, type ScheduleView } from '../client'
import { formatDayHeading, localDayKey, localMonthKey, shiftMonth } from '../calendar'
import { formatNextRun, nextCronRun } from '../cron'

const LONG_NAME = '每日站会纪要汇总（产品、设计与基础设施三组，含中英双语）'

const view: ScheduleView = {
  schedules: [
    {
      id: 'sch-1',
      name: LONG_NAME,
      cron: '0 9 * * 1-5',
      timeZone: 'Asia/Shanghai',
      utcOffsetMinutes: 480,
      agentId: 'agent-1',
      agentName: '文档助手',
      runtimeId: 'pi',
      model: 'claude-haiku-4.5',
      prompt: '汇总今天的会议记录，按项目分组提炼结论与待办。',
      permission: 'medium',
      outputTarget: 'library',
      enabled: true,
      lastRunAt: '2026-11-21T01:00:00Z',
      lastStatus: 'failed',
      lastDurationMs: 68_000,
      nextRunAt: '2026-11-24T01:00:00Z',
      consecutiveFailures: 2,
      createdAt: '2026-11-20T00:00:00Z',
      updatedAt: '2026-11-21T01:00:00Z',
    },
  ],
  runs: [
    {
      scheduleId: 'sch-1',
      scheduledAt: '2026-11-21T01:00:00Z',
      state: 'failed',
      reason: 'runtime exited 1',
      sessionId: 'sess-9',
      runId: 'run-9',
      startedAt: '2026-11-21T01:00:00Z',
      finishedAt: '2026-11-21T01:01:08Z',
      durationMs: 68_000,
    },
    {
      scheduleId: 'sch-1',
      scheduledAt: '2026-11-20T01:00:00Z',
      state: 'success',
      reason: '',
      sessionId: 'sess-8',
      runId: 'run-8',
      startedAt: '2026-11-20T01:00:00Z',
      finishedAt: '2026-11-20T01:01:42Z',
      durationMs: 102_000,
    },
  ],
  stats: {
    total: 1,
    enabled: 1,
    running: 0,
    todayRuns: 1,
    weekRuns: 2,
    weekFailed: 1,
    successRate: 50,
    avgDurationMs: 85_000,
    nextRunAt: '2026-11-24T01:00:00Z',
  },
  trend: [
    { date: '2026-11-19', runs: 0, failed: 0 },
    { date: '2026-11-20', runs: 1, failed: 0 },
    { date: '2026-11-21', runs: 1, failed: 1 },
  ],
}

function installHost(
  run: () => Promise<unknown> = async () => view,
  extras: {
    channelsOverview?: unknown
    peers?: Record<string, unknown[]>
    catalog?: unknown
    calendar?: (range: { month: string; day: string }) => unknown | Promise<unknown>
  } = {},
) {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let nextCallback = 1
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      if (command === 'schedule_overview') return run()
      if (command === 'schedule_calendar') {
        const month = String(args?.month ?? '')
        const day = String(args?.day ?? `${month}-01`)
        if (extras.calendar) return await extras.calendar({ month, day })
        return { month, day, days: [], runs: [] } satisfies ScheduleCalendar
      }
      if (command === 'schedule_save') {
        const draft = args?.draft as Record<string, unknown> | undefined
        return { ...view.schedules[0], ...draft, id: 'sch-new' }
      }
      if (command === 'schedule_toggle') return { ...view.schedules[0], enabled: false }
      if (command === 'schedule_delete') return null
      if (command === 'plugin:event|listen') {
        const eventName = String(args?.event ?? '')
        const callback = callbacks.get(Number(args?.handler ?? 0))
        if (callback) listeners.set(eventName, callback)
        return Number(args?.handler ?? 0)
      }
      if (command === 'plugin:event|unlisten') return null
      if (command === 'channels_overview') return extras.channelsOverview ?? null
      if (command === 'channel_peers') return extras.peers?.[String(args?.id ?? '')] ?? []
      if (command === 'catalog_snapshot' || command === 'catalog_refresh' || command === 'catalog_sync_inventory') return extras.catalog ?? null
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
    transformCallback: (callback: (event: unknown) => void) => {
      const id = nextCallback++
      callbacks.set(id, callback)
      return id
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  ;(calls as unknown as { emitHostEvent: (event: string, payload?: unknown) => void }).emitHostEvent = (
    event,
    payload,
  ) => {
    listeners.get(event)?.({ event, payload })
  }
  return calls
}

const channelOverview = {
  types: [],
  channels: [
    {
      id: 'ch_1',
      kind: 'DINGTALK_BOT',
      kindName: '钉钉机器人',
      name: '值班渠道',
      agentId: 'agent-1',
      agentName: '文档助手',
      enabled: true,
      status: 'running',
      lastError: null,
      lastConnectedAt: '2026-12-23T10:00:00Z',
      config: {},
      secretsSet: ['appSecret'],
      peerCount: 1,
      createdAt: '2026-12-20T09:00:00Z',
      updatedAt: '2026-12-23T10:00:00Z',
    },
    {
      id: 'ch_2',
      kind: 'DINGTALK_BOT',
      kindName: '钉钉机器人',
      name: '停用渠道',
      agentId: 'agent-2',
      agentName: '文档助手',
      enabled: false,
      status: 'stopped',
      lastError: null,
      lastConnectedAt: null,
      config: {},
      secretsSet: ['appSecret'],
      peerCount: 0,
      createdAt: '2026-12-20T09:00:00Z',
      updatedAt: '2026-12-23T10:00:00Z',
    },
    {
      id: 'ch_3',
      kind: 'DINGTALK_BOT',
      kindName: '钉钉机器人',
      name: '未连接渠道',
      agentId: 'agent-3',
      agentName: '文档助手',
      enabled: true,
      status: 'stopped',
      lastError: null,
      lastConnectedAt: null,
      config: {},
      secretsSet: ['appSecret'],
      peerCount: 0,
      createdAt: '2026-12-20T09:00:00Z',
      updatedAt: '2026-12-23T10:00:00Z',
    },
  ],
  agents: [],
}

const channelPeers = {
  ch_1: [
    {
      peerKey: 'staff-1',
      peerKind: 'direct',
      peerName: '张三',
      sessionId: 'sess-1',
      lastActiveAt: '2026-12-23T10:05:00Z',
    },
  ],
}

const catalogSnapshot = {
  runtimes: [],
  models: [],
  agents: [
    {
      id: 'agent-1',
      slug: 'agent-1',
      name: '文档助手',
      runtimeId: 'pi',
      modelId: 'claude-haiku-4.5',
      isDefault: true,
      enabled: true,
    },
  ],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: null,
  scanning: false,
}

function renderSchedules() {
  return render(
    <MemoryRouter initialEntries={['/schedules']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

/** A profile that has never had a schedule: no tasks, no runs, no trend. */
const emptyView: ScheduleView = {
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

/** A task that exists but has not fired yet: runs empty, last status empty. */
const neverRunView: ScheduleView = {
  schedules: [{ ...view.schedules[0], lastRunAt: '', lastStatus: '', lastDurationMs: 0 }],
  runs: [],
  stats: {
    total: 1,
    enabled: 1,
    running: 0,
    todayRuns: 0,
    weekRuns: 0,
    weekFailed: 0,
    successRate: null,
    avgDurationMs: null,
    nextRunAt: '2026-11-24T01:00:00Z',
  },
  trend: [
    { date: '2026-11-20', runs: 0, failed: 0 },
    { date: '2026-11-21', runs: 0, failed: 0 },
  ],
}


function localStamp(day: string, hour: number, minute: number): string {
  const [year, month, date] = day.split('-').map(Number)
  return new Date(year, month - 1, date, hour, minute).toISOString()
}

function calendarFixture(month: string, day: string, options: { nameSuffix?: string } = {}): ScheduleCalendar {
  const scheduleName = options.nameSuffix ? `${LONG_NAME} ${options.nameSuffix}` : LONG_NAME
  const runs: ScheduleCalendarRun[] = [
    {
      scheduleId: 'sch-1',
      scheduleName,
      scheduledAt: localStamp(day, 9, 5),
      state: 'success',
      reason: '',
      sessionId: 'sess-c1',
      runId: 'run-c1',
      startedAt: localStamp(day, 9, 5),
      finishedAt: localStamp(day, 9, 7),
      durationMs: 102_000,
    },
    {
      scheduleId: 'sch-1',
      scheduleName,
      scheduledAt: localStamp(day, 8, 30),
      state: 'failed',
      reason: 'runtime exited 1',
      sessionId: 'sess-c2',
      runId: 'run-c2',
      startedAt: localStamp(day, 8, 30),
      finishedAt: localStamp(day, 8, 31),
      durationMs: 68_000,
    },
    {
      scheduleId: 'sch-1',
      scheduleName,
      scheduledAt: localStamp(day, 7, 15),
      state: 'running',
      reason: '',
      sessionId: 'sess-c3',
      runId: 'run-c3',
      startedAt: localStamp(day, 7, 15),
      finishedAt: '',
      durationMs: 0,
    },
    {
      scheduleId: 'sch-1',
      scheduleName,
      scheduledAt: localStamp(day, 2, 0),
      state: 'skipped',
      reason: 'previous run still active',
      sessionId: 'sess-c4',
      runId: 'run-c4',
      startedAt: localStamp(day, 2, 0),
      finishedAt: localStamp(day, 2, 0),
      durationMs: 0,
    },
  ]
  return {
    month,
    day,
    days: [{ date: day, total: 4, success: 1, failed: 1, skipped: 1, running: 1 }],
    runs,
  }
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('live schedule rows', () => {  it('keeps a long task name in its own column and reads the whole name on hover', async () => {
    installHost()
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const row = screen.getByTestId('schedule-row')
    const name = within(row).getByText(LONG_NAME)
    expect(name).toHaveClass('sc-title-name')
    expect(name).toHaveAttribute('title', LONG_NAME)
    // The columns after the name still exist in order: plan, agent, result, switch.
    expect(row.querySelectorAll('td')).toHaveLength(5)
    expect(within(screen.getByTestId('schedule-detail')).getByRole('heading', { name: LONG_NAME })).toHaveAttribute(
      'title',
      LONG_NAME,
    )
  })

  it('lines up the next run and the run history as tabular times', async () => {
    installHost()
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const row = screen.getByTestId('schedule-row')
    const next = row.querySelector('.sc-time') as HTMLElement
    expect(next).toHaveClass('sc-row-sub')
    expect(next).toHaveTextContent('下次')
    expect(next.textContent).toMatch(/\d{1,2}:\d{2}/)

    const detail = screen.getByTestId('schedule-detail')
    const runs = within(detail).getByTestId('schedule-runs')
    const times = Array.from(runs.querySelectorAll('.sc-time'))
    expect(times).toHaveLength(2)
    for (const time of times) expect(time.textContent).toMatch(/\d{1,2}:\d{2}/)

    const css = readFileSync(resolve(process.cwd(), 'src/pages/schedules/schedules.css'), 'utf8')
    const block = css.slice(css.indexOf('.sc-time,'))
    expect(block.slice(0, block.indexOf('}'))).toContain('font-variant-numeric: tabular-nums')
    // The name column is what flexes; the measured columns hold their width.
    const table = css.slice(css.indexOf('.sc-table {'))
    expect(table.slice(0, table.indexOf('}'))).toContain('table-layout: fixed')
    const name = css.slice(css.indexOf('.sc-title-name {'))
    expect(name.slice(0, name.indexOf('}'))).toContain('text-overflow: ellipsis')
  })

  it('keeps failure, timezone and the toggle semantics on real records', async () => {
    const user = userEvent.setup()
    const calls = installHost()
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const row = screen.getByTestId('schedule-row')
    expect(row.querySelector('.sc-badge.is-warn')).toHaveTextContent('失败')
    expect(row).toHaveTextContent('1m08s')
    const detail = screen.getByTestId('schedule-detail')
    expect(detail).toHaveTextContent('Asia/Shanghai · UTC+8')
    expect(within(detail).getByText('失败')).toBeInTheDocument()

    const toggle = screen.getByRole('switch')
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    await user.click(toggle)
    await waitFor(() =>
      expect(calls.some((call) => call.command === 'schedule_toggle')).toBe(true),
    )
    const call = calls.find((entry) => entry.command === 'schedule_toggle')
    expect(call?.args).toMatchObject({ id: 'sch-1', enabled: false })
    expect(screen.getByTestId('schedule-notice')).toHaveTextContent(LONG_NAME)
  })

  it('reveals a delete icon on row hover and deletes only after the confirm dialog', async () => {
    const user = userEvent.setup()
    const calls = installHost()
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const row = screen.getByTestId('schedule-row')
    const remove = within(row).getByTestId('schedule-delete')
    expect(remove).toHaveAttribute('aria-label', expect.stringContaining(LONG_NAME))
    await user.hover(row)
    await user.click(remove)
    // Nothing goes to the host until the destructive confirmation is answered.
    expect(calls.some((call) => call.command === 'schedule_delete')).toBe(false)
    const confirm = await screen.findByTestId('schedule-delete-confirm')
    expect(screen.getByRole('alertdialog')).toHaveTextContent(LONG_NAME)
    await user.click(confirm)
    await waitFor(() => expect(calls.some((call) => call.command === 'schedule_delete')).toBe(true))
    expect(calls.find((call) => call.command === 'schedule_delete')?.args).toMatchObject({ id: 'sch-1' })
    expect(screen.getByTestId('schedule-notice')).toHaveTextContent('已删除')

    const css = readFileSync(resolve(process.cwd(), 'src/pages/schedules/schedules.css'), 'utf8')
    const block = css.slice(css.indexOf('.sc-row-delete {'))
    expect(block.slice(0, block.indexOf('}'))).toContain('opacity: 0')
    expect(css).toContain('.sc-table tbody tr:hover .sc-row-delete')
  })

  it('says it is still reading while the host has not answered', async () => {
    let finish: (value: unknown) => void = () => undefined
    const pending = new Promise((resolve) => {
      finish = resolve
    })
    installHost(() => pending)
    renderSchedules()
    expect(await screen.findByText('正在读取运行记录…')).toBeInTheDocument()
    finish(view)
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
  })
})

describe('IM schedule targets', () => {
  it('creates an IM schedule with the selected enabled channel and peer', async () => {
    const user = userEvent.setup()
    const calls = installHost(async () => emptyView, {
      channelsOverview: channelOverview,
      peers: channelPeers,
      catalog: catalogSnapshot,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getByTestId('schedule-empty')).toBeInTheDocument())
    await waitFor(() => expect(calls.some((call) => call.command === 'catalog_snapshot')).toBe(true))
    await user.click(screen.getByTestId('schedule-new'))
    const dialog = await screen.findByRole('dialog', { name: '新建定时任务' })
    await waitFor(() => expect(within(dialog).getByLabelText('执行 Bot')).toHaveValue('agent-1'))
    await user.type(within(dialog).getByLabelText('任务名称'), '钉钉汇报')
    await user.type(within(dialog).getByLabelText('执行指令'), '汇总今天')
    await user.selectOptions(within(dialog).getByLabelText('输出位置'), 'im')
    const channelSelect = within(dialog).getByLabelText('渠道')
    await waitFor(() =>
      expect(within(channelSelect).getByRole('option', { name: '值班渠道' })).toBeInTheDocument(),
    )
    expect(within(channelSelect).queryByRole('option', { name: '停用渠道' })).toBeNull()
    expect(within(channelSelect).queryByRole('option', { name: '未连接渠道' })).toBeNull()

    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    expect(within(dialog).getByRole('alert')).toHaveTextContent('请选择 IM 渠道')

    await user.selectOptions(channelSelect, 'ch_1')
    const peerSelect = within(dialog).getByLabelText('接收人')
    await waitFor(() =>
      expect(within(peerSelect).getByRole('option', { name: '张三' })).toBeInTheDocument(),
    )
    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    expect(within(dialog).getByRole('alert')).toHaveTextContent('请选择接收人')

    await user.selectOptions(peerSelect, 'staff-1')
    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    await waitFor(() => expect(calls.some((call) => call.command === 'schedule_save')).toBe(true))
    const save = calls.find((call) => call.command === 'schedule_save')
    expect(save?.args?.draft).toMatchObject({
      name: '钉钉汇报',
      agentId: 'agent-1',
      outputTarget: 'im',
      channelId: 'ch_1',
      channelPeerKey: 'staff-1',
    })
    expect(calls.some((call) => call.command === 'channels_overview')).toBe(true)
    expect(
      calls.some((call) => call.command === 'channel_peers' && call.args?.id === 'ch_1'),
    ).toBe(true)
  })

  it('selects allowlisted placeholder peers without a prior chat', async () => {
    const user = userEvent.setup()
    const allowlistPeers = {
      ch_1: [
        {
          peerKey: 'staff-1',
          peerKind: 'direct',
          peerName: '张三',
          sessionId: 'sess-1',
          lastActiveAt: '2026-12-23T10:05:00Z',
        },
        {
          peerKey: 'staff-2',
          peerKind: 'direct',
          peerName: '',
          sessionId: '',
          lastActiveAt: '',
        },
        {
          peerKey: 'cid-1',
          peerKind: 'group',
          peerName: '研发群',
          sessionId: '',
          lastActiveAt: '',
        },
      ],
    }
    const calls = installHost(async () => emptyView, {
      channelsOverview: channelOverview,
      peers: allowlistPeers,
      catalog: catalogSnapshot,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getByTestId('schedule-empty')).toBeInTheDocument())
    await waitFor(() => expect(calls.some((call) => call.command === 'catalog_snapshot')).toBe(true))
    await user.click(screen.getByTestId('schedule-new'))
    const dialog = await screen.findByRole('dialog', { name: '新建定时任务' })
    await waitFor(() => expect(within(dialog).getByLabelText('执行 Bot')).toHaveValue('agent-1'))
    await user.type(within(dialog).getByLabelText('任务名称'), '白名单通知')
    await user.type(within(dialog).getByLabelText('执行指令'), '汇总今天')

    await user.selectOptions(within(dialog).getByLabelText('输出位置'), 'im')
    await user.selectOptions(within(dialog).getByLabelText('渠道'), 'ch_1')
    const recipient = within(dialog).getByLabelText('接收人')
    await waitFor(() =>
      expect(within(recipient).getByRole('option', { name: 'staff-2（白名单）' })).toBeInTheDocument(),
    )
    expect(within(recipient).getByRole('option', { name: '张三' })).toBeInTheDocument()
    await user.selectOptions(recipient, 'staff-2')

    const notifyChannel = within(dialog).getByLabelText('通知渠道')
    await user.selectOptions(notifyChannel, 'ch_1')
    const notifyPeer = within(dialog).getByLabelText('通知接收人')
    await waitFor(() =>
      expect(within(notifyPeer).getByRole('option', { name: '研发群（白名单）' })).toBeInTheDocument(),
    )
    await user.selectOptions(notifyPeer, 'cid-1')
    expect(within(dialog).getByTestId('schedule-allowlist-hint')).toHaveTextContent(
      '白名单里的用户和群无需先聊过天，可直接选为接收人。',
    )

    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    await waitFor(() => expect(calls.some((call) => call.command === 'schedule_save')).toBe(true))
    const save = calls.find((call) => call.command === 'schedule_save')
    expect(save?.args?.draft).toMatchObject({
      outputTarget: 'im',
      channelId: 'ch_1',
      channelPeerKey: 'staff-2',
      notifyChannelId: 'ch_1',
      notifyChannelPeerKey: 'cid-1',
    })
  })

  it('shows the updated empty-recipient copy when the allowlist has no peers', async () => {
    const user = userEvent.setup()
    const noPeers = { ...channelPeers, ch_1: [] }
    installHost(async () => emptyView, {
      channelsOverview: channelOverview,
      peers: noPeers,
      catalog: catalogSnapshot,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getByTestId('schedule-empty')).toBeInTheDocument())
    await user.click(screen.getByTestId('schedule-new'))
    const dialog = await screen.findByRole('dialog', { name: '新建定时任务' })
    await user.selectOptions(within(dialog).getByLabelText('通知渠道'), 'ch_1')
    const notifyPeer = within(dialog).getByLabelText('通知接收人')
    await waitFor(() =>
      expect(within(notifyPeer).getByRole('option', { name: '该渠道白名单里还没有可选接收人' })).toBeInTheDocument(),
    )
  })

  it('shows the IM channel and peer names in the schedule detail', async () => {
    const imView: ScheduleView = {
      ...emptyView,
      schedules: [
        {
          ...view.schedules[0],
          outputTarget: 'im',
          channelId: 'ch_1',
          channelPeerKey: 'staff-1',
        },
      ],
      stats: {
        ...emptyView.stats,
        total: 1,
        enabled: 1,
        nextRunAt: '2026-11-24T01:00:00Z',
      },
    }
    const calls = installHost(async () => imView, {
      channelsOverview: channelOverview,
      peers: channelPeers,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const detail = screen.getByTestId('schedule-detail')
    await waitFor(() => expect(within(detail).getByTestId('schedule-im-channel')).toHaveTextContent('值班渠道'))
    expect(within(detail).getByTestId('schedule-im-peer')).toHaveTextContent('张三')
    expect(within(detail).getByTestId('schedule-im-channel')).toHaveTextContent('渠道')
    expect(within(detail).getByTestId('schedule-im-peer')).toHaveTextContent('接收人')
    expect(calls.some((call) => call.command === 'channels_overview')).toBe(true)
    expect(
      calls.some((call) => call.command === 'channel_peers' && call.args?.id === 'ch_1'),
    ).toBe(true)
  })

  it('submits an independent notify target with schedule_save', async () => {
    const user = userEvent.setup()
    const calls = installHost(async () => emptyView, {
      channelsOverview: channelOverview,
      peers: channelPeers,
      catalog: catalogSnapshot,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getByTestId('schedule-empty')).toBeInTheDocument())
    await waitFor(() => expect(calls.some((call) => call.command === 'catalog_snapshot')).toBe(true))
    await user.click(screen.getByTestId('schedule-new'))
    const dialog = await screen.findByRole('dialog', { name: '新建定时任务' })
    await waitFor(() => expect(within(dialog).getByLabelText('执行 Bot')).toHaveValue('agent-1'))
    await user.type(within(dialog).getByLabelText('任务名称'), '独立通知')
    await user.type(within(dialog).getByLabelText('执行指令'), '汇总今天')

    // Output stays library while the notify target is independent.
    expect(within(dialog).getByLabelText('输出位置')).toHaveValue('library')
    const notifyChannel = within(dialog).getByLabelText('通知渠道')
    await waitFor(() =>
      expect(within(notifyChannel).getByRole('option', { name: '值班渠道' })).toBeInTheDocument(),
    )
    expect(within(notifyChannel).getByRole('option', { name: '不通知' })).toBeInTheDocument()
    expect(within(notifyChannel).queryByRole('option', { name: '停用渠道' })).toBeNull()
    expect(within(notifyChannel).queryByRole('option', { name: '未连接渠道' })).toBeNull()

    await user.selectOptions(notifyChannel, 'ch_1')
    const notifyPeer = within(dialog).getByLabelText('通知接收人')
    await waitFor(() =>
      expect(within(notifyPeer).getByRole('option', { name: '张三' })).toBeInTheDocument(),
    )
    await user.selectOptions(notifyPeer, 'staff-1')
    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    await waitFor(() => expect(calls.some((call) => call.command === 'schedule_save')).toBe(true))
    const save = calls.find((call) => call.command === 'schedule_save')
    expect(save?.args?.draft).toMatchObject({
      name: '独立通知',
      outputTarget: 'library',
      channelId: '',
      channelPeerKey: '',
      notifyChannelId: 'ch_1',
      notifyChannelPeerKey: 'staff-1',
    })
  })

  it('shows a clear hint when no DingTalk channel is connected', async () => {
    const user = userEvent.setup()
    const disconnected = {
      ...channelOverview,
      channels: channelOverview.channels.filter((channel) => channel.id !== 'ch_1'),
    }
    installHost(async () => emptyView, {
      channelsOverview: disconnected,
      peers: channelPeers,
      catalog: catalogSnapshot,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getByTestId('schedule-empty')).toBeInTheDocument())
    await user.click(screen.getByTestId('schedule-new'))
    const dialog = await screen.findByRole('dialog', { name: '新建定时任务' })
    const noChannelsHint = await within(dialog).findByTestId('schedule-no-connected-channels')
    expect(noChannelsHint).toHaveTextContent('没有已连接的钉钉渠道，请先在渠道页配置并连接')
    expect(noChannelsHint).toHaveClass('sc-field-hint')
    expect(noChannelsHint.parentElement).toContainElement(within(dialog).getByLabelText('通知渠道'))
    await user.selectOptions(within(dialog).getByLabelText('输出位置'), 'im')
    const channelSelect = within(dialog).getByLabelText('渠道')
    expect(channelSelect).toHaveTextContent('没有已连接的钉钉渠道，请先在渠道页配置并连接')
    expect(within(channelSelect).queryByRole('option', { name: '停用渠道' })).toBeNull()
    expect(within(channelSelect).queryByRole('option', { name: '未连接渠道' })).toBeNull()
    const notifyChannel = within(dialog).getByLabelText('通知渠道')
    expect(within(notifyChannel).getAllByRole('option')).toHaveLength(1)
    expect(within(notifyChannel).getByRole('option', { name: '不通知' })).toBeInTheDocument()
  })

  it('shows notify channel and recipient names in the schedule detail', async () => {
    const notifyView: ScheduleView = {
      ...emptyView,
      schedules: [
        {
          ...view.schedules[0],
          outputTarget: 'library',
          notifyChannelId: 'ch_1',
          notifyChannelPeerKey: 'staff-1',
        },
      ],
      stats: {
        ...emptyView.stats,
        total: 1,
        enabled: 1,
        nextRunAt: '2026-11-24T01:00:00Z',
      },
    }
    installHost(async () => notifyView, {
      channelsOverview: channelOverview,
      peers: channelPeers,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const detail = screen.getByTestId('schedule-detail')
    await waitFor(() =>
      expect(within(detail).getByTestId('schedule-notify-channel')).toHaveTextContent('值班渠道'),
    )
    expect(within(detail).getByTestId('schedule-notify-channel')).toHaveTextContent('通知渠道')
    expect(within(detail).getByTestId('schedule-notify-peer')).toHaveTextContent('张三')
    expect(within(detail).getByTestId('schedule-notify-peer')).toHaveTextContent('通知接收人')
    expect(within(detail).queryByTestId('schedule-notify-none')).toBeNull()
  })

  it('keeps an unavailable notify target visible when editing a schedule', async () => {
    const user = userEvent.setup()
    const oldTargetView: ScheduleView = {
      ...emptyView,
      schedules: [
        {
          ...view.schedules[0],
          outputTarget: 'library',
          notifyChannelId: 'ch_old',
          notifyChannelPeerKey: 'staff-old',
        },
      ],
      stats: {
        ...emptyView.stats,
        total: 1,
        enabled: 1,
        nextRunAt: '2026-11-24T01:00:00Z',
      },
    }
    const overview = {
      ...channelOverview,
      channels: [
        ...channelOverview.channels,
        {
          ...channelOverview.channels[1],
          id: 'ch_old',
          name: '旧通知渠道',
        },
      ],
    }
    const calls = installHost(async () => oldTargetView, {
      channelsOverview: overview,
      peers: channelPeers,
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    await user.click(screen.getByRole('button', { name: '编辑配置' }))
    const dialog = await screen.findByRole('dialog', { name: '编辑定时任务' })
    const notifyChannel = within(dialog).getByLabelText('通知渠道')
    await waitFor(() =>
      expect(within(notifyChannel).getByRole('option', { name: '旧通知渠道' })).toBeInTheDocument(),
    )
    expect(notifyChannel).toHaveValue('ch_old')
    expect(within(dialog).getByLabelText('通知接收人')).toHaveValue('staff-old')
    expect(within(dialog).getByLabelText('通知接收人')).toHaveTextContent('staff-old')

    await user.click(within(dialog).getByRole('button', { name: '保存修改' }))
    await waitFor(() => expect(calls.some((call) => call.command === 'schedule_save')).toBe(true))
    const save = calls.find((call) => call.command === 'schedule_save')
    expect(save?.args?.draft).toMatchObject({
      notifyChannelId: 'ch_old',
      notifyChannelPeerKey: 'staff-old',
    })
  })
})

describe('schedule dialog hints', () => {
  it('computes the next run from the current cron and shows invalid and no-match states', async () => {
    const fixedNow = new Date('2026-12-25T00:30:00Z')
    vi.useFakeTimers({ toFake: ['Date'] })
    vi.setSystemTime(fixedNow)
    const user = userEvent.setup()
    render(
      <MemoryRouter initialEntries={['/?sample=schedules']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await user.click(screen.getByTestId('schedule-new'))
    const dialog = screen.getByRole('dialog', { name: '新建定时任务' })
    const cronInput = within(dialog).getByLabelText('计划（cron）')
    const hint = within(dialog).getByTestId('schedule-cron-hint')
    expect(hint).toHaveClass('sc-field-hint')
    expect(hint.parentElement).toContainElement(cronInput)

    const weekday = nextCronRun('0 9 * * 1-5', fixedNow, utcOffsetMinutes())
    expect(weekday).not.toBeNull()
    expect(hint).toHaveTextContent(
      `分 时 日 月 周 · 下次运行：${formatNextRun(weekday as Date, 'zh-CN')}`,
    )
    expect(hint).not.toHaveTextContent('明天 09:00')

    await user.clear(cronInput)
    await user.type(cronInput, '*/15 * * * *')
    const every15 = nextCronRun('*/15 * * * *', fixedNow, utcOffsetMinutes())
    expect(every15).not.toBeNull()
    expect(hint).toHaveTextContent(
      `分 时 日 月 周 · 下次运行：${formatNextRun(every15 as Date, 'zh-CN')}`,
    )
    expect(hint).not.toHaveTextContent('明天 09:00')

    await user.clear(cronInput)
    await user.type(cronInput, '0 9 *')
    expect(hint).toHaveTextContent('分 时 日 月 周 · cron 表达式无效')

    await user.clear(cronInput)
    await user.type(cronInput, '0 4 31 2 *')
    expect(hint).toHaveTextContent('分 时 日 月 周 · 没有匹配的运行时间')
  })

  it('shows paused instead of a next run when editing a paused schedule', async () => {
    const pausedView: ScheduleView = {
      ...view,
      schedules: [{ ...view.schedules[0], enabled: false }],
      stats: { ...view.stats, enabled: 0 },
    }
    installHost(async () => pausedView)
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: '编辑配置' }))
    const dialog = await screen.findByRole('dialog', { name: '编辑定时任务' })
    expect(within(dialog).getByTestId('schedule-cron-hint')).toHaveTextContent('分 时 日 月 周 · 已暂停')
  })

  it('does not claim there are no connected channels when an existing notify channel is selected', async () => {
    const oldTargetView: ScheduleView = {
      ...emptyView,
      schedules: [
        {
          ...view.schedules[0],
          outputTarget: 'library',
          notifyChannelId: 'ch_old',
          notifyChannelPeerKey: 'staff-old',
        },
      ],
      stats: {
        ...emptyView.stats,
        total: 1,
        enabled: 1,
        nextRunAt: '2026-11-24T01:00:00Z',
      },
    }
    const disconnected = {
      ...channelOverview,
      channels: channelOverview.channels.filter((channel) => channel.id !== 'ch_1'),
    }
    installHost(async () => oldTargetView, {
      channelsOverview: disconnected,
      peers: { ...channelPeers, ch_old: [] },
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: '编辑配置' }))
    const dialog = await screen.findByRole('dialog', { name: '编辑定时任务' })
    const notifyChannel = within(dialog).getByLabelText('通知渠道')
    await waitFor(() => expect(notifyChannel).toHaveValue('ch_old'))
    expect(within(dialog).queryByTestId('schedule-no-connected-channels')).toBeNull()
    expect(
      within(dialog).queryByText('没有已连接的钉钉渠道，请先在渠道页配置并连接'),
    ).toBeNull()
    const hint = within(dialog).getByTestId('schedule-allowlist-hint')
    expect(hint).toHaveClass('sc-field-hint')
    expect(hint).toHaveClass('sc-field-full')
    expect(hint.parentElement).toContainElement(notifyChannel)
  })

  it('does not claim there are no connected channels when an existing IM channel is selected', async () => {
    const oldImView: ScheduleView = {
      ...emptyView,
      schedules: [
        {
          ...view.schedules[0],
          outputTarget: 'im',
          channelId: 'ch_old',
          channelPeerKey: 'staff-old',
        },
      ],
      stats: {
        ...emptyView.stats,
        total: 1,
        enabled: 1,
        nextRunAt: '2026-11-24T01:00:00Z',
      },
    }
    const disconnected = {
      ...channelOverview,
      channels: channelOverview.channels.filter((channel) => channel.id !== 'ch_1'),
    }
    installHost(async () => oldImView, {
      channelsOverview: disconnected,
      peers: { ...channelPeers, ch_old: [] },
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: '编辑配置' }))
    const dialog = await screen.findByRole('dialog', { name: '编辑定时任务' })
    const channelSelect = within(dialog).getByLabelText('渠道')
    await waitFor(() => expect(channelSelect).toHaveValue('ch_old'))
    expect(within(dialog).queryByTestId('schedule-no-connected-channels')).toBeNull()
    expect(
      within(dialog).queryByText('没有已连接的钉钉渠道，请先在渠道页配置并连接'),
    ).toBeNull()
  })
})

describe('empty schedules copy', () => {
  it('gives the three cards three different messages', async () => {
    installHost(async () => emptyView)
    renderSchedules()
    await waitFor(() => expect(screen.getByTestId('schedule-empty')).toBeInTheDocument())

    const list = screen.getByTestId('schedule-empty')
    const detail = screen.getByTestId('schedule-detail-empty')
    const trend = screen.getByTestId('schedule-trend')

    expect(list).toHaveTextContent('尚未接入定时任务')
    expect(detail).toHaveTextContent('还没有运行记录')
    expect(detail).toHaveTextContent('任务第一次跑完后，这里会显示每次的计划、执行与结果。')
    // The run panel explains runs; whether any schedule exists at all is the
    // list card's story, and it keeps the invitation to create the first one.
    expect(detail).not.toHaveTextContent('尚未接入定时任务')
    expect(trend).toHaveTextContent('尚无运行记录。')

    const headlines = [
      within(list).getByText('尚未接入定时任务').textContent,
      within(detail).getByText('还没有运行记录').textContent,
      within(trend).getByText('尚无运行记录。').textContent,
    ]
    expect(new Set(headlines).size).toBe(3)
  })

  it('pairs every one of those sentences in English', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    installHost(async () => emptyView)
    renderSchedules()
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByTestId('schedule-empty')).toHaveTextContent('No schedules connected yet')
    expect(screen.getByTestId('schedule-detail-empty')).toHaveTextContent('No runs yet')
    expect(screen.getByTestId('schedule-detail-empty')).toHaveTextContent(
      "Once a task runs for the first time, each run's plan, execution and result show up here.",
    )
    expect(screen.getByTestId('schedule-trend')).toHaveTextContent('No runs recorded yet.')
  })

  it('reads a task that has never run as a task without runs', async () => {
    installHost(async () => neverRunView)
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    // A task exists, so the panel describes it; only its run list is empty.
    expect(screen.queryByTestId('schedule-detail-empty')).toBeNull()
    const runs = within(screen.getByTestId('schedule-detail')).getByTestId('schedule-runs')
    expect(runs).toHaveTextContent('还没有运行记录')
    expect(screen.getByTestId('schedule-trend')).toHaveTextContent('尚无运行记录。')
  })
})

describe('live schedule calendar', () => {
  it('renders month marks and the selected-day timeline from schedule_calendar', async () => {
    const calls = installHost(undefined, { calendar: ({ month, day }) => calendarFixture(month, day) })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const month = localMonthKey()
    const today = localDayKey()
    const selected = await screen.findByTestId(`schedule-calendar-day-${today}`)
    await waitFor(() => expect(selected).toHaveAttribute('aria-pressed', 'true'))
    expect(selected).toHaveAttribute('data-selected', 'true')
    expect(selected).toHaveTextContent('4')
    expect(within(selected).getByTestId('schedule-calendar-failed-mark')).toBeInTheDocument()
    expect(within(selected).getByTestId('schedule-calendar-running-mark')).toBeInTheDocument()

    const initial = calls.find((call) => call.command === 'schedule_calendar')
    expect(initial?.args).toMatchObject({
      month,
      day: today,
      utcOffsetMinutes: utcOffsetMinutes(),
    })

    await waitFor(() => expect(screen.getAllByTestId('schedule-calendar-run')).toHaveLength(4))
    const runs = screen.getByTestId('schedule-calendar-runs')
    expect(runs).toHaveTextContent(LONG_NAME)
    expect(within(runs).getByText('成功')).toBeInTheDocument()
    expect(within(runs).getByText('失败')).toBeInTheDocument()
    expect(within(runs).getByText('运行中')).toBeInTheDocument()
    expect(within(runs).getByText('跳过')).toBeInTheDocument()
    expect(within(runs).getByText('1m42s')).toBeInTheDocument()
    expect(within(runs).getByText('1m08s')).toBeInTheDocument()
    expect(within(runs).getByText('09:05')).toBeInTheDocument()
    const reason = within(runs).getByText('runtime exited 1')
    expect(reason).toHaveAttribute('title', 'runtime exited 1')
    expect(runs.querySelector('.sc-timeline-item.is-running')).not.toBeNull()
  })

  it('updates the selected day and timeline when a date is clicked', async () => {
    const user = userEvent.setup()
    const calls = installHost(undefined, { calendar: ({ month, day }) => calendarFixture(month, day) })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-calendar-run')).toHaveLength(4))
    const month = localMonthKey()
    const today = localDayKey()
    const target = ['15', '16', '17']
      .map((date) => `${month}-${date}`)
      .find((day) => day !== today) as string

    await user.click(screen.getByTestId(`schedule-calendar-day-${target}`))
    await waitFor(() =>
      expect(
        calls.some((call) => call.command === 'schedule_calendar' && call.args?.day === target),
      ).toBe(true),
    )
    expect(screen.getByTestId(`schedule-calendar-day-${target}`)).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByTestId(`schedule-calendar-day-${today}`)).toHaveAttribute('aria-pressed', 'false')
    await waitFor(() =>
      expect(screen.getByTestId('schedule-calendar-selected')).toHaveTextContent(
        formatDayHeading(target, 'zh-CN'),
      ),
    )
    expect(screen.getAllByTestId('schedule-calendar-run')).toHaveLength(4)
  })

  it('requests the right month, day and offset when navigating months', async () => {
    const user = userEvent.setup()
    const calls = installHost(undefined, { calendar: ({ month, day }) => calendarFixture(month, day) })
    renderSchedules()
    await waitFor(() =>
      expect(calls.filter((call) => call.command === 'schedule_calendar')).toHaveLength(1),
    )
    const month = localMonthKey()
    const today = localDayKey()
    const next = shiftMonth(month, 1)

    await user.click(screen.getByTestId('schedule-calendar-next'))
    await waitFor(() => {
      const latest = calls.filter((call) => call.command === 'schedule_calendar').at(-1)
      expect(latest?.args).toMatchObject({
        month: next,
        day: `${next}-01`,
        utcOffsetMinutes: utcOffsetMinutes(),
      })
    })
    expect(screen.getByTestId(`schedule-calendar-day-${next}-01`)).toHaveAttribute('aria-pressed', 'true')

    await user.click(screen.getByTestId('schedule-calendar-prev'))
    await waitFor(() => {
      const latest = calls.filter((call) => call.command === 'schedule_calendar').at(-1)
      expect(latest?.args).toMatchObject({
        month,
        day: today,
        utcOffsetMinutes: utcOffsetMinutes(),
      })
    })
    expect(screen.getByTestId(`schedule-calendar-day-${today}`)).toHaveAttribute('aria-pressed', 'true')

    await user.click(screen.getByTestId('schedule-calendar-next'))
    await user.click(screen.getByTestId('schedule-calendar-today'))
    await waitFor(() => {
      const latest = calls.filter((call) => call.command === 'schedule_calendar').at(-1)
      expect(latest?.args).toMatchObject({
        month,
        day: today,
        utcOffsetMinutes: utcOffsetMinutes(),
      })
    })
  })

  it('shows a light loading state and ignores stale calendar responses', async () => {
    const user = userEvent.setup()
    const month = localMonthKey()
    const today = localDayKey()
    const [dayA, dayB] = ['10', '11', '12']
      .map((date) => `${month}-${date}`)
      .filter((day) => day !== today)
    let resolveSlow: (value: unknown) => void = () => undefined
    installHost(undefined, {
      calendar: ({ month: m, day }) => {
        if (day === dayA) {
          return new Promise((resolve) => {
            resolveSlow = resolve
          })
        }
        return calendarFixture(m, day, { nameSuffix: day === dayB ? 'DAY-B' : 'INITIAL' })
      },
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    await waitFor(() => expect(screen.getAllByTestId('schedule-calendar-run')).toHaveLength(4))

    await user.click(screen.getByTestId(`schedule-calendar-day-${dayA}`))
    expect(screen.getByTestId('schedule-calendar-loading')).toBeInTheDocument()
    expect(screen.queryAllByTestId('schedule-calendar-run')).toHaveLength(0)
    await user.click(screen.getByTestId(`schedule-calendar-day-${dayB}`))
    await waitFor(() => expect(screen.getByTestId('schedule-calendar-runs')).toHaveTextContent('DAY-B'))
    expect(screen.getByTestId('schedule-calendar-selected')).toHaveTextContent(
      formatDayHeading(dayB, 'zh-CN'),
    )

    await act(async () => {
      resolveSlow(calendarFixture(month, dayA, { nameSuffix: 'DAY-A' }))
    })
    expect(screen.getByTestId('schedule-calendar-selected')).toHaveTextContent(
      formatDayHeading(dayB, 'zh-CN'),
    )
    expect(screen.getByTestId('schedule-calendar-runs')).toHaveTextContent('DAY-B')
    expect(screen.getByTestId('schedule-calendar-runs')).not.toHaveTextContent('DAY-A')
  })

  it('keeps the calendar panel with an empty timeline and no tasks', async () => {
    installHost(async () => emptyView)
    renderSchedules()
    await waitFor(() => expect(screen.getByTestId('schedule-empty')).toBeInTheDocument())
    expect(screen.getByTestId('schedule-calendar')).toBeInTheDocument()
    const emptyTimeline = await screen.findByTestId('schedule-calendar-timeline-empty')
    expect(emptyTimeline).toHaveTextContent('这一天没有运行')
    expect(screen.queryAllByTestId('schedule-calendar-run')).toHaveLength(0)
  })

  it('shows a calendar error without crashing the rest of the page', async () => {
    installHost(async () => view, {
      calendar: async () => {
        throw new Error('calendar exploded')
      },
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const error = await screen.findByTestId('schedule-calendar-error')
    expect(error).toHaveTextContent('日历读取失败')
    expect(error).toHaveTextContent('calendar exploded')
    expect(screen.getByTestId('schedule-calendar')).toBeInTheDocument()
    expect(screen.getByTestId('schedule-calendar-timeline-empty')).toBeInTheDocument()
    expect(screen.getAllByTestId('schedule-row')).toHaveLength(1)
  })

  it('reloads overview and calendar together on SCHEDULE_EVENT', async () => {
    const calls = installHost(undefined, { calendar: ({ month, day }) => calendarFixture(month, day) })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    await waitFor(() =>
      expect(calls.some((call) => call.command === 'plugin:event|listen' && call.args?.event === SCHEDULE_EVENT)).toBe(true),
    )
    const beforeOverview = calls.filter((call) => call.command === 'schedule_overview').length
    const beforeCalendar = calls.filter((call) => call.command === 'schedule_calendar').length

    await act(async () => {
      ;(calls as unknown as { emitHostEvent: (event: string, payload?: unknown) => void }).emitHostEvent(
        SCHEDULE_EVENT,
        {},
      )
    })
    await waitFor(() =>
      expect(calls.filter((call) => call.command === 'schedule_calendar').length).toBeGreaterThan(
        beforeCalendar,
      ),
    )
    await waitFor(() =>
      expect(calls.filter((call) => call.command === 'schedule_overview').length).toBeGreaterThan(
        beforeOverview,
      ),
    )
  })
})

describe('schedule dashboard layout', () => {
  it('keeps a single task list full-width above the summary row and calendar', async () => {
    installHost()
    const { container } = renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const list = screen.getByTestId('schedule-list')
    const grid = screen.getByTestId('schedule-summary-grid')
    const detail = screen.getByTestId('schedule-detail')
    const trend = screen.getByTestId('schedule-trend')
    const calendar = screen.getByTestId('schedule-calendar')

    expect(list.compareDocumentPosition(grid) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(grid.contains(list)).toBe(false)
    expect(grid.children).toHaveLength(2)
    expect(grid.children[0]).toBe(detail)
    expect(grid.children[1]).toBe(trend)
    expect(grid.compareDocumentPosition(calendar) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(container.querySelector('.sc-split, .sc-stack')).toBeNull()

    const wrap = list.querySelector('.sc-table-wrap')
    expect(wrap).not.toBeNull()
    expect(wrap).toContainElement(screen.getByTestId('schedule-row'))
  })

  it('keeps many schedules in one bounded wrapper while detail, trend and calendar stay stable', async () => {
    const user = userEvent.setup()
    const manyView: ScheduleView = {
      ...view,
      schedules: Array.from({ length: 12 }, (_, index) => ({
        ...view.schedules[0],
        id: `sch-${index + 1}`,
        name: `巡检任务 ${String(index + 1).padStart(2, '0')}`,
        agentId: index % 2 === 0 ? 'agent-1' : 'agent-2',
        agentName: index % 2 === 0 ? '文档助手' : '安全审计',
        prompt: `第 ${index + 1} 条巡检任务的说明。`,
      })),
      stats: {
        ...view.stats,
        total: 12,
        enabled: 12,
      },
    }
    installHost(async () => manyView, {
      calendar: ({ month, day }) => calendarFixture(month, day),
    })
    renderSchedules()
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(12))

    const list = screen.getByTestId('schedule-list')
    const wrap = list.querySelector('.sc-table-wrap')
    expect(wrap).not.toBeNull()
    expect(wrap?.querySelectorAll('[data-testid="schedule-row"]')).toHaveLength(12)
    expect(wrap).toContainElement(screen.getAllByTestId('schedule-row')[11])

    const grid = screen.getByTestId('schedule-summary-grid')
    expect(grid).toContainElement(screen.getByTestId('schedule-detail'))
    expect(grid).toContainElement(screen.getByTestId('schedule-trend'))
    expect(grid.compareDocumentPosition(screen.getByTestId('schedule-calendar')) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()

    await user.click(screen.getAllByTestId('schedule-row')[8])
    expect(screen.getByTestId('schedule-detail')).toHaveTextContent('巡检任务 09')
    expect(screen.getByTestId('schedule-detail')).toHaveTextContent('文档助手')

    await user.type(screen.getByTestId('schedule-search'), '巡检任务 09')
    expect(screen.getAllByTestId('schedule-row')).toHaveLength(1)
    expect(screen.getAllByTestId('schedule-row')[0]).toHaveAttribute('data-schedule', 'sch-9')
    expect(screen.getByTestId('schedule-summary-grid')).toContainElement(screen.getByTestId('schedule-detail'))
    expect(screen.getByTestId('schedule-trend')).toBeInTheDocument()
    expect(screen.getByTestId('schedule-calendar')).toBeInTheDocument()
  })
})
