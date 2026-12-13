import { useEffect, useMemo, useRef, useState, type FocusEvent, type MouseEvent } from 'react'
import { Link, useLocation, useNavigate } from 'react-router-dom'
import { WORKBENCH_ROUTE } from '../../shell/routes'
import Icon from '../../shell/Icon'
import { useI18n } from '../../i18n/LanguageProvider'
import { useChatHistory } from '../../chat/ChatHistoryProvider'
import { runnableRuntimes, useCatalog } from '../../catalog/useCatalog'
import { chatReadiness, type ChatReadiness } from '../chat/ChatPage'
import type { MessageKey } from '../../i18n/catalogue'
import {
  formatBytes,
  formatCount,
  formatDay,
  formatTokens,
  hasWorkbenchHost,
  loadWorkbenchOverview,
  monthOf,
  relativeTime,
  type WorkbenchOverview,
  type WorkbenchWeeks,
} from './client'
import { sampleWorkbench } from './sampleData'
import './workbench.css'

export function useWorkbenchSample(): boolean {
  const location = useLocation()
  if (location.pathname === '/__sample/workbench') return true
  return new URLSearchParams(location.search).get('sample') === 'workbench'
}

/** `09:00` in the viewer's clock, from a UTC ledger stamp. */
function clockOf(stamp: string): string {
  const time = Date.parse(stamp)
  if (!Number.isFinite(time)) return '—'
  return new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' }).format(new Date(time))
}

/** The last path segment: a project is named by its folder, not its full path. */
function folderName(path: string): string {
  if (!path) return ''
  const parts = path.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] ?? ''
}

function scheduleStatus(
  row: { lastStatus: string; enabled: boolean },
  t: (key: MessageKey) => string,
): string {
  if (row.lastStatus === 'running') return t('workbench.schedules.running')
  if (row.lastStatus === 'success') return t('workbench.schedules.success')
  if (row.lastStatus === 'failed' || row.lastStatus === 'unknown') return t('workbench.schedules.failed')
  return row.enabled ? t('workbench.schedules.never') : t('workbench.schedules.paused')
}

type StatKey = 'sessions' | 'toolCalls' | 'tokens' | 'pending'
type ButtonMode = 'sample' | 'live' | 'unavailable'

/**
 * What the page can say about a number.
 *
 * `zero` is a measured zero, `missing` means the source that would count it does
 * not exist in this build, and `failed` means the read itself failed. They used
 * to share one "0" cell, which let a broken ledger look like a quiet week.
 */
type StatState = 'value' | 'zero' | 'missing'

/** Which read the numbers came from; the stats render differently for each. */
type ReadPhase = 'sample' | 'live' | 'loading' | 'failed'

/**
 * The five first-screen situations W1 defines.
 *
 * `checking` is transient and never one of the four named states: it only owns
 * the block while the first read is in flight.
 */
type NextState = 'checking' | 'failed' | 'noRuntime' | 'noModel' | 'readyEmpty' | 'readyHistory'

interface StatView {
  key: StatKey
  value: string
  sub: string
  state: StatState
}

interface CellView {
  date: string
  count: number
  level: number
  future: boolean
  label: string
  detail: string
}

interface ActivityView {
  cells: CellView[]
  weeks: number
  total: string
  activeDays: string
  streak: string
  monthLabels: Array<{ column: number; label: string }>
}

interface ChatView {
  id: string
  title: string
  /** `agent · time · turns`, the line the chat page's header would show. */
  meta: string
  /** Just the stamp part of `meta`, for the "last active" line. */
  time: string
  /** Folder the session ran in; empty when the ledger row has none. */
  project: string
  pending: number
  running: boolean
}

interface ArtifactView {
  name: string
  ext: string
  /** Conversation that wrote the file — the closest thing to a project label. */
  session: string
  size: string
  time: string
}

interface AgentView {
  initial: string
  name: string
  meta: string
  ready: boolean
  label: string
}

interface ScheduleView {
  time: string
  title: string
  sub: string
  state: 'done' | 'now' | 'upcoming'
}

/** One row of the "services and quota" list. Runtime lives in the sidebar. */
interface ServiceView {
  label: string
  value: string
  live: boolean
}

/** Everything the page renders. Both the sample fixtures and the real ledger
 *  are mapped into this shape, so no card can accidentally render a fixture
 *  when the real entry is open. */
interface WorkbenchView {
  greetingName?: string
  stats: StatView[]
  activity: ActivityView
  /** Up to five, newest first; the real ledger only sends five. */
  chats: ChatView[]
  artifacts: ArtifactView[]
  agents: AgentView[]
  schedules: ScheduleView[]
  services: ServiceView[]
  quota: string
  /** Ledger-wide unresolved approvals, not just the rows on screen. */
  pendingTotal: number
  empty: {
    chats: string
    artifacts: string
    schedules: string
    services: string
    activity: string
  }
  foot: string
  sourceNote: string
}

interface Actions {
  mode: ButtonMode
  notice: (message: string) => void
  go: (path: string) => void
  newChat: () => void
  resume: (id: string) => void
}

const STAT_LABELS: Record<StatKey, MessageKey> = {
  sessions: 'workbench.stats.sessions',
  toolCalls: 'workbench.stats.toolCalls',
  tokens: 'workbench.stats.tokens',
  pending: 'workbench.stats.pending',
}

