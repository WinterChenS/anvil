import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import { formatDayHeading, localDayKey, localMonthKey, monthDays, monthTitle, shiftMonth } from '../calendar'

function renderAt(url: string) {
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
  delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
})

describe('schedules normal entry', () => {
  it('renders zero statistics, no tasks and disabled actions', () => {
    renderAt('/schedules')
    expect(screen.getByTestId('schedules-page')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: '定时任务' })).toBeInTheDocument()
    expect(screen.getAllByTestId(/^schedule-stat-/)).toHaveLength(4)
    expect(screen.getByTestId('schedule-stat-enabled')).toHaveTextContent('0')
    expect(screen.getByTestId('schedule-stat-today')).toHaveTextContent('0')
    expect(screen.getByTestId('schedule-stat-success')).toHaveTextContent('—')
    expect(screen.getByTestId('schedule-stat-duration')).toHaveTextContent('—')
    expect(screen.getByTestId('schedule-empty')).toHaveTextContent('尚未接入定时任务')
    // The right-hand panel is the run record, so it says nothing about
    // whether schedules exist at all (see the copy test in schedulesLive).
    expect(screen.getByTestId('schedule-detail-empty')).toHaveTextContent('还没有运行记录')
    expect(screen.getByRole('button', { name: '全部暂停' })).toBeDisabled()
    expect(screen.getByRole('button', { name: '新建任务' })).toBeDisabled()
    expect(screen.queryByTestId('schedule-row')).toBeNull()
    for (const fixture of ['每日站会纪要汇总', '6m08s', '98.2%', '0 9 * * 1-5']) {
      expect(screen.queryByText(fixture), `fixture ${fixture}`).toBeNull()
    }
  })

  it('stays empty in English', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    renderAt('/schedules')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByRole('heading', { name: 'Schedules' })).toBeInTheDocument()
    expect(screen.getByTestId('schedule-empty')).toHaveTextContent('No schedules connected yet')
    expect(screen.getByRole('button', { name: 'New schedule' })).toBeDisabled()
  })
})

