import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { ScheduleView } from '../client'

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

function installHost(run: () => Promise<unknown> = async () => view) {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      if (command === 'schedule_overview') return run()
      if (command === 'schedule_toggle') return { ...view.schedules[0], enabled: false }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

function renderSchedules() {
  return render(
    <MemoryRouter initialEntries={['/schedules']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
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
