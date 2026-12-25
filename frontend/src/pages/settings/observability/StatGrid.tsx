import Icon from '../../../shell/Icon'

export interface StatItem {
  key: string
  label: string
  value: string
  sub: string
  icon: string
  tone?: 'accent' | 'success' | 'warn' | 'danger' | 'neutral'
  /** Optional 0–100 share/ratio rendered as a quiet meter under the copy. */
  meter?: number
}

export default function StatGrid({ items, testId }: { items: StatItem[]; testId?: string }) {
  return (
    <div className="obs-stats" data-testid={testId}>
      {items.map((item) => (
        <div key={item.key} className={`obs-stat is-${item.tone ?? 'neutral'}`}>
          <div className="obs-stat-head">
            <span className="obs-stat-icon" aria-hidden="true">
              <Icon name={item.icon} size={14} />
            </span>
            <span className="obs-stat-label">{item.label}</span>
          </div>
          <b className="obs-stat-value">{item.value}</b>
          <small className="obs-stat-sub">{item.sub}</small>
          {item.meter !== undefined ? (
            <span className="obs-stat-meter" aria-hidden="true">
              <i style={{ width: `${Math.max(0, Math.min(100, item.meter))}%` }} />
            </span>
          ) : null}
        </div>
      ))}
    </div>
  )
}
