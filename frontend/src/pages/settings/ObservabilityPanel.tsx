import { useEffect, useState } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  describeSessionError,
  exportSessionAudit,
  sessionAudit,
  type AuditPeriod,
  type AuditReport,
  type AuditShare,
} from '../../chat/client'
import { formatTokenAmount } from '../../format/tokens'
import { Card, Empty } from './SettingsPrimitives'
import {
  sampleAgentBars,
  sampleExecutions,
  sampleTraces,
  sampleUsage,
  sampleUsageBars,
  sampleUsageChart,
} from './settingsData'
import ObservabilitySkeleton, { type ObservabilityTab } from './observability/ObservabilitySkeleton'
import ShareBreakdown, { type ShareItem } from './observability/ShareBreakdown'
import StatGrid, { type StatItem } from './observability/StatGrid'
import UsageChart, { type UsageChartPoint } from './observability/UsageChart'
import { formatCount, formatDuration } from './observability/format'
import './observability.css'

const EXEC_PAGE_SIZE = 100

function sampleStatIcon(key: string): string {
  if (key === 'tokens') return 'layers'
  if (key === 'cost') return 'zap'
  if (key === 'calls') return 'message'
  return 'terminal'
}

function sampleStatTone(key: string): StatItem['tone'] {
  if (key === 'tokens') return 'accent'
  if (key === 'cost') return 'warn'
  if (key === 'calls') return 'neutral'
  return 'success'
}

function sampleStatMeter(key: string): number {
  if (key === 'tokens') return 78
  if (key === 'cost') return 58
  if (key === 'calls') return 64
  return 66
}

function durationPercent(value: number, max: number): number {
  if (!Number.isFinite(value) || value <= 0 || max <= 0) return 0
  return Math.max(3, Math.min(100, (value / max) * 100))
}

