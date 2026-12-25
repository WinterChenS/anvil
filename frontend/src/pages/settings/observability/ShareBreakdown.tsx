import { useI18n } from '../../../i18n/LanguageProvider'
import { formatTokenAmount } from '../../../format/tokens'
import { formatCount } from './format'

export interface ShareItem {
  label: string
  tokens: number
  calls: number
  cached: number
}

const RADIUS = 44
const CIRCUMFERENCE = 2 * Math.PI * RADIUS

export default function ShareBreakdown({
  items,
  label,
  testId,
}: {
  items: ShareItem[]
  /** Human label for the dimension, e.g. "By model". */
  label: string
  testId?: string
}) {
  const { t } = useI18n()
  const total = items.reduce((sum, item) => sum + item.tokens, 0)
  const safeTotal = total > 0 ? total : 1
  let offset = 0

  return (
    <div className="obs-share" data-testid={testId}>
      <div className="obs-share-donut">
        <svg
          viewBox="0 0 120 120"
          role="img"
          aria-label={t('settings.obs.shareAria', { label })}
          className="obs-donut"
        >
          <circle cx="60" cy="60" r={RADIUS} className="obs-donut-track" />
          {items.map((item, index) => {
            const fraction = item.tokens / safeTotal
            const length = Math.max(0, fraction * CIRCUMFERENCE - (items.length > 1 ? 1.5 : 0))
            const dashOffset = -offset
            offset += fraction * CIRCUMFERENCE
            return (
              <circle
                key={`${item.label}-${index}`}
                cx="60"
                cy="60"
                r={RADIUS}
                className={`obs-donut-seg is-${index % 6}`}
                strokeDasharray={`${length} ${CIRCUMFERENCE}`}
                strokeDashoffset={dashOffset}
                transform="rotate(-90 60 60)"
              >
                <title>{`${item.label} · ${formatTokenAmount(item.tokens)} · ${((fraction || 0) * 100).toFixed(1)}%`}</title>
              </circle>
            )
          })}
        </svg>
        <div className="obs-donut-center">
          <b>{formatTokenAmount(total)}</b>
          <span>{t('settings.obs.shareTotal')}</span>
        </div>
      </div>

      <ol className="obs-share-list">
        {items.map((item, index) => {
          const percent = total > 0 ? (item.tokens / total) * 100 : 0
          return (
            <li key={`${item.label}-${index}`} className="obs-share-row">
              <span className={`obs-share-dot is-${index % 6}`} aria-hidden="true" />
              <div className="obs-share-main">
                <div className="obs-share-head">
                  <span className="obs-share-label" title={item.label}>
                    {item.label}
                  </span>
                  <span className="obs-share-percent">{percent.toFixed(1)}%</span>
                </div>
                <span className="obs-share-bar" aria-hidden="true">
                  <i className={`is-${index % 6}`} style={{ width: `${Math.max(2, percent)}%` }} />
                </span>
                <span className="obs-share-note">
                  {formatTokenAmount(item.tokens)} · {formatCount(item.calls)} · {t('settings.obs.cached')}{' '}
                  {formatTokenAmount(item.cached)}
                </span>
              </div>
            </li>
          )
        })}
      </ol>
    </div>
  )
}