describe('schedules sample entry', () => {
  it('renders the statistics, six task rows and the selected task detail', () => {
    renderAt('/?sample=schedules')
    expect(screen.getByTestId('sample-banner')).toHaveTextContent('原型样例数据')
    expect(screen.getByTestId('schedule-stat-enabled')).toHaveTextContent('5')
    expect(screen.getByTestId('schedule-stat-today')).toHaveTextContent('11')
    expect(screen.getByTestId('schedule-stat-success')).toHaveTextContent('98.2%')
    expect(screen.getByTestId('schedule-stat-duration')).toHaveTextContent('1m52s')
    const rows = screen.getAllByTestId('schedule-row')
    expect(rows).toHaveLength(6)
    expect(rows[0]).toHaveTextContent('每日站会纪要汇总')
    expect(rows[0]).toHaveTextContent('0 9 * * 1-5')
    expect(rows[0]).toHaveTextContent('文档助手')
    expect(rows[0]).toHaveTextContent('claude-haiku-4.5')
    expect(rows[0]).toHaveTextContent('成功')
    expect(rows[1]).toHaveTextContent('待运行')
    expect(rows[4]).toHaveTextContent('部分失败')
    const detail = screen.getByTestId('schedule-detail')
    expect(detail).toHaveTextContent('每日站会纪要汇总')
    expect(detail).toHaveTextContent('读取「产品/站会」下今天的三份会议记录')
    expect(detail).toHaveTextContent('资源库 / 会议纪要')
    expect(within(detail).getAllByTestId('schedule-runs')).toHaveLength(1)
    expect(detail).toHaveTextContent('今天 09:00')
    expect(screen.getByTestId('schedule-trend')).toHaveTextContent('近 7 日运行')
  })

  it('switches the detail when another row is selected', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=schedules')
    await user.click(screen.getAllByTestId('schedule-row')[1])
    const detail = screen.getByTestId('schedule-detail')
    expect(detail).toHaveTextContent('依赖漏洞扫描')
    expect(detail).toHaveTextContent('安全审计')
    expect(detail).toHaveTextContent('完全控制')
    expect(detail).toHaveTextContent('OSV')
    expect(within(detail).getByText('失败')).toBeInTheDocument()
  })

  it('filters by task name, agent and state', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=schedules')
    const search = screen.getByTestId('schedule-search')
    await user.type(search, '漏洞')
    expect(screen.getAllByTestId('schedule-row')).toHaveLength(1)
    await user.clear(search)
    await user.selectOptions(screen.getByLabelText('执行 Bot'), '研究员')
    expect(screen.getAllByTestId('schedule-row')).toHaveLength(1)
    await user.selectOptions(screen.getByLabelText('执行 Bot'), 'all')
    await user.selectOptions(screen.getByLabelText('状态'), 'paused')
    expect(screen.getAllByTestId('schedule-row')).toHaveLength(1)
    expect(screen.getByTestId('schedule-row')).toHaveTextContent('会话产出归档')
    await user.selectOptions(screen.getByLabelText('状态'), 'failed')
    expect(screen.getAllByTestId('schedule-row')).toHaveLength(2)
  })

  it('flips a task switch and reports that it is only a sample', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=schedules')
    const toggle = screen.getAllByRole('switch')[0]
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect(screen.getByTestId('schedule-notice')).toHaveTextContent('样例模式：每日站会纪要汇总 的启停未接入')
  })

  it('opens the new-task dialog, validates name and cron, and creates nothing', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=schedules')
    const opener = screen.getByTestId('schedule-new')
    await user.click(opener)
    const dialog = screen.getByRole('dialog', { name: '新建定时任务' })
    expect(within(dialog).getByText('留空时使用 Bot 的默认任务模板。')).toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    expect(within(dialog).getByRole('alert')).toHaveTextContent('请填写任务名称')
    await user.type(within(dialog).getByLabelText('任务名称'), '定价巡检')
    const cron = within(dialog).getByLabelText('计划（cron）')
    await user.clear(cron)
    await user.type(cron, '0 9 *')
    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    expect(within(dialog).getByRole('alert')).toHaveTextContent('请填写 5 段 cron 表达式')
    await user.clear(cron)
    await user.type(cron, '0 9 * * 1-5')
    await user.click(within(dialog).getByRole('button', { name: '创建任务' }))
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '新建定时任务' })).toBeNull())
    expect(screen.getByTestId('schedule-notice')).toHaveTextContent('样例模式：创建任务未接入')

    await user.click(opener)
    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '新建定时任务' })).toBeNull())
    await waitFor(() => expect(document.activeElement).toBe(opener))
  })

  it('offers the IM output in the dialog without calling the host in sample mode', async () => {
    const calls: string[] = []
    ;(window as unknown as { __TAURI_INTERNALS__?: { invoke: (command: string) => Promise<unknown> } }).__TAURI_INTERNALS__ = {
      invoke: async (command: string) => {
        calls.push(command)
        return null
      },
    }
    const user = userEvent.setup()
    renderAt('/?sample=schedules')
    await user.click(screen.getByTestId('schedule-new'))
    const dialog = screen.getByRole('dialog', { name: '新建定时任务' })
    await user.selectOptions(within(dialog).getByLabelText('输出位置'), 'im')
    await waitFor(() => expect(within(dialog).getByLabelText('渠道')).toBeInTheDocument())
    expect(within(dialog).getByLabelText('接收人')).toBeInTheDocument()
    expect(within(dialog).getByLabelText('渠道')).toHaveTextContent('没有已连接的钉钉渠道，请先在渠道页配置并连接')
    expect(calls).not.toContain('channels_overview')
    expect(calls).not.toContain('channel_peers')
  })

  it('translates statistics, table headers and run labels', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    renderAt('/?sample=schedules')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(screen.getByTestId('schedule-stat-enabled')).toHaveTextContent('Enabled')
    expect(screen.getByTestId('schedule-list')).toHaveTextContent('Last run')
    expect(screen.getAllByTestId('schedule-row')[0]).toHaveTextContent('Succeeded')
    expect(screen.getByTestId('schedule-detail')).toHaveTextContent('Run now')
  })

  it('places the full-width list above the summary row and calendar', () => {
    const { container } = renderAt('/?sample=schedules')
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
    expect(wrap?.querySelectorAll('[data-testid="schedule-row"]')).toHaveLength(6)
  })

  it('renders the sample run calendar and selected-day timeline', () => {
    renderAt('/?sample=schedules')
    const panel = screen.getByTestId('schedule-calendar')
    expect(panel).toBeInTheDocument()
    const month = localMonthKey()
    const today = localDayKey()
    const dayButtons = monthDays(month).map((day) => screen.getByTestId(`schedule-calendar-day-${day}`))
    expect(dayButtons).toHaveLength(monthDays(month).length)

    const selected = screen.getByTestId(`schedule-calendar-day-${today}`)
    expect(selected).toHaveAttribute('aria-pressed', 'true')
    expect(selected).toHaveAttribute('data-selected', 'true')
    expect(selected).toHaveTextContent('5')
    expect(within(selected).getByTestId('schedule-calendar-failed-mark')).toBeInTheDocument()
    expect(within(selected).getByTestId('schedule-calendar-running-mark')).toBeInTheDocument()

    expect(screen.getByTestId('schedule-calendar-selected')).toHaveTextContent(
      formatDayHeading(today, 'zh-CN'),
    )
    const runs = screen.getAllByTestId('schedule-calendar-run')
    expect(runs).toHaveLength(5)
    expect(screen.getByTestId('schedule-calendar-runs')).toHaveTextContent('每日站会纪要汇总')
    expect(within(screen.getByTestId('schedule-calendar-runs')).getByText('部分失败')).toBeInTheDocument()
    expect(within(screen.getByTestId('schedule-calendar-runs')).getByText('运行中')).toBeInTheDocument()
    expect(within(screen.getByTestId('schedule-calendar-runs')).getByText('跳过')).toBeInTheDocument()
    expect(screen.getByTestId('schedule-calendar-legend')).toHaveTextContent('有失败')
    expect(screen.getByTestId('schedule-calendar-legend')).toHaveTextContent('少')
  })

  it('switches sample months and days locally without calling the host', async () => {
    const calls: string[] = []
    ;(window as unknown as { __TAURI_INTERNALS__?: { invoke: (command: string) => Promise<unknown> } }).__TAURI_INTERNALS__ = {
      invoke: async (command: string) => {
        calls.push(command)
        return null
      },
    }
    const user = userEvent.setup()
    renderAt('/?sample=schedules')
    const month = localMonthKey()
    const today = localDayKey()
    const nextMonth = shiftMonth(month, 1)

    await user.click(screen.getByTestId('schedule-calendar-next'))
    expect(screen.getByTestId('schedule-calendar-month')).toHaveTextContent(monthTitle(nextMonth, 'zh-CN'))
    expect(screen.getByTestId(`schedule-calendar-day-${nextMonth}-01`)).toHaveAttribute('aria-pressed', 'true')

    const targetDay = `${nextMonth}-15`
    await user.click(screen.getByTestId(`schedule-calendar-day-${targetDay}`))
    expect(screen.getByTestId(`schedule-calendar-day-${targetDay}`)).toHaveAttribute('data-selected', 'true')
    expect(screen.getByTestId(`schedule-calendar-day-${nextMonth}-01`)).toHaveAttribute('aria-pressed', 'false')
    expect(screen.getByTestId('schedule-calendar-selected')).toHaveTextContent(
      formatDayHeading(targetDay, 'zh-CN'),
    )
    expect(screen.getAllByTestId('schedule-calendar-run')).toHaveLength(5)

    await user.click(screen.getByTestId('schedule-calendar-today'))
    expect(screen.getByTestId('schedule-calendar-month')).toHaveTextContent(monthTitle(month, 'zh-CN'))
    expect(screen.getByTestId(`schedule-calendar-day-${today}`)).toHaveAttribute('aria-pressed', 'true')
    expect(calls.filter((command) => command === 'schedule_calendar')).toHaveLength(0)
  })

  it('renders calendar and timeline copy in English without Chinese UI chrome', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    renderAt('/?sample=schedules')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    const panel = screen.getByTestId('schedule-calendar')
    expect(within(panel).getByRole('heading', { name: 'Run calendar' })).toBeInTheDocument()
    expect(within(panel).getByTestId('schedule-calendar-prev')).toHaveAttribute('aria-label', 'Previous month')
    expect(within(panel).getByTestId('schedule-calendar-next')).toHaveAttribute('aria-label', 'Next month')
    expect(within(panel).getByTestId('schedule-calendar-today')).toHaveTextContent('Today')
    expect(within(panel).getByTestId('schedule-calendar-month')).toHaveTextContent(
      monthTitle(localMonthKey(), 'en-US'),
    )

    const todayButton = within(panel).getByTestId(`schedule-calendar-day-${localDayKey()}`)
    expect(todayButton.getAttribute('aria-label')).toContain('runs')
    expect(todayButton.getAttribute('aria-label')).not.toMatch(/[\u4e00-\u9fff]/)
    const weekdays = panel.querySelector('.sc-calendar-weekdays')
    expect(weekdays?.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    const legend = within(panel).getByTestId('schedule-calendar-legend')
    expect(legend).toHaveTextContent('Fewer')
    expect(legend).toHaveTextContent('More')
    expect(legend).toHaveTextContent('Failed run')
    expect(legend.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(within(panel).getByTestId('schedule-calendar-selected').textContent ?? '').not.toMatch(
      /[\u4e00-\u9fff]/,
    )

    const runs = within(panel).getByTestId('schedule-calendar-runs')
    expect(within(runs).getByText('Succeeded')).toBeInTheDocument()
    expect(within(runs).getByText('Failed')).toBeInTheDocument()
    expect(within(runs).getByText('Partly failed')).toBeInTheDocument()
    expect(within(runs).getByText('Skipped')).toBeInTheDocument()
    expect(within(runs).getByText('Running')).toBeInTheDocument()
  })
})

