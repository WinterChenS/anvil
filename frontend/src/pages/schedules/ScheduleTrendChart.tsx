import { useState } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'

export interface ScheduleTrendPoint {
  label: string
  runs: number
  failed: number
}

interface NormalizedPoint extends ScheduleTrendPoint {
  success: number
  today: boolean
  key: string
}

function safeCount(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 0
  return Math.round(value)
}

/** A readable integer Y step, so count axes never show fractional runs. */
function niceStep(raw: number): number {
  const value = Math.max(1, raw)
  const exponent = Math.floor(Math.log10(value))
  const base = 10 ** exponent
  const fraction = value / base
  const nice = fraction <= 1 ? 1 : fraction <= 2 ? 2 : fraction <= 5 ? 5 : 10
  return Math.max(1, Math.round(nice * base))
}

export default function ScheduleTrendChart({ points }: { points: ScheduleTrendPoint[] }) {
  const { t } = useI18n()
  const [active, setActive] = useState<number | null>(null)

  const normalized: NormalizedPoint[] = points.map((point, index) => {
    const runs = safeCount(point.runs)
    const failed = Math.min(runs, safeCount(point.failed))
    return {
      label: point.label,
      runs,
      failed,
      success: runs - failed,
      today: index === points.length - 1,
      key: `${point.label}-${index}`,
    }
  })
  const hasData = normalized.some((point) => point.runs > 0)
  const totalRuns = normalized.reduce((sum, point) => sum + point.runs, 0)
  const totalFailed = normalized.reduce((sum, point) => sum + point.failed, 0)
  const totalSuccess = totalRuns - totalFailed

  if (!hasData) {
    return (
      <section className="sc-panel" data-testid="schedule-trend">
        <div className="sc-panel-head">
          <h2>{t('schedules.trend.title')}</h2>
          <span>{t('schedules.trend.unit')}</span>
        </div>
        <div className="sc-empty" data-testid="schedule-trend-empty">
          {t('schedules.trend.empty')}
        </div>
      </section>
    )
  }

  const maxRuns = Math.max(1, ...normalized.map((point) => point.runs))
  const step = niceStep(maxRuns / 4)
  const yMax = Math.max(step, Math.ceil(maxRuns / step) * step)
  const ticks: number[] = []
  for (let value = 0; value <= yMax; value += step) ticks.push(value)

  const columnStyle = { gridTemplateColumns: `repeat(${normalized.length}, minmax(0, 1fr))` }
  const chartAria = t('schedules.trend.aria', {
    runs: totalRuns,
    success: totalSuccess,
    failed: totalFailed,
  })
  const activePoint = active === null ? null : normalized[active] ?? null
  const activeIndex = active === null ? null : active
  const tooltipStyle =
    activeIndex === null
      ? undefined
      : activeIndex === 0
        ? { left: 0, transform: 'none' }
        : activeIndex === normalized.length - 1
          ? { left: '100%', transform: 'translateX(-100%)' }
          : { left: `${((activeIndex + 0.5) / normalized.length) * 100}%` }

  const clearActive = (index: number) => {
    setActive((current) => (current === index ? null : current))
  }

  return (
    <section className="sc-panel" data-testid="schedule-trend">
      <div className="sc-panel-head">
        <h2>{t('schedules.trend.title')}</h2>
        <span>{t('schedules.trend.unit')}</span>
        <div className="sc-trend-summary" data-testid="schedule-trend-summary">
          <span>{t('schedules.trend.totalRuns', { count: totalRuns })}</span>
          <span className={totalFailed > 0 ? 'is-failed' : undefined}>
            {t('schedules.trend.failedCount', { count: totalFailed })}
          </span>
        </div>
      </div>

      <div className="sc-trend">
        <div className="sc-trend-chart">
          <div className="sc-trend-yaxis" data-testid="schedule-trend-yaxis" aria-hidden="true">
            {ticks.map((tick) => (
              <span
                key={tick}
                className="sc-trend-ytick"
                style={{ bottom: `${(tick / yMax) * 100}%` }}
              >
                {tick}
              </span>
            ))}
          </div>

          <div className="sc-trend-plot-wrap">
            <div
              className="sc-trend-plot"
              data-testid="schedule-trend-chart"
              role="img"
              aria-label={chartAria}
            >
              {ticks.map((tick) => (
                <span
                  key={tick}
                  className={`sc-trend-gridline${tick === 0 ? ' is-base' : ''}`}
                  style={{ bottom: `${(tick / yMax) * 100}%` }}
                />
              ))}
              <div className="sc-trend-days" style={columnStyle} aria-hidden="true">
                {normalized.map((point, index) => (
                  <div
                    key={point.key}
                    className={`sc-trend-day-visual${point.today ? ' is-today' : ''}${
                      activeIndex === index ? ' is-active' : ''
                    }`}
                    data-testid="schedule-trend-column"
                  >
                    <div
                      className="sc-trend-stack"
                      data-testid="schedule-trend-stack"
                      data-date={point.label}
                      data-runs={point.runs}
                      data-success={point.success}
                      data-failed={point.failed}
                      style={{
                        height: point.runs > 0 ? `${(point.runs / yMax) * 100}%` : '0%',
                      }}
                    >
                      {point.success > 0 ? (
                        <span
                          className="sc-trend-seg is-success"
                          data-testid="schedule-trend-success"
                          style={{ height: `${(point.success / point.runs) * 100}%` }}
                        />
                      ) : null}
                      {point.failed > 0 ? (
                        <span
                          className="sc-trend-seg is-failed"
                          data-testid="schedule-trend-failed"
                          style={{ height: `${(point.failed / point.runs) * 100}%` }}
                        />
                      ) : null}
                    </div>
                  </div>
                ))}
              </div>
            </div>

            <div
              className="sc-trend-hits"
              style={columnStyle}
              role="group"
              aria-label={t('schedules.trend.title')}
            >
              {normalized.map((point, index) => {
                const pointDate = point.today ? `${t('schedules.trend.today')} ${point.label}` : point.label
                return (
                  <button
                    key={point.key}
                    type="button"
                    className={`sc-trend-hit${point.today ? ' is-today' : ''}${
                      activeIndex === index ? ' is-active' : ''
                    }`}
                    data-testid="schedule-trend-bar"
                    data-date={point.label}
                    data-runs={point.runs}
                    data-success={point.success}
                    data-failed={point.failed}
                    aria-label={t('schedules.trend.pointAria', {
                      date: pointDate,
                      runs: point.runs,
                      success: point.success,
                      failed: point.failed,
                    })}
                    onMouseEnter={() => setActive(index)}
                    onMouseLeave={() => clearActive(index)}
                    onFocus={() => setActive(index)}
                    onBlur={() => clearActive(index)}
                    onClick={() => setActive(index)}
                    onKeyDown={(event) => {
                      if (event.key === 'Escape') setActive(null)
                    }}
                  />
                )
              })}
            </div>

            {activePoint ? (
              <div
                className="sc-trend-tooltip"
                data-testid="schedule-trend-tooltip"
                role="status"
                style={tooltipStyle}
              >
                <b>
                  {activePoint.today
                    ? `${t('schedules.trend.today')} · ${activePoint.label}`
                    : activePoint.label}
                </b>
                <span>
                  <i className="sc-trend-swatch is-total" />
                  {t('schedules.trend.totalRuns', { count: activePoint.runs })}
                </span>
                <span>
                  <i className="sc-trend-swatch is-success" />
                  {t('schedules.trend.tooltipSuccess', { count: activePoint.success })}
                </span>
                <span className={activePoint.failed > 0 ? 'is-failed' : undefined}>
                  <i className="sc-trend-swatch is-failed" />
                  {t('schedules.trend.tooltipFailed', { count: activePoint.failed })}
                </span>
                <small>{t('schedules.trend.skippedNote')}</small>
              </div>
            ) : null}
          </div>

          <div className="sc-trend-xaxis-spacer" aria-hidden="true" />
          <div className="sc-trend-xaxis" data-testid="schedule-trend-xaxis" style={columnStyle} aria-hidden="true">
            {normalized.map((point) => (
              <span key={point.key} className={point.today ? 'is-today' : undefined}>
                {point.today ? t('schedules.trend.today') : point.label}
              </span>
            ))}
          </div>
        </div>

        <div className="sc-trend-legend">
          <span>
            <i className="sc-trend-swatch is-success" />
            {t('schedules.trend.success')}
          </span>
          <span>
            <i className="sc-trend-swatch is-failed" />
            {t('schedules.trend.failed')}
          </span>
        </div>
      </div>
    </section>
  )
}
