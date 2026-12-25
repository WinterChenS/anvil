import { useId, useState } from 'react'
import { useI18n } from '../../../i18n/LanguageProvider'
import { formatTokenAmount } from '../../../format/tokens'
import { formatCost, formatCount } from './format'

export interface UsageChartPoint {
  key: string
  label: string
  date: string
  input: number
  output: number
  cached: number
  cost: number
  calls: number
}

const WIDTH = 720
const HEIGHT = 240
const PAD = { left: 48, right: 16, top: 16, bottom: 28 }
const PLOT_W = WIDTH - PAD.left - PAD.right
const PLOT_H = HEIGHT - PAD.top - PAD.bottom

type Coord = [number, number]

function niceCeil(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 1
  const exponent = Math.floor(Math.log10(value))
  const base = 10 ** exponent
  const fraction = value / base
  const nice = fraction <= 1 ? 1 : fraction <= 2 ? 2 : fraction <= 5 ? 5 : 10
  return nice * base
}

function smoothLine(coords: Coord[]): string {
  if (coords.length === 0) return ''
  if (coords.length === 1) return `M ${coords[0][0]} ${coords[0][1]}`
  let path = `M ${coords[0][0]} ${coords[0][1]}`
  for (let index = 0; index < coords.length - 1; index += 1) {
    const p0 = coords[Math.max(0, index - 1)]
    const p1 = coords[index]
    const p2 = coords[index + 1]
    const p3 = coords[Math.min(coords.length - 1, index + 2)]
    const cp1x = p1[0] + (p2[0] - p0[0]) / 6
    const cp1y = p1[1] + (p2[1] - p0[1]) / 6
    const cp2x = p2[0] - (p3[0] - p1[0]) / 6
    const cp2y = p2[1] - (p3[1] - p1[1]) / 6
    path += ` C ${cp1x} ${cp1y}, ${cp2x} ${cp2y}, ${p2[0]} ${p2[1]}`
  }
  return path
}

function areaBetween(top: Coord[], bottom: Coord[]): string {
  if (top.length === 0 || bottom.length === 0) return ''
  const topPath = smoothLine(top)
  if (top.length === 1) {
    const [x, y] = top[0]
    const bottomY = bottom[0][1]
    return `M ${x} ${y} L ${x} ${bottomY} Z`
  }
  const reversed = [...bottom].reverse()
  const bottomPath = smoothLine(reversed)
  const bottomCommands = bottomPath.replace(/^M\s+[-\d.]+\s+[-\d.]+/, '')
  return `${topPath} L ${reversed[0][0]} ${reversed[0][1]} ${bottomCommands} Z`
}