function cssBlock(css: string, selector: string): string {
  const start = css.indexOf(`${selector} {`)
  expect(start).toBeGreaterThanOrEqual(0)
  return css.slice(start, css.indexOf('}', start) + 1)
}

describe('schedules responsive contract', () => {
  it('declares a stacked dashboard with a two-column summary, bounded table and scrollable timeline', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/schedules/schedules.css'), 'utf8')

    expect(css).not.toContain('.sc-split')
    expect(css).not.toContain('.sc-stack')
    expect(css).toContain('grid-template-columns: minmax(0, 1.05fr) minmax(0, 0.95fr)')
    const summary = cssBlock(css, '.sc-summary-grid')
    expect(summary).toContain('align-items: stretch')
    expect(summary).toContain('gap: var(--space-8)')

    const tableWrap = cssBlock(css, '.sc-table-wrap')
    expect(tableWrap).toContain('max-height:')
    expect(tableWrap).toContain('overflow-x: auto')
    expect(tableWrap).toContain('overflow-y: auto')
    expect(tableWrap).toContain('scrollbar-gutter: stable')
    const tableHead = cssBlock(css, '.sc-table th')
    expect(tableHead).toContain('position: sticky')
    expect(tableHead).toContain('top: 0')
    expect(tableHead).toContain('background: var(--surface)')

    const timeline = cssBlock(css, '.sc-calendar-timeline')
    expect(timeline).toContain('max-height:')
    expect(timeline).toContain('overflow-y: auto')

    expect(css).toContain('@media (max-width: 1180px)')
    const narrow = css.slice(css.indexOf('@media (max-width: 1180px)'))
    expect(narrow).toContain('grid-template-columns: minmax(0, 1fr)')
    expect(css).toContain('@media (max-width: 900px)')
    expect(css).toContain('@media (max-width: 620px)')
    expect(css).toContain('min-width: 0')
  })
})