function greetingKey(now = new Date()): MessageKey {
  const hour = now.getHours()
  if (hour < 12) return 'workbench.greeting.morning'
  if (hour < 18) return 'workbench.greeting.afternoon'
  return 'workbench.greeting.evening'
}

function activityLevel(count: number): number {
  if (!count) return 0
  if (count <= 3) return 1
  if (count <= 6) return 2
  if (count <= 10) return 3
  return 4
}

function dayCount(date: Date): number {
  const seed = date.getFullYear() * 19 + (date.getMonth() + 1) * 37 + date.getDate() * 53
  const weekday = date.getDay()
  if (seed % 7 === 0 || (weekday === 0 && seed % 3 === 0)) return 0
  let base = (seed % 9) + 1
  if (weekday === 0 || weekday === 6) base = Math.max(1, Math.floor(base * 0.55))
  if (seed % 13 === 0) base += 8
  return base
}

function monthLabels(cells: CellView[], language: string): Array<{ column: number; label: string }> {
  const labels: Array<{ column: number; label: string }> = []
  let previous = ''
  cells.forEach((cell, index) => {
    if (index % 7 !== 0) return
    const month = monthOf(cell.date, language)
    if (month !== previous) {
      labels.push({ column: Math.floor(index / 7) + 1, label: month })
      previous = month
    }
  })
  return labels
}

/** Design-only fixtures, isolated behind `/?sample=workbench`. */
function sampleView(
  weeks: WorkbenchWeeks,
  language: string,
  t: (key: MessageKey, params?: Record<string, string | number>) => string,
): WorkbenchView {
  const today = new Date()
  today.setHours(12, 0, 0, 0)
  const end = new Date(today)
  end.setDate(end.getDate() + (6 - end.getDay()))
  const start = new Date(end)
  start.setDate(start.getDate() - weeks * 7 + 1)
  const cells: CellView[] = []
  for (let week = 0; week < weeks; week += 1) {
    const weekStart = new Date(start)
    weekStart.setDate(start.getDate() + week * 7)
    for (let day = 0; day < 7; day += 1) {
      const date = new Date(weekStart)
      date.setDate(weekStart.getDate() + day)
      const future = date > today
      const dateKey = `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`
      const count = future ? 0 : dayCount(date)
      cells.push({
        date: dateKey,
        count,
        level: activityLevel(count),
        future,
        label: `${formatDay(dateKey, language)} · ${count}`,
        detail: '',
      })
    }
  }
  return {
    greetingName: sampleWorkbench.greetingName,
    stats: sampleWorkbench.stats.map((stat) => ({
      key: stat.key,
      value: stat.value,
      sub: t(stat.sub as MessageKey),
      state: 'value',
    })),
    activity: {
      cells,
      weeks,
      total: sampleWorkbench.activity.completed,
      activeDays: sampleWorkbench.activity.activeDays,
      streak: sampleWorkbench.activity.streak,
      monthLabels: monthLabels(cells, language),
    },
    chats: sampleWorkbench.chats.map((chat) => ({
      id: chat.title,
      title: chat.title,
      meta: chat.meta,
      time: chat.time,
      project: '',
      pending: chat.status === 'pending' ? 1 : 0,
      running: false,
    })),
    artifacts: sampleWorkbench.artifacts.map((artifact) => {
      const [session = '', size = '', time = ''] = artifact.meta.split(' · ')
      return { name: artifact.name, ext: artifact.extension, session, size, time }
    }),
    agents: sampleWorkbench.agents.map((agent) => ({
      initial: agent.initial,
      name: agent.name,
      meta: agent.meta,
      ready: true,
      label: '',
    })),
    schedules: sampleWorkbench.schedules.map((schedule) => ({ ...schedule })),
    services: sampleWorkbench.services.map((row) => ({
      label: t(row.labelKey),
      value: row.value,
      live: true,
    })),
    quota: sampleWorkbench.quota,
    pendingTotal: sampleWorkbench.chats.filter((chat) => chat.status === 'pending').length,
    empty: { chats: '', artifacts: '', schedules: '', services: '', activity: '' },
    foot: '',
    sourceNote: '',
  }
}

