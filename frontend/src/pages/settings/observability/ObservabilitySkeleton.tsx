import { useI18n } from '../../../i18n/LanguageProvider'

export type ObservabilityTab = 'usage' | 'traces' | 'executions'

export default function ObservabilitySkeleton({ tab }: { tab: ObservabilityTab }) {
  const { t } = useI18n()

  return (
    <div
      className="obs-skeleton"
      data-testid="settings-observability-skeleton"
      role="status"
      aria-busy="true"
      aria-label={t('settings.obs.skeletonAria')}
    >
      <span className="st-sr-only">{t('settings.obs.loading')}</span>
      {tab === 'usage' ? (
        <>
          <div className="card obs-skeleton-card">
            <div className="obs-skeleton-head">
              <span className="obs-skel obs-skel-title" />
              <span className="obs-skel obs-skel-pill" />
            </div>
            <div className="obs-skeleton-stats">
              {[0, 1, 2, 3].map((index) => (
                <div key={index} className="obs-skel-stat">
                  <span className="obs-skel obs-skel-line is-short" />
                  <span className="obs-skel obs-skel-value" />
                  <span className="obs-skel obs-skel-line" />
                </div>
              ))}
            </div>
            <div className="obs-skeleton-chart">
              <span className="obs-skel obs-skel-chart" />
            </div>
          </div>
          <div className="obs-split">
            {[0, 1].map((index) => (
              <div key={index} className="card obs-skeleton-card">
                <div className="obs-skeleton-head">
                  <span className="obs-skel obs-skel-title" />
                </div>
                <div className="obs-skeleton-rows">
                  {[0, 1, 2, 3].map((row) => (
                    <div key={row} className="obs-skel-row">
                      <span className="obs-skel obs-skel-line is-short" />
                      <span className="obs-skel obs-skel-bar" />
                    </div>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </>
      ) : (
        <div className="card obs-skeleton-card">
          <div className="obs-skeleton-head">
            <span className="obs-skel obs-skel-title" />
            <span className="obs-skel obs-skel-pill" />
          </div>
          <div className="obs-skeleton-table">
            {[0, 1, 2, 3, 4, 5].map((row) => (
              <div key={row} className="obs-skel-table-row">
                <span className="obs-skel obs-skel-line is-short" />
                <span className="obs-skel obs-skel-line" />
                <span className="obs-skel obs-skel-line is-short" />
                <span className="obs-skel obs-skel-line is-short" />
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  )
}