export default function UsageChart({
  points,
  ariaLabel,
  emptyLabel,
}: {
  points: UsageChartPoint[]
  ariaLabel: string
  emptyLabel: string
}) {
  const { t } = useI18n()
  const [active, setActive] = useState<number | null>(null)
  const gradientId = useId().replace(/[^a-zA-Z0-9_-]/g, '')

  if (points.length === 0) {
    return (
      <div className="obs-chart-empty" data-testid="settings-audit-chart" role="img" aria-label={ariaLabel}>
        {emptyLabel}
      </div>
    )
  }

  const maxTotal = Math.max(1, ...points.map((point) => point.input + point.output + point.cached))
  const yMax = niceCeil(maxTotal)
  const xFor = (index: number) =>
    points.length === 1 ? PAD.left + PLOT_W / 2 : PAD.left + (index / (points.length - 1)) * PLOT_W
  const yFor = (value: number) => PAD.top + PLOT_H - (Math.max(0, value) / yMax) * PLOT_H
  const baseline = yFor(0)

  const inputTop: Coord[] = points.map((point, index) => [xFor(index), yFor(point.input)])
  const outputTop: Coord[] = points.map((point, index) => [xFor(index), yFor(point.input + point.output)])
  const cachedTop: Coord[] = points.map((point, index) => [
    xFor(index),
    yFor(point.input + point.output + point.cached),
  ])
  const baselineCoords: Coord[] = points.map((_, index) => [xFor(index), baseline])
  const inputBottom: Coord[] = points.map((point, index) => [xFor(index), yFor(point.input)])
  const outputBottom: Coord[] = points.map((point, index) => [xFor(index), yFor(point.input + point.output)])

  const ticks = [0, 0.25, 0.5, 0.75, 1]
  const labelStep = points.length <= 8 ? 1 : Math.ceil(points.length / 6)
  const activePoint = active === null ? null : points[active]
  const activeX = active === null ? 0 : xFor(active)
  const tooltipLeft = Math.min(88, Math.max(12, (activeX / WIDTH) * 100))

  const pointText = (point: UsageChartPoint) =>
    t('settings.obs.chartPointAria', {
      date: point.date,
      total: formatTokenAmount(point.input + point.output),
      input: formatTokenAmount(point.input),
      output: formatTokenAmount(point.output),
      cached: formatTokenAmount(point.cached),
      calls: formatCount(point.calls),
      cost: formatCost(point.cost),
    })

  return (
    <div className="obs-chart-wrap">
      <div className="obs-chart-canvas">
        <svg
          viewBox={`0 0 ${WIDTH} ${HEIGHT}`}
          className="obs-chart"
          role="img"
          aria-label={ariaLabel}
          data-testid="settings-audit-chart"
        >
          <defs>
            <linearGradient id={`${gradientId}-input`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="var(--accent)" stopOpacity="0.38" />
              <stop offset="100%" stopColor="var(--accent)" stopOpacity="0.04" />
            </linearGradient>
            <linearGradient id={`${gradientId}-output`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="var(--success)" stopOpacity="0.34" />
              <stop offset="100%" stopColor="var(--success)" stopOpacity="0.04" />
            </linearGradient>
            <linearGradient id={`${gradientId}-cached`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="var(--warn)" stopOpacity="0.3" />
              <stop offset="100%" stopColor="var(--warn)" stopOpacity="0.03" />
            </linearGradient>
          </defs>

          {ticks.map((tick) => {
            const y = yFor(tick * yMax)
            return (
              <g key={tick}>
                <line x1={PAD.left} x2={WIDTH - PAD.right} y1={y} y2={y} className="obs-chart-grid" />
                <text x={PAD.left - 8} y={y + 3} textAnchor="end" className="obs-chart-axis-text">
                  {formatTokenAmount(tick * yMax)}
                </text>
              </g>
            )
          })}

          <path d={areaBetween(inputTop, baselineCoords)} fill={`url(#${gradientId}-input)`} />
          <path d={areaBetween(outputTop, inputBottom)} fill={`url(#${gradientId}-output)`} />
          <path d={areaBetween(cachedTop, outputBottom)} fill={`url(#${gradientId}-cached)`} />

          <path d={smoothLine(inputTop)} className="obs-chart-line is-input" />
          <path d={smoothLine(outputTop)} className="obs-chart-line is-output" />
          <path d={smoothLine(cachedTop)} className="obs-chart-line is-cached" />

          {points.map((point, index) => {
            const x = xFor(index)
            const showLabel = index % labelStep === 0 || index === points.length - 1
            return showLabel ? (
              <text key={`label-${point.key}`} x={x} y={HEIGHT - 8} textAnchor="middle" className="obs-chart-axis-text">
                {point.label}
              </text>
            ) : null
          })}

          {active !== null ? (
            <line
              x1={activeX}
              x2={activeX}
              y1={PAD.top}
              y2={PAD.top + PLOT_H}
              className="obs-chart-guide"
            />
          ) : null}

          {points.map((point, index) => {
            const x = xFor(index)
            const y = cachedTop[index][1]
            const text = pointText(point)
            return (
              <g
                key={point.key}
                className="obs-chart-point"
                data-testid="settings-audit-chart-point"
                data-date={point.date}
                tabIndex={0}
                role="img"
                aria-label={text}
                onMouseEnter={() => setActive(index)}
                onMouseLeave={() => setActive((current) => (current === index ? null : current))}
                onFocus={() => setActive(index)}
                onBlur={() => setActive((current) => (current === index ? null : current))}
              >
                <title>{text}</title>
                <rect
                  x={x - Math.max(8, PLOT_W / Math.max(1, points.length) / 2)}
                  y={PAD.top}
                  width={Math.max(16, PLOT_W / Math.max(1, points.length))}
                  height={PLOT_H}
                  fill="transparent"
                />
                <circle cx={x} cy={y} r={active === index ? 4.5 : 3} className="obs-chart-dot" />
              </g>
            )
          })}
        </svg>

        {activePoint ? (
          <div
            className="obs-chart-tooltip"
            data-testid="settings-audit-chart-tooltip"
            role="status"
            style={{ left: `${tooltipLeft}%` }}
          >
            <b>{activePoint.date}</b>
            <span>
              {t('settings.obs.chartTotal')} {formatTokenAmount(activePoint.input + activePoint.output)}
            </span>
            <span>
              {t('settings.obs.input')} {formatTokenAmount(activePoint.input)} · {t('settings.obs.output')}{' '}
              {formatTokenAmount(activePoint.output)}
            </span>
            <span>
              {t('settings.obs.cached')} {formatTokenAmount(activePoint.cached)} · {t('settings.obs.calls')}{' '}
              {formatCount(activePoint.calls)}
            </span>
            <span>
              {t('settings.obs.cost')} {formatCost(activePoint.cost)}
            </span>
          </div>
        ) : null}
      </div>

      <div className="obs-chart-legend">
        <span>
          <i className="is-input" />
          {t('settings.obs.input')}
        </span>
        <span>
          <i className="is-output" />
          {t('settings.obs.output')}
        </span>
        <span>
          <i className="is-cached" />
          {t('settings.obs.cached')}
        </span>
      </div>
    </div>
  )
}