/** The real entry: one host response, no estimate and no fixture. */
function liveView(
  overview: WorkbenchOverview,
  t: (key: MessageKey, params?: Record<string, string | number>) => string,
  language: string,
  projectOf: (sessionId: string) => string,
): WorkbenchView {
  const { stats, activity, status, sources } = overview
  const cells: CellView[] = activity.cells.map((cell) => ({
    date: cell.date,
    count: cell.count,
    level: activityLevel(cell.count),
    future: cell.future,
    label: t('workbench.activity.cell', {
      date: formatDay(cell.date, language),
      count: formatCount(cell.count, language),
    }),
    detail: t('workbench.activity.cellBreakdown', { runs: cell.runs, tools: cell.tools }),
  }))
  const count = (value: number) => formatCount(value, language)
  const signed = `${stats.sessionsDelta >= 0 ? '+' : ''}${count(stats.sessionsDelta)}`
  const ledger = sources.ledger
  return {
    stats: [
      {
        key: 'sessions',
        value: count(stats.sessionsThisWeek),
        sub:
          stats.sessionsThisWeek > 0
            ? t('workbench.stats.sessionsDeltaLive', { delta: signed })
            : t('workbench.stats.zeroSessions'),
        state: !ledger ? 'missing' : stats.sessionsThisWeek > 0 ? 'value' : 'zero',
      },
      {
        key: 'toolCalls',
        value: count(stats.toolCalls),
        sub:
          stats.toolCalls === 0
            ? t('workbench.stats.zeroTools')
            : stats.toolSuccessRate === null
              ? t('workbench.stats.successRateMissing')
              : t('workbench.stats.successRateLive', { rate: stats.toolSuccessRate.toFixed(1) }),
        state: !ledger ? 'missing' : stats.toolCalls > 0 ? 'value' : 'zero',
      },
      {
        key: 'tokens',
        value: stats.tokensReported ? formatTokens(stats.tokens, language) : '—',
        sub: stats.tokensReported
          ? t('workbench.stats.tokensSubLive', {
              input: formatTokens(stats.tokensInput, language),
              output: formatTokens(stats.tokensOutput, language),
            })
          : t('workbench.stats.tokensMissing'),
        state: !stats.tokensReported ? 'missing' : stats.tokens > 0 ? 'value' : 'zero',
      },
      {
        key: 'pending',
        value: count(stats.pendingApprovals),
        sub:
          stats.pendingApprovals > 0
            ? t('workbench.stats.pendingSubLive')
            : t('workbench.stats.zeroPending'),
        state: !ledger ? 'missing' : stats.pendingApprovals > 0 ? 'value' : 'zero',
      },
    ],
    activity: {
      cells,
      weeks: overview.weeks,
      total: count(activity.total),
      activeDays: count(activity.activeDays),
      streak: count(activity.longestStreak),
      monthLabels: monthLabels(cells, language),
    },
    chats: overview.chats.map((chat) => {
      const time = relativeTime(chat.updatedAt, language) || chat.updatedAt
      return {
        id: chat.id,
        title: chat.title || t('workbench.chats.untitled'),
        meta: t('workbench.chats.meta', {
          agent: chat.agent || chat.model || '—',
          time,
          turns: count(chat.turns),
        }),
        time,
        project: folderName(projectOf(chat.id)),
        pending: chat.pending,
        running: chat.status === 'running',
      }
    }),
    artifacts: overview.artifacts.map((artifact) => ({
      name: artifact.name,
      ext: artifact.ext.toUpperCase() || 'FILE',
      session: artifact.session,
      size: formatBytes(artifact.bytes, language),
      time: relativeTime(artifact.at, language) || artifact.at,
    })),
    agents: overview.agents.map((agent) => ({
      initial: agent.initial || 'A',
      name: agent.name,
      meta: t('workbench.agents.meta', {
        model: agent.model || '—',
        skills: count(agent.skills),
        runs: count(agent.runs),
      }),
      ready: agent.enabled,
      label: agent.enabled ? t('workbench.agents.ready') : t('workbench.agents.disabled'),
    })),
    schedules: overview.schedules.map((row) => ({
      time: clockOf(row.nextRunAt || row.lastRunAt),
      title: row.name,
      sub: t('workbench.schedules.meta', {
        agent: row.agent || '—',
        status: scheduleStatus(row, t),
      }),
      state: row.enabled ? 'upcoming' : 'done',
    })),
    services: [
      {
        label: t('workbench.status.mcp'),
        value: t('workbench.status.mcpValue', {
          connected: count(status.mcpConnected),
          total: count(status.mcpTotal),
        }),
        live: sources.catalog && status.mcpConnected > 0,
      },
      {
        label: t('workbench.status.connectors'),
        value: sources.connectors
          ? t('workbench.status.connectorsValue', { count: count(status.connectorTotal) })
          : t('workbench.status.unavailable'),
        live: sources.connectors && status.connectorTotal > 0,
      },
    ],
    quota: sources.quota ? '—' : t('workbench.status.quotaUnavailable'),
    pendingTotal: stats.pendingApprovals,
    empty: {
      chats: t('workbench.chats.emptyLive'),
      artifacts: t('workbench.artifacts.emptyLive'),
      schedules: t('workbench.schedules.unavailable'),
      services: t('workbench.status.empty'),
      activity: t('workbench.activity.emptyLive'),
    },
    foot: t('workbench.activity.footLive'),
    sourceNote: t('workbench.sources.note'),
  }
}

function WorkbenchStats({ view, phase }: { view: WorkbenchView | null; phase: ReadPhase }) {
  const { t } = useI18n()
  return (
    <section className="wb-stats" aria-labelledby="wb-stats-title">
      <h3 id="wb-stats-title" className="sr-only">
        {t('workbench.stats.title')}
      </h3>
      <div className="wb-stat-grid">
        {Object.entries(STAT_LABELS).map(([key, labelKey]) => {
          const stat = view?.stats.find((entry) => entry.key === key)
          const state: StatState | 'failed' | 'loading' =
            phase === 'failed' ? 'failed' : phase === 'loading' ? 'loading' : (stat?.state ?? 'missing')
          const value =
            state === 'failed' || state === 'loading' || state === 'missing' ? '—' : (stat?.value ?? '—')
          const sub =
            state === 'failed'
              ? t('workbench.stats.readFailed')
              : state === 'loading'
                ? t('workbench.loading')
                : state === 'missing'
                  ? (stat?.sub ?? t('workbench.stats.emptySub'))
                  : (stat?.sub ?? '')
          return (
            <div
              className="wb-stat"
              key={key}
              data-stat={key}
              data-state={state}
              data-source={phase === 'sample' ? 'sample' : phase}
            >
              <div className="wb-stat-label">{t(labelKey)}</div>
              <div className="wb-stat-value">{value}</div>
              <div className="wb-stat-sub">{sub}</div>
            </div>
          )
        })}
      </div>
    </section>
  )
}

