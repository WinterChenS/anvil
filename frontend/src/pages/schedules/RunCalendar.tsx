import type { ReactNode } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import {
  formatDayHeading,
  intensityLevel,
  leadingBlanks,
  localDayKey,
  monthDays,
  monthTitle,
  parseMonthKey,
  shiftMonth,
  weekdayLabels,
} from './calendar'
import type { ScheduleDaySummary } from './client'

export interface RunCalendarProps {
  month: string
  selectedDay: string
  days: ScheduleDaySummary[]
  loading?: boolean
  error?: string
  today?: string
  onMonthChange: (month: string) => void
  onDaySelect: (day: string) => void
  onToday: () => void
  children?: ReactNode
}

const EMPTY_SUMMARY: Omit<ScheduleDaySummary, 'date'> = {
  total: 0,
  success: 0,
  failed: 0,
  skipped: 0,
  running: 0,
}

export default function RunCalendar({
  month,
  selectedDay,
  days,
  loading = false,
  error = '',
  today = localDayKey(),
  onMonthChange,
  onDaySelect,
  onToday,
  children,
}: RunCalendarProps) {
  const { t, language } = useI18n()
  const { year, month: monthNumber } = parseMonthKey(month)
  const title = monthTitle(month, language)
  const weekdays = weekdayLabels(language)
  const blanks = leadingBlanks(year, monthNumber)
  const dayKeys = monthDays(month)
  const summaryByDate = new Map(days.map((summary) => [summary.date, summary]))

  return (
    <section className="sc-panel sc-calendar-panel" data-testid="schedule-calendar">
      <div className="sc-panel-head">
        <h2>{t('schedules.calendar.title')}</h2>
        <span>{t('schedules.calendar.subtitle')}</span>
      </div>

      {error ? (
        <div className="sc-calendar-error" data-testid="schedule-calendar-error" role="alert">
          {error}
        </div>
      ) : null}

      <div className="sc-calendar-layout">
        <div className="sc-calendar-side" aria-busy={loading || undefined}>
          <div className="sc-calendar-nav">
            <button
              type="button"
              className="sc-calendar-nav-btn"
              data-testid="schedule-calendar-prev"
              aria-label={t('schedules.calendar.prevMonth')}
              title={t('schedules.calendar.prevMonth')}
              onClick={() => onMonthChange(shiftMonth(month, -1))}
            >
              <Icon name="arrowLeft" size={14} />
            </button>
            <h3 className="sc-calendar-month" data-testid="schedule-calendar-month">{title}</h3>
            <button
              type="button"
              className="sc-calendar-nav-btn"
              data-testid="schedule-calendar-next"
              aria-label={t('schedules.calendar.nextMonth')}
              title={t('schedules.calendar.nextMonth')}
              onClick={() => onMonthChange(shiftMonth(month, 1))}
            >
              <Icon name="chevron" size={14} />
            </button>
          </div>

          <div className="sc-calendar-today-row">
            <button
              type="button"
              className="sc-calendar-today-btn"
              data-testid="schedule-calendar-today"
              onClick={onToday}
            >
              {t('schedules.calendar.today')}
            </button>
            {loading ? (
              <span className="sc-calendar-side-loading" role="status">
                <i className="sc-spinner" aria-hidden="true" />
                {t('schedules.calendar.loading')}
              </span>
            ) : null}
          </div>

          <div className="sc-calendar-weekdays" aria-hidden="true">
            {weekdays.map((label, index) => (
              <span key={`${label}-${index}`}>{label}</span>
            ))}
          </div>

          <div
            className={`sc-calendar-grid${loading ? ' is-loading' : ''}`}
            role="group"
            aria-label={title}
            data-testid="schedule-calendar-grid"
          >
            {Array.from({ length: blanks }, (_, index) => (
              <span key={`blank-${index}`} className="sc-cal-blank" aria-hidden="true" />
            ))}
            {dayKeys.map((day) => {
              const summary = summaryByDate.get(day) ?? { ...EMPTY_SUMMARY, date: day }
              const level = intensityLevel(summary.total)
              const selected = day === selectedDay
              const isToday = day === today
              const dateLabel = formatDayHeading(day, language)
              const label = t(
                isToday ? 'schedules.calendar.dayAriaToday' : 'schedules.calendar.dayAria',
                {
                  date: dateLabel,
                  total: summary.total,
                  success: summary.success,
                  failed: summary.failed,
                  skipped: summary.skipped,
                  running: summary.running,
                },
              )
              return (
                <button
                  key={day}
                  type="button"
                  className={`sc-cal-day${selected ? ' is-selected' : ''}${isToday ? ' is-today' : ''}${
                    summary.failed > 0 ? ' has-failed' : ''
                  }${summary.running > 0 ? ' is-running' : ''}`}
                  data-testid={`schedule-calendar-day-${day}`}
                  data-level={level}
                  data-selected={selected ? 'true' : 'false'}
                  data-today={isToday ? 'true' : undefined}
                  aria-pressed={selected}
                  aria-label={label}
                  title={label}
                  onClick={() => onDaySelect(day)}
                >
                  <span className="sc-cal-day-number">{Number(day.slice(8, 10))}</span>
                  {isToday ? <span className="sc-cal-today-mark" aria-hidden="true" /> : null}
                  {summary.total > 0 ? (
                    <span className="sc-cal-count" aria-hidden="true">{summary.total}</span>
                  ) : null}
                  {summary.failed > 0 || summary.running > 0 ? (
                    <span className="sc-cal-markers" aria-hidden="true">
                      {summary.failed > 0 ? <i className="sc-cal-fail-dot" data-testid="schedule-calendar-failed-mark" /> : null}
                      {summary.running > 0 ? <i className="sc-cal-running-dot" data-testid="schedule-calendar-running-mark" /> : null}
                    </span>
                  ) : null}
                </button>
              )
            })}
          </div>

          <div className="sc-calendar-legend" data-testid="schedule-calendar-legend">
            <span className="sc-calendar-legend-scale">
              <span>{t('schedules.calendar.legendLess')}</span>
              {[0, 1, 2, 3, 4].map((level) => (
                <i key={level} className="sc-cal-swatch" data-level={level} aria-hidden="true" />
              ))}
              <span>{t('schedules.calendar.legendMore')}</span>
            </span>
            <span className="sc-calendar-legend-key">
              <i className="sc-cal-fail-dot" aria-hidden="true" />
              {t('schedules.calendar.legendFailed')}
            </span>
            <span className="sc-calendar-legend-key">
              <i className="sc-cal-running-dot" aria-hidden="true" />
              {t('schedules.calendar.legendRunning')}
            </span>
          </div>
        </div>

        <div className="sc-calendar-timeline-wrap">{children}</div>
      </div>
    </section>
  )
}
