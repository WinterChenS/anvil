import { useI18n } from '../../i18n/LanguageProvider'

export default function MemorySkeleton() {
  const { t } = useI18n()

  return (
    <div
      className="memory-skeleton"
      data-testid="memory-skeleton"
      role="status"
      aria-busy="true"
      aria-label={t('memory.skeletonAria')}
    >
      <span className="st-sr-only">{t('memory.loading')}</span>

      <div className="card memory-skeleton-hero">
        <div className="memory-skeleton-head">
          <span className="memory-skel is-avatar" />
          <div className="memory-skeleton-lines">
            <span className="memory-skel is-title" />
            <span className="memory-skel is-line is-short" />
          </div>
        </div>
        <div className="memory-skeleton-stats">
          {[0, 1, 2].map((index) => (
            <div key={index} className="memory-skel-stat">
              <span className="memory-skel is-line is-short" />
              <span className="memory-skel is-value" />
            </div>
          ))}
        </div>
      </div>

      <div className="memory-skeleton-switches">
        {[0, 1].map((index) => (
          <div key={index} className="card memory-skeleton-switch">
            <span className="memory-skel is-avatar" />
            <div className="memory-skeleton-lines">
              <span className="memory-skel is-line is-short" />
              <span className="memory-skel is-line" />
            </div>
            <span className="memory-skel is-toggle" />
          </div>
        ))}
      </div>

      <div className="card memory-skeleton-list">
        <div className="memory-skeleton-list-head">
          <span className="memory-skel is-title" />
          <span className="memory-skel is-pill" />
        </div>
        <div className="memory-skeleton-rows">
          {[0, 1, 2].map((index) => (
            <div key={index} className="memory-skeleton-row">
              <span className="memory-skel is-badge" />
              <div className="memory-skeleton-lines">
                <span className="memory-skel is-line" />
                <span className="memory-skel is-line is-short" />
              </div>
              <span className="memory-skel is-actions" />
            </div>
          ))}
        </div>
      </div>
    </div>
  )
}