export default function ObservabilityPanel({
  sample,
  onNotice,
}: {
  sample: boolean
  onNotice: (message: string, kind?: 'info' | 'ok' | 'error', path?: string) => void
}) {
  const { t } = useI18n()
  const [tab, setTab] = useState<ObservabilityTab>('usage')
  const [period, setPeriod] = useState<AuditPeriod>('7')
  const [report, setReport] = useState<AuditReport | null>(null)
  const [loading, setLoading] = useState(!sample)
  const [failed, setFailed] = useState('')
  const [exporting, setExporting] = useState(false)
  const [execLimit, setExecLimit] = useState(EXEC_PAGE_SIZE)

  // The sample route keeps its fixtures for design comparison. A real window
  // reads the ledger instead: every number below comes from a usage event, a
  // run row or a tool call, never from a seeded chart.
  useEffect(() => {
    if (sample) {
      setLoading(false)
      return
    }
    let cancelled = false
    setLoading(true)
    setFailed('')
    sessionAudit(period)
      .then((next) => {
        if (!cancelled) setReport(next)
      })
      .catch((cause: unknown) => {
        if (!cancelled) setFailed(describeSessionError(cause))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [sample, period])

  useEffect(() => {
    setExecLimit(EXEC_PAGE_SIZE)
  }, [period])

  const changePeriod = (next: AuditPeriod) => {
    if (next === period) return
    if (!sample) setLoading(true)
    setFailed('')
    setPeriod(next)
  }

  const exportRows = async () => {
    if (sample) {
      onNotice(t('settings.notice.exportCsv'))
      return
    }
    setExporting(true)
    try {
      const result = await exportSessionAudit(period)
      onNotice(t('settings.obs.exported', { count: result.rows, path: result.path }), 'ok', result.path)
    } catch (cause) {
      onNotice(t('settings.obs.exportFailed', { message: describeSessionError(cause) }), 'error')
    } finally {
      setExporting(false)
    }
  }

  const totals = report?.usage.totals
  const hasAny =
    !!totals && (totals.calls > 0 || totals.tools > 0 || report.traces.length > 0 || report.executions.length > 0)
  // Cache hit rate is a ratio over input tokens: the cache can only save what
  // would otherwise have been sent. A provider that reports no counters must
  // read as "—", never as 0%.
  const cacheRate =
    totals && totals.reported && totals.cached + totals.input > 0
      ? (totals.cached / (totals.cached + totals.input)) * 100
      : null

  const liveStats: StatItem[] = totals
    ? [
        {
          key: 'tokens',
          label: t('settings.obs.tokens'),
          value: totals.reported ? formatTokenAmount(totals.tokens) : '—',
          sub: totals.reported
            ? `${t('settings.obs.input')} ${formatTokenAmount(totals.input)} · ${t('settings.obs.output')} ${formatTokenAmount(totals.output)} · ${t('settings.obs.cached')} ${formatTokenAmount(totals.cached)}`
            : t('settings.obs.noTokens'),
          icon: 'layers',
          tone: 'accent',
          meter:
            totals.reported && totals.input + totals.output + totals.cached > 0
              ? (totals.input / (totals.input + totals.output + totals.cached)) * 100
              : 0,
        },
        {
          key: 'cache',
          label: t('settings.obs.cache'),
          value: cacheRate === null ? '—' : `${cacheRate.toFixed(1)}%`,
          sub:
            cacheRate === null
              ? t('settings.obs.cacheNone')
              : t('settings.obs.cacheSub', {
                  cached: formatTokenAmount(totals.cached),
                  input: formatTokenAmount(totals.input),
                }),
          icon: 'database',
          tone: 'success',
          meter: cacheRate ?? 0,
        },
        {
          key: 'calls',
          label: t('settings.obs.calls'),
          value: formatCount(totals.calls),
          sub: `${report?.usage.days.length ?? 0} ${t('settings.obs.usageSub')}`,
          icon: 'message',
          tone: 'neutral',
          meter: totals.calls + totals.tools > 0 ? (totals.calls / (totals.calls + totals.tools)) * 100 : 0,
        },
        {
          key: 'tools',
          label: t('settings.obs.tools'),
          value: formatCount(totals.tools),
          sub: `${formatCount(totals.tools)} ${t('settings.obs.tab.executions')}`,
          icon: 'terminal',
          tone: 'warn',
          meter: totals.calls + totals.tools > 0 ? (totals.tools / (totals.calls + totals.tools)) * 100 : 0,
        },
      ]
    : []

  const sampleStats: StatItem[] = sampleUsage.map((entry) => ({
    key: entry.key,
    label: t(`settings.obs.${entry.key}` as MessageKey),
    value: entry.value,
    sub: t(entry.subKey as MessageKey),
    icon: sampleStatIcon(entry.key),
    tone: sampleStatTone(entry.key),
    meter: sampleStatMeter(entry.key),
  }))

  const liveChartPoints: UsageChartPoint[] = (report?.usage.days ?? []).map((day) => ({
    key: day.date,
    label: day.date.slice(5),
    date: day.date,
    input: day.input,
    output: day.output,
    cached: day.cached,
    cost: day.cost,
    calls: day.calls,
  }))

  const sampleChartPoints: UsageChartPoint[] = sampleUsageChart.map((point) => {
    const label = point.label.startsWith('settings.') ? t(point.label as MessageKey) : point.label
    return {
      key: point.label,
      label,
      date: label,
      input: point.input,
      output: point.output,
      cached: point.cached,
      cost: point.cost,
      calls: point.calls,
    }
  })

  const shareItems = (rows: AuditShare[] | undefined, fallback: string): ShareItem[] =>
    (rows ?? []).map((row) => ({
      label: row.label || fallback,
      tokens: row.tokens,
      calls: row.calls,
      cached: row.cached,
    }))

  const sampleModelItems: ShareItem[] = sampleUsageBars.map((entry) => ({
    label: entry.label.startsWith('settings.') ? t(entry.label as MessageKey) : entry.label,
    tokens: entry.tokens,
    calls: entry.calls,
    cached: entry.cached,
  }))

  const sampleAgentItems: ShareItem[] = sampleAgentBars.map((entry) => ({
    label: entry.label.startsWith('settings.') ? t(entry.label as MessageKey) : entry.label,
    tokens: entry.tokens,
    calls: entry.calls,
    cached: entry.cached,
  }))

  const modelItems = shareItems(report?.usage.by_model, t('settings.obs.unknownModel'))
  const agentItems = shareItems(report?.usage.by_agent, t('settings.obs.unknownAgent'))

  const statusLine = loading
    ? t('settings.obs.loading')
    : failed
      ? t('settings.obs.failed', { message: failed })
      : !hasAny
        ? t('settings.obs.realEmpty')
        : ''

  const traces = report?.traces ?? []
  const executions = report?.executions ?? []
  const maxTraceDuration = Math.max(1, ...traces.map((trace) => trace.duration_ms))
  const maxExecDuration = Math.max(1, ...executions.map((row) => row.duration_ms ?? 0))
  const visibleExecutions = executions.slice(0, execLimit)

  return (
    <div className="st-stack obs-panel">
      <div className="st-tabs" role="tablist" aria-label={t('settings.obs.label')}>
        {(['usage', 'traces', 'executions'] as ObservabilityTab[]).map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={`st-tab${tab === id ? ' is-active' : ''}`}
            onClick={() => setTab(id)}
          >
            {t(`settings.obs.tab.${id}` as MessageKey)}
          </button>
        ))}
      </div>

      {!sample && loading ? (
        <ObservabilitySkeleton tab={tab} />
      ) : (
        <>
          {tab === 'usage' ? (
            <>
              <Card
                title={t('settings.obs.usageTitle')}
                sub={sample ? t('settings.obs.usageSub') : t('settings.obs.liveSub')}
                testId="settings-usage"
                actions={
                  <>
                    <select
                      className="st-select st-select-sm"
                      aria-label={t('settings.obs.period')}
                      data-testid="settings-audit-period"
                      value={period}
                      onChange={(event) => changePeriod(event.target.value as AuditPeriod)}
                    >
                      <option value="7">{t('settings.obs.period7')}</option>
                      <option value="30">{t('settings.obs.period30')}</option>
                      <option value="month">{t('settings.obs.periodMonth')}</option>
                    </select>
                    <button
                      type="button"
                      className="st-btn st-btn-sm st-btn-ghost"
                      data-testid="settings-audit-export"
                      disabled={exporting}
                      onClick={() => void exportRows()}
                    >
                      <Icon name="download" size={12} />
                      {t('settings.obs.export')}
                    </button>
                  </>
                }
              >
                {sample ? (
                  <>
                    <StatGrid items={sampleStats} />
                    <UsageChart
                      points={sampleChartPoints}
                      ariaLabel={t('settings.obs.chartAria')}
                      emptyLabel={t('settings.obs.chartEmpty')}
                    />
                  </>
                ) : statusLine ? (
                  <Empty text={statusLine} testId="settings-usage-empty" />
                ) : (
                  <>
                    <StatGrid items={liveStats} testId="settings-audit-totals" />
                    <UsageChart
                      points={liveChartPoints}
                      ariaLabel={t('settings.obs.chartAria')}
                      emptyLabel={t('settings.obs.chartEmpty')}
                    />
                  </>
                )}
              </Card>

              {sample || !statusLine ? (
                <div className="obs-split">
                  <Card title={t('settings.obs.byModel')} testId="settings-usage-model">
                    {sample ? (
                      <ShareBreakdown
                        items={sampleModelItems}
                        label={t('settings.obs.byModel')}
                        testId="settings-audit-by-model"
                      />
                    ) : modelItems.length ? (
                      <ShareBreakdown
                        items={modelItems}
                        label={t('settings.obs.byModel')}
                        testId="settings-audit-by-model"
                      />
                    ) : (
                      <Empty text={t('settings.obs.byModelEmpty')} />
                    )}
                  </Card>
                  <Card title={t('settings.obs.byAgent')} testId="settings-usage-agent">
                    {sample ? (
                      <ShareBreakdown
                        items={sampleAgentItems}
                        label={t('settings.obs.byAgent')}
                        testId="settings-audit-by-agent"
                      />
                    ) : agentItems.length ? (
                      <ShareBreakdown
                        items={agentItems}
                        label={t('settings.obs.byAgent')}
                        testId="settings-audit-by-agent"
                      />
                    ) : (
                      <Empty text={t('settings.obs.byAgentEmpty')} />
                    )}
                  </Card>
                </div>
              ) : null}
            </>
          ) : null}

          {tab === 'traces' ? (
            <Card title={t('settings.obs.tracesTitle')} sub={t('settings.obs.tracesSub')} testId="settings-traces">
              {sample ? (
                <div className="st-table-wrap">
                  <table className="st-table obs-table">
                    <thead>
                      <tr>
                        <th>{t('settings.obs.traceId')}</th>
                        <th>{t('settings.obs.traceSession')}</th>
                        <th>{t('settings.obs.traceSteps')}</th>
                        <th>{t('settings.obs.traceDuration')}</th>
                        <th>{t('settings.obs.traceState')}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {sampleTraces.map((trace) => (
                        <tr key={trace.id} data-testid="settings-trace-row">
                          <td className="mono">{trace.id}</td>
                          <td>
                            <div className="st-row-title">{trace.session}</div>
                            <div className="st-row-sub">{trace.agent}</div>
                          </td>
                          <td>
                            <span className="st-trace-bars">
                              {trace.steps.map((width, index) => (
                                <i
                                  key={`${trace.id}-${index}`}
                                  style={{ width: `${width}%` }}
                                  className={index % 2 === 0 ? 'is-in' : 'is-out'}
                                />
                              ))}
                            </span>
                          </td>
                          <td className="mono">{trace.duration}</td>
                          <td>
                            <span className={`st-badge is-${trace.state}`}>
                              <i />
                              {t(
                                trace.state === 'warn'
                                  ? 'settings.obs.state.waiting'
                                  : trace.state === 'success'
                                    ? 'settings.obs.state.done'
                                    : 'settings.obs.state.failed',
                              )}
                            </span>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : statusLine ? (
                <Empty text={statusLine} testId="settings-traces-empty" />
              ) : traces.length === 0 ? (
                <Empty text={t('settings.obs.realEmpty')} testId="settings-traces-empty" />
              ) : (
                <div className="st-table-wrap">
                  <table className="st-table obs-table">
                    <thead>
                      <tr>
                        <th>{t('settings.obs.traceId')}</th>
                        <th>{t('settings.obs.traceSession')}</th>
                        <th>{t('settings.obs.traceSteps')}</th>
                        <th>{t('settings.obs.traceDuration')}</th>
                        <th>{t('settings.obs.traceState')}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {traces.map((trace) => (
                        <tr key={trace.id} data-testid="settings-trace-row">
                          <td className="mono">{trace.id.slice(0, 8)}</td>
                          <td>
                            <div className="st-row-title">{trace.session || '—'}</div>
                            <div className="st-row-sub">{trace.model || t('settings.obs.unknownModel')}</div>
                          </td>
                          <td className="mono">{trace.steps}</td>
                          <td className="mono">
                            <span className="obs-duration">
                              <span>{formatDuration(trace.duration_ms)}</span>
                              <span className="obs-duration-bar" aria-hidden="true">
                                <i style={{ width: `${durationPercent(trace.duration_ms, maxTraceDuration)}%` }} />
                              </span>
                            </span>
                          </td>
                          <td>
                            <span className={`st-badge is-${trace.state}`}>
                              <i />
                              {t(
                                trace.state === 'warn'
                                  ? 'settings.obs.state.waiting'
                                  : trace.state === 'success'
                                    ? 'settings.obs.state.done'
                                    : 'settings.obs.state.failed',
                              )}
                            </span>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </Card>
          ) : null}

          {tab === 'executions' ? (
            <Card title={t('settings.obs.execTitle')} sub={t('settings.obs.execSub')} testId="settings-executions">
              {sample ? (
                <div className="st-table-wrap">
                  <table className="st-table obs-table">
                    <thead>
                      <tr>
                        <th>{t('settings.obs.execTime')}</th>
                        <th>{t('settings.obs.execAction')}</th>
                        <th>{t('settings.obs.execActor')}</th>
                        <th>{t('settings.obs.execPolicy')}</th>
                        <th>{t('settings.obs.execResult')}</th>
                        <th className="st-num">{t('settings.obs.traceDuration')}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {sampleExecutions.map((entry) => (
                        <tr key={entry.time} data-testid="settings-execution-row">
                          <td className="mono st-row-sub">{entry.time}</td>
                          <td>
                            <div className="mono">{entry.action}</div>
                            <div className="st-row-sub">{entry.subject}</div>
                          </td>
                          <td>{entry.actor}</td>
                          <td>
                            <span className={`st-badge${entry.policy === 'user' ? ' is-warn' : ''}`}>
                              {t(
                                entry.policy === 'user'
                                  ? 'settings.obs.policy.user'
                                  : entry.policy === 'low'
                                    ? 'settings.obs.policy.low'
                                    : 'settings.obs.policy.allowed',
                              )}
                            </span>
                          </td>
                          <td>
                            <span className={`st-badge ${entry.result === 'success' ? 'is-success' : 'is-danger'}`}>
                              {t(
                                entry.result === 'success'
                                  ? 'settings.obs.result.success'
                                  : 'settings.obs.result.exit1',
                              )}
                            </span>
                          </td>
                          <td className="st-num mono">{entry.duration}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              ) : statusLine ? (
                <Empty text={statusLine} testId="settings-executions-empty" />
              ) : executions.length === 0 ? (
                <Empty text={t('settings.obs.noExecRows')} testId="settings-executions-empty" />
              ) : (
                <>
                  <div className="st-table-wrap">
                    <table className="st-table obs-table">
                      <thead>
                        <tr>
                          <th>{t('settings.obs.execTime')}</th>
                          <th>{t('settings.obs.execAction')}</th>
                          <th>{t('settings.obs.execActor')}</th>
                          <th>{t('settings.obs.execResult')}</th>
                          <th className="st-num">{t('settings.obs.traceDuration')}</th>
                        </tr>
                      </thead>
                      <tbody>
                        {visibleExecutions.map((row, index) => (
                          <tr key={`${row.at}-${index}`} data-testid="settings-execution-row">
                            <td className="mono st-row-sub">{row.at.slice(0, 19).replace('T', ' ')}</td>
                            <td>
                              <div className="mono">{row.action}</div>
                              <div className="st-row-sub">{row.subject || row.session || '—'}</div>
                            </td>
                            <td>{row.model || t('settings.obs.unknownModel')}</td>
                            <td>
                              <span
                                className={`st-badge ${row.ok === true ? 'is-success' : row.ok === false ? 'is-danger' : 'is-warn'}`}
                              >
                                {t(
                                  row.ok === true
                                    ? 'settings.obs.result.success'
                                    : row.ok === false
                                      ? 'settings.obs.result.failed'
                                      : 'settings.obs.result.running',
                                )}
                              </span>
                            </td>
                            <td className="st-num mono">
                              <span className="obs-duration is-end">
                                <span>{row.duration_ms === null ? '—' : formatDuration(row.duration_ms)}</span>
                                {row.duration_ms !== null ? (
                                  <span className="obs-duration-bar" aria-hidden="true">
                                    <i
                                      style={{
                                        width: `${durationPercent(row.duration_ms, maxExecDuration)}%`,
                                      }}
                                    />
                                  </span>
                                ) : null}
                              </span>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                  {executions.length > EXEC_PAGE_SIZE ? (
                    <div className="obs-table-foot">
                      <span className="st-row-sub">
                        {t('settings.obs.showingCount', {
                          shown: visibleExecutions.length,
                          total: executions.length,
                        })}
                      </span>
                      {visibleExecutions.length < executions.length ? (
                        <button
                          type="button"
                          className="st-btn st-btn-sm st-btn-ghost"
                          data-testid="settings-executions-show-more"
                          onClick={() => setExecLimit((current) => current + EXEC_PAGE_SIZE)}
                        >
                          {t('settings.obs.showMore')}
                        </button>
                      ) : null}
                    </div>
                  ) : null}
                </>
              )}
            </Card>
          ) : null}
        </>
      )}
    </div>
  )
}
