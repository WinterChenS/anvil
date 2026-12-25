import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import type { ScheduleView } from '../client'
import ScheduleTrendChart, { type ScheduleTrendPoint } from '../ScheduleTrendChart'
import { sampleTrend } from '../sampleData'

const points: ScheduleTrendPoint[] = [
  { label: '11/02', runs: 3, failed: 0 },
  { label: '11/03', runs: 4, failed: 1 },
  { label: '11/04', runs: 2, failed: 2 },
  { label: '11/05', runs: 5, failed: 0 },
  { label: '11/06', runs: 4, failed: 1 },
  { label: '11/07', runs: 3, failed: 0 },
  { label: '11/08', runs: 6, failed: 2 },
]

function languageEnvironment(language: 'zh-CN' | 'en-US'): LanguageEnvironment {
  return {
    initialLanguage: () => language,
    storage: {
      load: async () => language,
      save: async () => {},
    },
    apply: () => {},
  }
}

function renderChart(chartPoints: ScheduleTrendPoint[], language: 'zh-CN' | 'en-US' = 'zh-CN') {
  return render(
    <LanguageProvider environment={languageEnvironment(language)}>
      <ScheduleTrendChart points={chartPoints} />
    </LanguageProvider>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
})

describe('ScheduleTrendChart', () => {
  it('renders seven stacked days with success and failed segments', () => {
    renderChart(points)

    expect(screen.getByTestId('schedule-trend')).toHaveTextContent('近 7 日运行')
    expect(screen.getByTestId('schedule-trend-summary')).toHaveTextContent('27 次运行')
    expect(screen.getByTestId('schedule-trend-summary')).toHaveTextContent('失败 6 次')

    const bars = screen.getAllByTestId('schedule-trend-bar')
    expect(bars).toHaveLength(7)
    expect(screen.getAllByTestId('schedule-trend-column')).toHaveLength(7)

    const columns = screen.getAllByTestId('schedule-trend-column')
    const mixed = within(columns[1])
    expect(within(columns[1]).getByTestId('schedule-trend-stack')).toHaveAttribute('data-success', '3')
    expect(within(columns[1]).getByTestId('schedule-trend-stack')).toHaveAttribute('data-failed', '1')
    expect(within(mixed.getByTestId('schedule-trend-stack')).getByTestId('schedule-trend-success')).toHaveStyle({
      height: '75%',
    })
    expect(within(mixed.getByTestId('schedule-trend-stack')).getByTestId('schedule-trend-failed')).toHaveStyle({
      height: '25%',
    })

    // A fully failed day has no success segment, and a clean day has no failed cap.
    const failedOnly = within(columns[2])
    expect(failedOnly.queryByTestId('schedule-trend-success')).toBeNull()
    expect(failedOnly.getByTestId('schedule-trend-failed')).toHaveStyle({ height: '100%' })
    const clean = within(columns[0])
    expect(clean.getByTestId('schedule-trend-success')).toHaveStyle({ height: '100%' })
    expect(clean.queryByTestId('schedule-trend-failed')).toBeNull()

    // 7 days with success: all except the fully failed 11/04.
    expect(screen.getAllByTestId('schedule-trend-success')).toHaveLength(6)
    // 4 days with failures: 11/03, 11/04, 11/06, today.
    expect(screen.getAllByTestId('schedule-trend-failed')).toHaveLength(4)
  })

  it('draws a nice integer Y axis and date labels with the last day marked today', () => {
    renderChart(points)

    const yAxis = screen.getByTestId('schedule-trend-yaxis')
    for (const tick of ['0', '2', '4', '6']) {
      expect(within(yAxis).getByText(tick)).toBeInTheDocument()
    }
    const xAxis = screen.getByTestId('schedule-trend-xaxis')
    expect(within(xAxis).getByText('11/02')).toBeInTheDocument()
    expect(within(xAxis).getByText('11/07')).toBeInTheDocument()
    expect(within(xAxis).getByText('今天')).toBeInTheDocument()
    expect(within(xAxis).queryByText('11/08')).toBeNull()

    const bars = screen.getAllByTestId('schedule-trend-bar')
    expect(bars[6]).toHaveClass('is-today')
    expect(bars[6]).toHaveAttribute('data-date', '11/08')
    expect(screen.getAllByTestId('schedule-trend-column')[6]).toHaveClass('is-today')

    const legend = screen.getByTestId('schedule-trend').querySelector('.sc-trend-legend')
    expect(legend).not.toBeNull()
    expect(legend).toHaveTextContent('成功')
    expect(legend).toHaveTextContent('失败')
    expect(legend).not.toHaveTextContent('手动触发')
  })

  it('shows accurate tooltip details on hover and keyboard focus', async () => {
    const user = userEvent.setup()
    renderChart(points)

    const bars = screen.getAllByTestId('schedule-trend-bar')
    await user.hover(bars[1])
    const tooltip = screen.getByTestId('schedule-trend-tooltip')
    expect(tooltip).toHaveTextContent('11/03')
    expect(tooltip).toHaveTextContent('4 次运行')
    expect(tooltip).toHaveTextContent('成功 3 次')
    expect(tooltip).toHaveTextContent('失败 1 次')
    expect(tooltip).toHaveTextContent('跳过的运行不计入。')

    await user.unhover(bars[1])
    expect(screen.queryByTestId('schedule-trend-tooltip')).toBeNull()

    fireEvent.focus(bars[6])
    const focusTooltip = screen.getByTestId('schedule-trend-tooltip')
    expect(focusTooltip).toHaveTextContent('今天 · 11/08')
    expect(focusTooltip).toHaveTextContent('6 次运行')
    expect(focusTooltip).toHaveTextContent('成功 4 次')
    expect(focusTooltip).toHaveTextContent('失败 2 次')

    fireEvent.keyDown(bars[6], { key: 'Escape' })
    expect(screen.queryByTestId('schedule-trend-tooltip')).toBeNull()
    fireEvent.blur(bars[6])
  })

  it('derives the chart and point aria labels from the real data', () => {
    renderChart(points)

    const chart = screen.getByTestId('schedule-trend-chart')
    expect(chart).toHaveAttribute('role', 'img')
    expect(chart).toHaveAttribute('aria-label', '近 7 日共运行 27 次，成功 21 次，失败 6 次')

    const bars = screen.getAllByTestId('schedule-trend-bar')
    expect(bars[1]).toHaveAttribute('aria-label', '11/03：运行 4 次，成功 3 次，失败 1 次')
    expect(bars[6]).toHaveAttribute('aria-label', '今天 11/08：运行 6 次，成功 4 次，失败 2 次')
    expect(chart.getAttribute('aria-label')).not.toContain('3、4、2、5')
  })

  it('keeps the empty state for no runs or all-zero days', () => {
    const { rerender } = renderChart([])
    expect(screen.getByTestId('schedule-trend')).toHaveTextContent('近 7 日运行')
    expect(screen.getByTestId('schedule-trend-empty')).toHaveTextContent('尚无运行记录。')
    expect(screen.queryByTestId('schedule-trend-chart')).toBeNull()
    expect(screen.queryByTestId('schedule-trend-summary')).toBeNull()

    rerender(
      <LanguageProvider environment={languageEnvironment('zh-CN')}>
        <ScheduleTrendChart
          points={[
            { label: '11/07', runs: 0, failed: 0 },
            { label: '11/08', runs: 0, failed: 0 },
          ]}
        />
      </LanguageProvider>,
    )
    expect(screen.getByTestId('schedule-trend-empty')).toHaveTextContent('尚无运行记录。')
    expect(screen.queryAllByTestId('schedule-trend-bar')).toHaveLength(0)
  })

  it('renders the sample trend data with real failures', () => {
    renderChart(sampleTrend)

    expect(sampleTrend).toHaveLength(7)
    expect(sampleTrend.some((point) => point.failed > 0)).toBe(true)
    expect(screen.getAllByTestId('schedule-trend-bar')).toHaveLength(7)
    expect(screen.getAllByTestId('schedule-trend-failed').length).toBeGreaterThan(0)
    expect(screen.getByTestId('schedule-trend-summary')).toHaveTextContent('225 次运行')
    expect(screen.getByTestId('schedule-trend-summary')).toHaveTextContent('失败 7 次')
  })

  it('stays free of Chinese characters in the English interface', async () => {
    const user = userEvent.setup()
    const { container } = renderChart(points, 'en-US')

    expect(screen.getByTestId('schedule-trend')).toHaveTextContent('Runs in the last 7 days')
    expect(screen.getByTestId('schedule-trend-xaxis')).toHaveTextContent('Today')
    expect(screen.getByTestId('schedule-trend-chart')).toHaveAttribute(
      'aria-label',
      'Runs over the last 7 days: 27 total, 21 succeeded, 6 failed',
    )
    expect(screen.getAllByTestId('schedule-trend-bar')[1]).toHaveAttribute(
      'aria-label',
      '11/03: 4 runs, 3 succeeded, 1 failed',
    )
    await user.hover(screen.getAllByTestId('schedule-trend-bar')[1])
    expect(screen.getByTestId('schedule-trend-tooltip')).toHaveTextContent('3 succeeded')
    expect(screen.getByTestId('schedule-trend-tooltip')).toHaveTextContent('Skipped runs are not counted.')

    expect(container.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    for (const element of container.querySelectorAll('[aria-label]')) {
      expect(element.getAttribute('aria-label') ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    }

    cleanup()
    renderChart([], 'en-US')
    expect(screen.getByTestId('schedule-trend-empty')).toHaveTextContent('No runs recorded yet.')
    expect(screen.getByTestId('schedule-trend').textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
  })
})

describe('ScheduleTrendChart page integrations', () => {
  it('renders in sample mode from sampleTrend', () => {
    render(
      <MemoryRouter initialEntries={['/?sample=schedules']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    expect(screen.getAllByTestId('schedule-trend-bar')).toHaveLength(7)
    expect(screen.getByTestId('schedule-trend-summary')).toHaveTextContent('225 次运行')
    expect(screen.getAllByTestId('schedule-trend-failed').length).toBeGreaterThan(0)
  })

  it('renders the live trend with date labels and the live today marker', async () => {
    const liveView: ScheduleView = {
      schedules: [
        {
          id: 'sch-1',
          name: '每日站会纪要汇总',
          cron: '0 9 * * 1-5',
          timeZone: 'Asia/Shanghai',
          utcOffsetMinutes: 480,
          agentId: 'agent-1',
          agentName: '文档助手',
          runtimeId: 'pi',
          model: 'claude-haiku-4.5',
          prompt: '汇总今天的会议记录。',
          permission: 'medium',
          outputTarget: 'library',
          enabled: true,
          lastRunAt: '2026-11-21T01:00:00Z',
          lastStatus: 'failed',
          lastDurationMs: 68_000,
          nextRunAt: '2026-11-24T01:00:00Z',
          consecutiveFailures: 1,
          createdAt: '2026-11-20T00:00:00Z',
          updatedAt: '2026-11-21T01:00:00Z',
        },
      ],
      runs: [],
      stats: {
        total: 1,
        enabled: 1,
        running: 0,
        todayRuns: 2,
        weekRuns: 9,
        weekFailed: 2,
        successRate: 77.8,
        avgDurationMs: 68_000,
        nextRunAt: '2026-11-24T01:00:00Z',
      },
      trend: [
        { date: '2026-11-15', runs: 1, failed: 0 },
        { date: '2026-11-16', runs: 2, failed: 0 },
        { date: '2026-11-17', runs: 0, failed: 0 },
        { date: '2026-11-18', runs: 3, failed: 1 },
        { date: '2026-11-19', runs: 1, failed: 0 },
        { date: '2026-11-20', runs: 0, failed: 0 },
        { date: '2026-11-21', runs: 2, failed: 1 },
      ],
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = {
      invoke: async (command: string) => {
        if (command === 'schedule_overview') return liveView
        if (command === 'session_list') return { sessions: [], total: 0 }
        return null
      },
    }
    render(
      <MemoryRouter initialEntries={['/schedules']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getAllByTestId('schedule-row')).toHaveLength(1))
    const bars = screen.getAllByTestId('schedule-trend-bar')
    expect(bars).toHaveLength(7)
    expect(bars[0]).toHaveAttribute('data-date', '11/15')
    expect(bars[6]).toHaveAttribute('data-date', '11/21')
    expect(bars[6]).toHaveClass('is-today')
    expect(screen.getByTestId('schedule-trend-xaxis')).toHaveTextContent('今天')
    expect(screen.getByTestId('schedule-trend-summary')).toHaveTextContent('9 次运行')
    expect(screen.getByTestId('schedule-trend-summary')).toHaveTextContent('失败 2 次')
    expect(screen.getByTestId('schedule-trend-chart')).toHaveAttribute(
      'aria-label',
      '近 7 日共运行 9 次，成功 7 次，失败 2 次',
    )
  })
})