interface TooltipState {
  label: string
  detail: string
  left: number
  top: number
}

function ActivityHeatmap({
  view,
  weeks,
  onWeeks,
  refreshing,
}: {
  view: WorkbenchView | null
  weeks: WorkbenchWeeks
  onWeeks: (weeks: WorkbenchWeeks) => void
  refreshing: boolean
}) {
  const { t } = useI18n()
  const cardRef = useRef<HTMLElement>(null)
  const [tooltip, setTooltip] = useState<TooltipState | null>(null)
  const show = (cell: CellView, event: MouseEvent<HTMLButtonElement> | FocusEvent<HTMLButtonElement>) => {
    const card = cardRef.current?.getBoundingClientRect()
    const rect = event.currentTarget.getBoundingClientRect()
    if (!card) return
    setTooltip({
      label: cell.label,
      detail: cell.detail,
      left: Math.max(12, rect.left - card.left - 80 + rect.width / 2),
      top: Math.max(48, rect.top - card.top - 38),
    })
  }
  const hide = () => setTooltip(null)

  return (
    <section className="wb-card wb-activity" aria-labelledby="wb-activity-title" ref={cardRef}>
      <div className="wb-card-head">
        <h3 id="wb-activity-title">{t('workbench.activity.title')}</h3>
        <span className="wb-card-sub">{t('workbench.activity.subtitle')}</span>
        <div className="wb-card-actions">
          {refreshing ? <span className="wb-refreshing" role="status">{t('workbench.refreshing')}</span> : null}
          <select
            className="wb-select"
            aria-label={t('workbench.activity.title')}
            value={weeks}
            disabled={!view}
            onChange={(event) => onWeeks(Number(event.target.value) as WorkbenchWeeks)}
          >
            <option value={12}>{t('workbench.activity.range12')}</option>
            <option value={26}>{t('workbench.activity.range26')}</option>
            <option value={53}>{t('workbench.activity.range53')}</option>
          </select>
        </div>
      </div>
      {!view ? (
        <div className="wb-card-body">
          <p className="wb-empty">{t('workbench.activity.empty')}</p>
        </div>
      ) : (
        <div className="wb-card-body">
          <div className="wb-activity-summary">
            <div>
              <b>
                {t(weeks === 53 ? 'workbench.activity.summaryYear' : 'workbench.activity.summaryWeeks', {
                  count: view.activity.total,
                  weeks,
                })}
              </b>
              <span>{view.foot || t('workbench.activity.foot')}</span>
            </div>
            <div className="wb-activity-metrics">
              <span>
                <b>{view.activity.activeDays}</b>
                <small>{t('workbench.activity.activeDays')}</small>
              </span>
              <span>
                <b>{view.activity.total}</b>
                <small>{t('workbench.activity.completed')}</small>
              </span>
              <span>
                <b>{view.activity.streak}</b>
                <small>{t('workbench.activity.streak')}</small>
              </span>
            </div>
          </div>
          <div className="wb-activity-scroll">
            <div className="wb-activity-chart" style={{ ['--wb-activity-weeks' as string]: weeks }}>
              <div className="wb-activity-months" aria-hidden="true">
                {view.activity.monthLabels.map((marker) => (
                  <span key={`${marker.column}-${marker.label}`} style={{ gridColumn: `${marker.column} / span 4` }}>
                    {marker.label}
                  </span>
                ))}
              </div>
              <div className="wb-activity-row">
                <div className="wb-activity-weekdays" aria-hidden="true">
                  <span>{t('workbench.activity.mon')}</span>
                  <span>{t('workbench.activity.wed')}</span>
                  <span>{t('workbench.activity.fri')}</span>
                </div>
                <div className="wb-activity-grid" role="grid" aria-label={t('workbench.activity.title')}>
                  {view.activity.cells.map((cell) => (
                    <button
                      key={cell.date}
                      type="button"
                      role="gridcell"
                      tabIndex={cell.future ? -1 : 0}
                      className={`wb-activity-cell${cell.future ? ' is-future' : ''}`}
                      data-level={cell.level}
                      data-date={cell.date}
                      data-count={cell.count}
                      aria-label={cell.label}
                      title={cell.label}
                      onMouseEnter={(event) => show(cell, event)}
                      onMouseLeave={hide}
                      onFocus={(event) => show(cell, event)}
                      onBlur={hide}
                    />
                  ))}
                </div>
              </div>
            </div>
          </div>
          <div className="wb-activity-foot">
            <span>{view.foot || t('workbench.activity.foot')}</span>
            <span className="wb-activity-legend">
              <span>{t('workbench.activity.less')}</span>
              {[0, 1, 2, 3, 4].map((level) => (
                <i key={level} data-level={level} />
              ))}
              <span>{t('workbench.activity.more')}</span>
            </span>
          </div>
          {tooltip ? (
            <div className="wb-activity-tooltip" role="tooltip" style={{ left: tooltip.left, top: tooltip.top }}>
              <b>{tooltip.label}</b>
              {tooltip.detail ? <small>{tooltip.detail}</small> : null}
            </div>
          ) : null}
        </div>
      )}
    </section>
  )
}

