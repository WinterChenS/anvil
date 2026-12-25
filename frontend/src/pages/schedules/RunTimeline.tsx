import { formatDuration, type ScheduleCalendarRun } from './client'
import { formatDayHeading, formatLocalTime } from './calendar'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'

interface StatusDisplay {
  badge: string
  labelKey: MessageKey
  tone: 'success' | 'failed' | 'unknown' | 'skipped' | 'running'
}

function statusDisplay(state: string): StatusDisplay {
  switch (state) {
    case 'success':
      return { badge: 'is-success', labelKey: 'schedules.run.success', tone: 'success' }
    case 'failed':
      return { badge: 'is-warn', labelKey: 'schedules.run.warn', tone: 'failed' }
    case 'skipped':
      return { badge: 'is-skipped', labelKey: 'schedules.run.skipped', tone: 'skipped' }
    case 'running':
      return { badge: 'is-running', labelKey: 'schedules.run.running', tone: 'running' }
    case 'unknown':
    default:
      return { badge: 'is-partial', labelKey: 'schedules.run.partial', tone: 'unknown' }
  }
}

export interface RunTimelineProps {
  day: string
  runs: ScheduleCalendarRun[]
  loading?: boolean
  onSelectSchedule?: (scheduleId: string) => void
}

export default function RunTimeline({ day, runs, loading = false, onSelectSchedule }: RunTimelineProps) {
  const { t, language } = useI18n()
  const heading = formatDayHeading(day, language)
  const showEmpty = !loading && runs.length === 0

  return (
    <section
      className={`sc-calendar-timeline${loading ? ' is-loading' : ''}`}
      data-testid="schedule-calendar-runs"
      aria-label={t('schedules.calendar.timelineLabel')}
      aria-busy={loading || undefined}
    >
      <div className="sc-calendar-timeline-head">
        <div className="sc-calendar-timeline-title">
          <h3 data-testid="schedule-calendar-selected">{heading}</h3>
          <span className="sc-calendar-run-count">
            {t('schedules.calendar.runCount', { count: runs.length })}
          </span>
        </div>
        {loading ? (
          <span className="sc-calendar-loading" data-testid="schedule-calendar-loading" role="status">
            <i className="sc-spinner" aria-hidden="true" />
            {t('schedules.calendar.timelineLoading')}
          </span>
        ) : null}
      </div>

      {showEmpty ? (
        <div className="sc-calendar-timeline-empty" data-testid="schedule-calendar-timeline-empty">
          <b>{t('schedules.calendar.empty')}</b>
          <span>{t('schedules.calendar.emptyBody')}</span>
        </div>
      ) : (
        <ol className="sc-timeline" aria-label={t('schedules.calendar.timelineLabel')}>
          {runs.map((run, index) => {
            const status = statusDisplay(run.state)
            const time = formatLocalTime(run.startedAt || run.scheduledAt || run.finishedAt, language)
            const duration = formatDuration(run.durationMs) || '—'
            const reason = run.reason.trim()
            const taskName = run.scheduleName || run.scheduleId
            const reasonClass =
              status.tone === 'failed' || status.tone === 'unknown'
                ? ' is-failed'
                : status.tone === 'skipped'
                  ? ' is-warn'
                  : ''
            return (
              <li
                key={`${run.scheduleId}-${run.runId}-${run.scheduledAt}-${index}`}
                className={`sc-timeline-item is-${status.tone}`}
                data-testid="schedule-calendar-run"
                data-state={run.state}
              >
                <span className="sc-timeline-rail" aria-hidden="true">
                  <i className="sc-timeline-dot" />
                </span>
                <div className="sc-timeline-card">
                  <div className="sc-timeline-row">
                    <time className="sc-timeline-time mono" dateTime={run.startedAt || run.scheduledAt || undefined}>
                      {time || '—'}
                    </time>
                    {onSelectSchedule ? (
                      <button
                        type="button"
                        className="sc-timeline-task"
                        title={taskName}
                        aria-label={t('schedules.calendar.openTask', { name: taskName })}
                        onClick={() => onSelectSchedule(run.scheduleId)}
                      >
                        {taskName}
                      </button>
                    ) : (
                      <span className="sc-timeline-task" title={taskName}>{taskName}</span>
                    )}
                    <span className={`sc-badge ${status.badge}`}>
                      <i aria-hidden="true" />
                      {t(status.labelKey)}
                    </span>
                    <span className="sc-timeline-duration mono" title={duration}>
                      {duration}
                    </span>
                  </div>
                  {reason ? (
                    <div className={`sc-timeline-reason${reasonClass}`} title={reason}>
                      {reason}
                    </div>
                  ) : null}
                </div>
              </li>
            )
          })}
        </ol>
      )}
    </section>
  )
}