function SchedulesList({ view }: { view: WorkbenchView | null }) {
  const { t } = useI18n()
  return (
    <section className="wb-card" aria-labelledby="wb-schedules-title">
      <div className="wb-card-head">
        <h3 id="wb-schedules-title">{t('workbench.schedules.title')}</h3>
      </div>
      {!view || view.schedules.length === 0 ? (
        <div className="wb-card-body">
          <p className="wb-empty">{view ? view.empty.schedules : t('workbench.schedules.empty')}</p>
        </div>
      ) : (
        <div className="wb-card-body">
          <div className="wb-timeline">
            {view.schedules.map((schedule) => (
              <div className={`wb-timeline-item is-${schedule.state}`} key={`${schedule.time}-${schedule.title}`}>
                <div className="wb-timeline-time">{schedule.time}</div>
                <div>
                  <div className="wb-timeline-title">{schedule.title}</div>
                  <div className="wb-timeline-sub">{schedule.sub}</div>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </section>
  )
}

/** MCP, connectors and quota. The runtime is the sidebar footer's sentence, not
 *  this page's: one fact, one place. */
function ServicesCard({ view }: { view: WorkbenchView | null }) {
  const { t } = useI18n()
  return (
    <section className="wb-card" aria-labelledby="wb-services-title">
      <div className="wb-card-head">
        <h3 id="wb-services-title">{t('workbench.status.title')}</h3>
      </div>
      <div className="wb-card-body">
        {!view || view.services.length === 0 ? (
          <p className="wb-empty">{view ? view.empty.services : t('workbench.status.empty')}</p>
        ) : (
          <div className="wb-status-list">
            {view.services.map((row, index) => (
              <div className="wb-status-row" key={`${row.label}-${index}`}>
                <span className={`wb-live-dot${row.live ? '' : ' is-off'}`} aria-hidden="true" />
                <span>{row.label}</span>
                <span className="wb-status-value">{row.value}</span>
              </div>
            ))}
            <div className="wb-hairline" />
            <div className="wb-status-row">
              <span>{t('workbench.status.quota')}</span>
              <span className="wb-status-value">{view.quota}</span>
            </div>
          </div>
        )}
      </div>
      {view?.sourceNote ? (
        <div className="wb-sources" data-testid="workbench-sources">
          <b>{t('workbench.sources.title')}</b>
          <span>{view.sourceNote}</span>
        </div>
      ) : null}
    </section>
  )
}

/**
 * The first thing the page offers, per W1.
 *
 * Order is fixed: something a person has to approve, then work that can be
 * continued, then statistics. The block below is shared by the three "nothing
 * to continue yet" states, so finishing the configuration turns the same box
 * into 「新建对话」 instead of moving the reader elsewhere.
 */
function NextBlock({
  state,
  view,
  actions,
  readiness,
  readinessDetail,
  models,
  firstAction,
  onRecheck,
}: {
  state: NextState
  view: WorkbenchView | null
  actions: Actions
  readiness: ChatReadiness
  readinessDetail: string | null
  models: number
  firstAction: boolean
  onRecheck: () => void
}) {
  const { t } = useI18n()
  const titleKey: MessageKey =
    state === 'checking'
      ? 'chat.ready.checking'
      : state === 'failed'
        ? 'chat.ready.failed'
        : state === 'noRuntime'
          ? 'chat.ready.noRuntime'
          : state === 'noModel'
            ? 'chat.ready.noModel'
            : 'workbench.next.title'
  const descKey: MessageKey | null =
    state === 'failed'
      ? 'workbench.next.failedDesc'
      : state === 'noRuntime'
        ? 'workbench.next.noRuntimeDesc'
        : state === 'noModel'
          ? 'workbench.next.noModelDesc'
          : state === 'readyEmpty'
            ? 'workbench.next.newDesc'
            : null
  const last = view?.chats[0]
  const ready = view?.agents.filter((agent) => agent.ready) ?? []
  const sample = actions.mode === 'sample'

  return (
    <section
      className="wb-next"
      data-wb-slot="next"
      data-testid="workbench-next"
      data-state={state}
      aria-labelledby="wb-next-title"
    >
      <div className="wb-next-head">
        <div className="wb-next-copy">
          <h2 id="wb-next-title">{t(titleKey)}</h2>
          {state === 'readyHistory' && last ? (
            <p className="wb-next-desc" data-testid="workbench-next-desc">
              {t('workbench.next.lastAt', { time: last.time })}
            </p>
          ) : descKey ? (
            <p className="wb-next-desc" data-testid="workbench-next-desc">
              {t(descKey)}
            </p>
          ) : null}
        </div>
        <div className="wb-next-actions" data-testid="workbench-next-actions">
          {state === 'checking' ? null : state === 'failed' ? (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="workbench-recheck"
              {...(firstAction ? { 'data-first-action': '' } : {})}
              onClick={onRecheck}
            >
              <Icon name="refresh" size={13} />
              {t('chat.ready.recheck')}
            </button>
          ) : state === 'noRuntime' || state === 'noModel' ? (
            <Link
              className="btn btn-primary"
              data-testid="workbench-setup"
              {...(firstAction ? { 'data-first-action': '' } : {})}
              to={state === 'noRuntime' ? '/settings#runtime' : '/settings#models'}
            >
              {t(state === 'noRuntime' ? 'chat.ready.setupRuntime' : 'chat.ready.chooseModel')}
            </Link>
          ) : (
            <>
              {state === 'readyHistory' && last ? (
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="workbench-resume-last"
                  title={sample ? t('workbench.action.sampleNotice') : undefined}
                  {...(firstAction ? { 'data-first-action': '' } : {})}
                  onClick={() =>
                    sample ? actions.notice(t('workbench.action.sampleNotice')) : actions.resume(last.id)
                  }
                >
                  {t('workbench.next.resume')}
                </button>
              ) : (
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="workbench-new-chat"
                  title={sample ? t('workbench.action.sampleNotice') : undefined}
                  {...(firstAction ? { 'data-first-action': '' } : {})}
                  onClick={() =>
                    sample ? actions.notice(t('workbench.action.sampleNotice')) : actions.newChat()
                  }
                >
                  <Icon name="plus" size={13} />
                  {t('workbench.action.newChat')}
                </button>
              )}
              {state === 'readyHistory' ? (
                <button
                  type="button"
                  className="btn"
                  data-testid="workbench-new-chat"
                  onClick={() =>
                    sample ? actions.notice(t('workbench.action.sampleNotice')) : actions.newChat()
                  }
                >
                  {t('workbench.action.newChat')}
                </button>
              ) : (
                <button
                  type="button"
                  className="btn"
                  onClick={() =>
                    sample ? actions.notice(t('workbench.action.sampleNotice')) : actions.go('/agents')
                  }
                >
                  {t('workbench.action.configureAgent')}
                </button>
              )}
            </>
          )}
        </div>
      </div>

      {state === 'failed' && readinessDetail ? (
        <details className="wb-next-details" data-testid="workbench-failed">
          <summary>{t('chat.ready.details')}</summary>
          <p>{t('workbench.failed', { detail: readinessDetail })}</p>
        </details>
      ) : null}

      {view && readiness !== 'ready' && state === 'readyHistory' ? (
        // Continuing an old conversation still needs a model: say why the next
        // send would fail, without taking the primary action from the resume.
        <p className="wb-next-note" data-testid="workbench-readiness-note" data-state={readiness}>
          <Icon name="alert" size={12} />
          <span>{t(stateKeyFor(readiness))}</span>
        </p>
      ) : null}

      {state === 'readyEmpty' || state === 'readyHistory' ? (
        <p className="wb-next-available" data-testid="workbench-next-available">
          {ready.length > 0
            ? t('workbench.next.available', { names: ready.slice(0, 3).map((agent) => agent.name).join(' · ') })
            : t('workbench.next.noAgents')}
          {models > 0 ? ` · ${t('workbench.next.models', { count: models })}` : ''}
        </p>
      ) : null}

      {state === 'readyEmpty' ? (
        <p className="wb-next-hint" data-testid="workbench-next-hint">
          {t('workbench.next.emptyHint')}
        </p>
      ) : null}

      {state === 'readyHistory' ? (
        <div className="wb-next-grid">
          <section className="wb-next-column" aria-labelledby="wb-recent-chats-title">
            <div className="wb-next-column-head">
              <h3 id="wb-recent-chats-title">{t('workbench.chats.title')}</h3>
              <span className="wb-card-sub">{t('workbench.chats.subtitle')}</span>
            </div>
            <ul className="wb-list" data-testid="workbench-recent-chats">
              {(view?.chats ?? []).slice(0, 5).map((chat) => (
                <li className="wb-row" key={chat.id} data-chat-id={chat.id}>
                  <div className="wb-row-main">
                    <div className="wb-row-title">
                      <span className="wb-row-name">{chat.title}</span>
                      {chat.pending > 0 ? (
                        <span className="wb-badge wb-badge-warn">{t('workbench.status.pending')}</span>
                      ) : null}
                      {chat.running ? <span className="wb-badge">{t('workbench.chats.running')}</span> : null}
                    </div>
                    <div className="wb-row-sub">
                      {chat.project ? <span className="wb-row-project">{chat.project}</span> : null}
                      {chat.project ? ' · ' : ''}
                      {chat.meta}
                    </div>
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm"
                    aria-label={`${t('workbench.action.continue')} ${chat.title}`}
                    title={sample ? t('workbench.action.sampleNotice') : undefined}
                    onClick={() =>
                      sample ? actions.notice(t('workbench.action.sampleNotice')) : actions.resume(chat.id)
                    }
                  >
                    {t('workbench.action.continue')}
                  </button>
                </li>
              ))}
            </ul>
            {view && view.chats.length === 0 ? <p className="wb-empty">{view.empty.chats}</p> : null}
          </section>
          <section className="wb-next-column" aria-labelledby="wb-recent-artifacts-title">
            <div className="wb-next-column-head">
              <h3 id="wb-recent-artifacts-title">{t('workbench.artifacts.title')}</h3>
            </div>
            {view && view.artifacts.length > 0 ? (
              <ul className="wb-list" data-testid="workbench-recent-artifacts">
                {view.artifacts.slice(0, 5).map((artifact, index) => (
                  <li className="wb-row" key={`${artifact.name}-${index}`}>
                    <span className="wb-file-ext" aria-hidden="true">
                      {artifact.ext}
                    </span>
                    <div className="wb-row-main">
                      <div className="wb-row-title">{artifact.name}</div>
                      <div className="wb-row-sub">
                        {artifact.session ? `${artifact.session} · ` : ''}
                        {artifact.size} · {artifact.time}
                      </div>
                    </div>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="wb-empty">{view ? view.empty.artifacts : t('workbench.artifacts.empty')}</p>
            )}
          </section>
        </div>
      ) : null}
    </section>
  )
}

/** The C1 label for a readiness the page is only reporting, not acting on. */
function stateKeyFor(readiness: ChatReadiness): MessageKey {
  if (readiness === 'checking') return 'chat.ready.checking'
  if (readiness === 'failed') return 'chat.ready.failed'
  if (readiness === 'noRuntime') return 'chat.ready.noRuntime'
  if (readiness === 'noModel') return 'chat.ready.noModel'
  return 'workbench.next.title'
}

/** Something waiting for a person: the top item, the remaining count, a jump. */
function AttentionBlock({
  view,
  actions,
  firstAction,
}: {
  view: WorkbenchView
  actions: Actions
  firstAction: boolean
}) {
  const { t } = useI18n()
  const top = view.chats.find((chat) => chat.pending > 0)
  const remaining = Math.max(0, view.pendingTotal - (top?.pending ?? 0))
  const sample = actions.mode === 'sample'
  return (
    <section
      className="wb-attention"
      data-wb-slot="attention"
      data-testid="workbench-attention"
      data-pending={view.pendingTotal}
      aria-labelledby="wb-attention-title"
    >
      <div className="wb-attention-head">
        <div className="wb-attention-copy">
          <h2 id="wb-attention-title">{t('workbench.attention.title')}</h2>
          {top ? (
            <p className="wb-attention-item" data-testid="workbench-attention-item">
              <span className="wb-attention-title">{top.title}</span>
              <span className="wb-badge wb-badge-warn">
                {t('workbench.attention.pending', { count: top.pending })}
              </span>
              {top.running ? <span className="wb-badge">{t('workbench.chats.running')}</span> : null}
            </p>
          ) : (
            <p className="wb-attention-item" data-testid="workbench-attention-item">
              {t('workbench.attention.other', { count: view.pendingTotal })}
            </p>
          )}
          {top ? <p className="wb-attention-meta">{top.meta}</p> : null}
        </div>
        <div className="wb-attention-actions">
          {top ? (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="workbench-attention-open"
              title={sample ? t('workbench.action.sampleNotice') : undefined}
              {...(firstAction ? { 'data-first-action': '' } : {})}
              onClick={() =>
                sample ? actions.notice(t('workbench.action.sampleNotice')) : actions.resume(top.id)
              }
            >
              {t('workbench.attention.open')}
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="workbench-attention-open"
              {...(firstAction ? { 'data-first-action': '' } : {})}
              onClick={() =>
                sample ? actions.notice(t('workbench.action.sampleNotice')) : actions.go('/chat')
              }
            >
              {t('workbench.attention.all')}
            </button>
          )}
        </div>
      </div>
      {remaining > 0 ? (
        <p className="wb-attention-remaining" data-testid="workbench-attention-count">
          {t('workbench.attention.remaining', { count: remaining })}
        </p>
      ) : null}
    </section>
  )
}

export default function WorkbenchPage() {
  const { t, language } = useI18n()
  const navigate = useNavigate()
  const history = useChatHistory()
  const sample = useWorkbenchSample()
  const host = hasWorkbenchHost()
  const [weeks, setWeeks] = useState<WorkbenchWeeks>(53)
  const [overview, setOverview] = useState<WorkbenchOverview | null>(null)
  const [loading, setLoading] = useState(false)
  const [failed, setFailed] = useState('')
  const [notice, setNotice] = useState('')
  const [reloadSeq, setReloadSeq] = useState(0)
  const [logOpen, setLogOpen] = useState(false)
  // The same catalog read the chat page's model picker uses, so the workbench
  // reaches the same readiness conclusion instead of inventing a second one.
  const catalog = useCatalog(host && !sample)

  useEffect(() => {
    if (sample || !host) return
    let cancelled = false
    setLoading(true)
    setFailed('')
    loadWorkbenchOverview(weeks)
      .then((next) => {
        if (!cancelled) setOverview(next)
      })
      .catch((cause: unknown) => {
        if (!cancelled) {
          setOverview(null)
          setFailed(cause instanceof Error ? cause.message : String(cause))
        }
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [sample, host, weeks, reloadSeq])

  // Project folders are not on the overview row, but the ledger list the shell
  // already holds has them: a row is enriched by session id, never invented.
  const projectsBySession = useMemo(() => {
    const map = new Map<string, string>()
    for (const session of history.sessions) map.set(session.id, session.projectPath ?? '')
    return map
  }, [history.sessions])

  const usableRuntimes = runnableRuntimes(catalog.snapshot)
  const usableModelCount = (catalog.snapshot?.models ?? []).filter(
    (model) =>
      model.enabled && usableRuntimes.some((runtime) => runtime.runtimeId === model.runtimeId),
  ).length

  const readiness: ChatReadiness = sample
    ? 'ready'
    : chatReadiness({
        // The workbench's own boot: the host answered the overview or it did not.
        status: !host ? 'unavailable' : failed ? 'error' : overview ? 'ready' : 'loading',
        runtimes: usableRuntimes.length,
        models: usableModelCount,
        scanning: catalog.snapshot?.scanning === true,
        syncing: catalog.refreshing,
        catalogStatus: catalog.status,
      })
  const readinessDetail =
    failed ||
    catalog.error ||
    (!host ? t('chat.ready.detailNoHost') : null)

  const view = useMemo(() => {
    if (sample) return sampleView(weeks, language, t)
    if (!overview) return null
    return liveView(overview, t, language, (id) => projectsBySession.get(id) ?? '')
  }, [sample, overview, weeks, language, t, projectsBySession])

  const phase: ReadPhase = sample ? 'sample' : failed || !host ? 'failed' : overview ? 'live' : 'loading'
  const hasWork = Boolean(view && (view.chats.length > 0 || view.artifacts.length > 0))
  const state: NextState = hasWork ? 'readyHistory' : readiness === 'ready' ? 'readyEmpty' : readiness
  const attention = view && view.pendingTotal > 0 ? view : null
  const mode: ButtonMode = sample ? 'sample' : view ? 'live' : 'unavailable'

  const actions: Actions = {
    mode,
    notice: setNotice,
    go: (path) => navigate(path),
    newChat: () => {
      try {
        window.localStorage.removeItem('anvil.chat.session')
      } catch {
        // Private browsing: navigating still opens a fresh composer.
      }
      navigate('/chat')
    },
    resume: (id) => {
      // Go through the shared history context: it sets the active id *and*
      // navigates, so the chat page reads the requested session on its first
      // render instead of writing its old id back over ours.
      history.open(id)
    },
  }

  const recheck = () => {
    setReloadSeq((value) => value + 1)
    void catalog.reload().catch(() => {
      // The block already says the check did not finish.
    })
  }

  // The head says what the page is, not what the numbers are: the week's
  // counts live in the activity panel, one disclosure away.
  const subtitle = sample
    ? t('workbench.subtitle.sample')
    : state === 'readyHistory'
      ? t('workbench.subtitle.continue')
      : t('workbench.subtitle.intro')

  const greeting = t(greetingKey())
  const greetingText = view?.greetingName ? `${t('workbench.greeting.afternoon')}，${view.greetingName}` : greeting
  const refreshing = host && !sample && loading && Boolean(overview)
  const summaryStat = (key: StatKey) => view?.stats.find((stat) => stat.key === key)

  return (
    <div
      className="wb-page"
      data-testid="workbench-page"
      data-workbench-mode={sample ? 'sample' : view ? 'live' : 'empty'}
      data-workbench-state={state}
    >
      <header className="wb-page-head">
        <div>
          <h1>{greetingText}</h1>
          <p className="wb-page-desc">{subtitle}</p>
        </div>
        {/* In the head row, not above it: the sample entry is a design
            comparison, and a banner that pushed the first action down would
            make both images measure the same layout differently. */}
        {sample ? (
          <div className="wb-sample-banner" role="status" data-testid="sample-banner">
            {t('workbench.sampleBanner')}
          </div>
        ) : null}
      </header>
      {notice ? (
        <p className="wb-notice" role="status" data-testid="workbench-notice">
          {notice}
        </p>
      ) : null}

      {attention ? <AttentionBlock view={attention} actions={actions} firstAction /> : null}

      <NextBlock
        state={state}
        view={view}
        actions={actions}
        readiness={readiness}
        readinessDetail={readinessDetail}
        models={usableModelCount}
        firstAction={!attention}
        onRecheck={recheck}
      />

      {/* Labelled by its toggle: the block holds one control while closed, so
          the disclosure *is* its heading. Duplicating the activity title as a
          hidden h2 also made the heatmap's own heading ambiguous. */}
      <section className="wb-log" data-wb-slot="activity" data-testid="workbench-activity">
        <div className="wb-log-head">
          <button
            type="button"
            className="wb-log-toggle"
            data-testid="workbench-activity-toggle"
            aria-expanded={logOpen}
            aria-controls="wb-activity-panel"
            onClick={() => setLogOpen((open) => !open)}
          >
            <Icon name={logOpen ? 'chevDown' : 'chevron'} size={12} />
            {t(logOpen ? 'workbench.activity.toggleOpen' : 'workbench.activity.toggle')}
          </button>
          <span className="wb-log-summary" data-testid="workbench-activity-summary">
            {phase === 'failed' || phase === 'loading'
              ? ''
              : summaryStat('sessions')?.state === 'zero'
                ? t('workbench.activity.summaryNone')
                : t('workbench.activity.summary', {
                    sessions: summaryStat('sessions')?.value ?? '0',
                    tools: summaryStat('toolCalls')?.value ?? '0',
                  })}
          </span>
        </div>
        {/* Nothing inside is rendered while collapsed, so the heatmap's 371
            buttons are not merely hidden but out of the tab order. */}
        {logOpen ? (
          <div className="wb-log-panel" id="wb-activity-panel" data-testid="workbench-activity-panel">
            <WorkbenchStats view={view} phase={phase} />
            <ActivityHeatmap view={view} weeks={weeks} onWeeks={setWeeks} refreshing={refreshing} />
            <div className="wb-log-split">
              <SchedulesList view={view} />
              <ServicesCard view={view} />
            </div>
          </div>
        ) : null}
      </section>

      <span className="wb-tech-marker" data-testid="page-marker">
        {WORKBENCH_ROUTE.marker}
      </span>
    </div>
  )
}
