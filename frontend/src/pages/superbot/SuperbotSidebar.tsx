// The right-side utility sidebar for /superbot.
//
// Eight pill tabs over real host data: long-term goals (snapshot `goals`),
// scheduled tasks (`schedule_overview`), persisted approval decision history
// (snapshot `approvalHistory`), read-only persona/runtime facts (snapshot +
// bundled Pi status + model catalog), memory (`memory_overview`), the trusted
// Anvi workspace (workspace files / plan / skills / browser session from
// `anvi_ui_snapshot`), the live subagent process view (`anvi_ui_snapshot`
// `subagents` + agent process events) and the collaboration + audit log
// (`anvi_ui_snapshot` events and `audit.jsonl` entries). Schedules and persona only read; memory
// rows can be edited, deleted or promoted through the host memory commands the
// settings page already uses, and goals pause, resume, complete, delete or
// toggle steps through the host `superbot_command` path. Every state update
// comes from the returned host snapshot/overview or a fresh bounded read.

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from 'react'
import { useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { Language, MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import { isTauriHost, listenHost } from '../../host/tauri'
import { loadSchedules, SCHEDULE_EVENT, type ScheduleRecord, type ScheduleView } from '../schedules/client'
import {
  deleteMemory,
  loadMemories,
  memoryError,
  saveMemory,
  updateMemory,
  type MemoryKind,
  type MemoryOverview,
  type MemoryRow,
} from '../settings/memoryClient'
import { loadCatalog, piRuntimeStatus, type CatalogSnapshot } from '../../catalog/client'
import { browserPaneMode } from '../chat/browserPane'
import {
  describeSuperbotError,
  type SuperbotApprovalHistoryEntry,
  type SuperbotCommand,
  type SuperbotGoal,
  type SuperbotGoalStatus,
  type SuperbotGoalStep,
  type SuperbotGoalStepStatus,
  type SuperbotSnapshot,
} from './client'
import {
  AnviAgentsPanel,
  AnviAuditPanel,
  AnviWorkspacePanel,
  anviSubagentActiveCount,
  piSubagentTaskActive,
  uniquePiSubagentTasks,
} from './AnviPanels'
import type { AnviUiReadState } from './useAnviUi'

export type SidebarTab =
  | 'goals'
  | 'schedules'
  | 'approvals'
  | 'persona'
  | 'memory'
  | 'workspace'
  | 'agents'
  | 'audit'

/** Result of one sidebar-initiated host command; failures stay local to the panel. */
export type SidebarCommandResult = { ok: true } | { ok: false; message: string }

export type SidebarCommand = (
  key: string,
  command: SuperbotCommand,
) => Promise<SidebarCommandResult>

const TAB_ORDER: SidebarTab[] = [
  'goals',
  'schedules',
  'approvals',
  'persona',
  'memory',
  'workspace',
  'agents',
  'audit',
]

const TAB_META: Array<{ id: SidebarTab; icon: string; labelKey: MessageKey }> = [
  { id: 'goals', icon: 'sparkle', labelKey: 'superbot.side.tab.goals' },
  { id: 'schedules', icon: 'clock', labelKey: 'superbot.side.tab.schedules' },
  { id: 'approvals', icon: 'shield', labelKey: 'superbot.side.tab.approvals' },
  { id: 'persona', icon: 'bot', labelKey: 'superbot.side.tab.persona' },
  { id: 'memory', icon: 'database', labelKey: 'superbot.side.tab.memory' },
  { id: 'workspace', icon: 'folder', labelKey: 'superbot.side.tab.workspace' },
  { id: 'agents', icon: 'bot', labelKey: 'superbot.side.tab.agents' },
  { id: 'audit', icon: 'layers', labelKey: 'superbot.side.tab.audit' },
]

const GOAL_STATUS_KEYS: Record<SuperbotGoalStatus, MessageKey> = {
  active: 'superbot.side.goals.status.active',
  paused: 'superbot.side.goals.status.paused',
  completed: 'superbot.side.goals.status.completed',
  cancelled: 'superbot.side.goals.status.cancelled',
}

const GOAL_STEP_STATUS_KEYS: Record<SuperbotGoalStepStatus, MessageKey> = {
  pending: 'superbot.side.goals.step.pending',
  active: 'superbot.side.goals.step.active',
  completed: 'superbot.side.goals.step.completed',
  skipped: 'superbot.side.goals.step.skipped',
}

const GOAL_STEP_ICONS: Record<SuperbotGoalStepStatus, string> = {
  pending: 'clock',
  active: 'play',
  completed: 'check',
  skipped: 'x',
}

const DECISION_KEYS: Record<SuperbotApprovalHistoryEntry['decision'], MessageKey> = {
  approved: 'superbot.side.approvals.decision.approved',
  rejected: 'superbot.side.approvals.decision.rejected',
  expired: 'superbot.side.approvals.decision.expired',
}

const DECISION_ICONS: Record<SuperbotApprovalHistoryEntry['decision'], string> = {
  approved: 'check',
  rejected: 'xCircle',
  expired: 'clock',
}

const MEMORY_KIND_KEYS: Record<string, MessageKey> = {
  preference: 'memory.kind.preference',
  fact: 'memory.kind.fact',
  constraint: 'memory.kind.constraint',
  workflow: 'memory.kind.workflow',
  conclusion: 'memory.kind.conclusion',
}

const MEMORY_EDITABLE_KINDS: Array<{ id: MemoryKind; key: MessageKey }> = [
  { id: 'preference', key: 'memory.kind.preference' },
  { id: 'fact', key: 'memory.kind.fact' },
  { id: 'constraint', key: 'memory.kind.constraint' },
  { id: 'workflow', key: 'memory.kind.workflow' },
]

const MAX_SCHEDULE_ROWS = 5
const MAX_HISTORY_ROWS = 8
const MAX_MEMORY_ROWS = 6
const MAX_MEMORY_TEXT_CHARS = 160
const MAX_MEMORY_EDIT_CHARS = 500
const MAX_GOAL_ERROR_CHARS = 200

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

type LoadState<T> =
  | { status: 'loading' }
  | { status: 'ready'; value: T }
  | { status: 'error'; message: string }

type PiStatus = {
  state: 'bundled' | 'damaged'
  version: string | null
  nodeVersion: string | null
  error: string | null
}

type ModelSummary = {
  displayName: string
  runtimeId: string
  modelId: string
}

function clip(text: string, max: number): string {
  return text.length <= max ? text : `${text.slice(0, max - 1)}…`
}

function formatMoment(value: number | string, language: Language): string {
  const date = typeof value === 'number' ? new Date(value) : new Date(value)
  if (Number.isNaN(date.getTime())) return typeof value === 'string' ? value : ''
  return date.toLocaleString(language, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  })
}

function scheduleTime(value: string): number {
  const time = new Date(value).getTime()
  return Number.isNaN(time) ? Number.MAX_SAFE_INTEGER : time
}

function readScheduleView(raw: unknown): ScheduleView {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('schedule_overview returned no overview')
  }
  const payload = raw as { schedules?: unknown }
  if (!Array.isArray(payload.schedules)) {
    throw new Error('schedule_overview is missing schedules')
  }
  return raw as ScheduleView
}

function editableMemoryKind(kind: string): MemoryKind {
  const found = MEMORY_EDITABLE_KINDS.find((entry) => entry.id === kind)
  return found ? found.id : 'fact'
}

function readMemoryOverview(raw: unknown): MemoryOverview {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('memory_overview returned no overview')
  }
  const payload = raw as { user?: unknown; session?: unknown; settings?: unknown; counts?: unknown }
  if (
    !Array.isArray(payload.user) ||
    !Array.isArray(payload.session) ||
    !payload.settings ||
    typeof payload.settings !== 'object' ||
    !payload.counts ||
    typeof payload.counts !== 'object'
  ) {
    throw new Error('memory_overview is incomplete')
  }
  return raw as MemoryOverview
}

function readPiStatus(raw: unknown): PiStatus {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('pi_runtime_status returned no runtime')
  }
  const payload = raw as Record<string, unknown>
  if (payload.state !== 'bundled' && payload.state !== 'damaged') {
    throw new Error('pi_runtime_status has an unknown state')
  }
  return {
    state: payload.state,
    version: typeof payload.version === 'string' ? payload.version : null,
    nodeVersion: typeof payload.nodeVersion === 'string' ? payload.nodeVersion : null,
    error: typeof payload.error === 'string' ? payload.error : null,
  }
}

function readCatalogModel(raw: unknown): ModelSummary | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('catalog_snapshot returned no catalog')
  }
  const payload = raw as Partial<CatalogSnapshot>
  if (!Array.isArray(payload.models)) {
    throw new Error('catalog_snapshot is missing models')
  }
  const models = payload.models
  const chosen = models.find((model) => model && model.isDefault === true) ?? null
  if (!chosen) return null
  return {
    displayName: typeof chosen.displayName === 'string' ? chosen.displayName : '',
    runtimeId: typeof chosen.runtimeId === 'string' ? chosen.runtimeId : '',
    modelId: typeof chosen.modelId === 'string' ? chosen.modelId : '',
  }
}

function DataError({ message, onRetry, t }: { message: string; onRetry: () => void; t: Translate }) {
  return (
    <div className="sb-side-state sb-side-error" role="status" data-testid="superbot-side-error">
      <span>{message}</span>
      <button type="button" className="sb-btn sb-btn-sm" onClick={onRetry}>
        {t('superbot.retry')}
      </button>
    </div>
  )
}

function GoalsPanel({
  goals,
  onCommand,
  t,
}: {
  goals: SuperbotGoal[]
  onCommand: SidebarCommand
  t: Translate
}) {
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [actionError, setActionError] = useState<string | null>(null)
  const pendingRef = useRef<Set<string>>(new Set())

  const run = async (key: string, command: SuperbotCommand) => {
    if (pendingRef.current.has(key)) return
    pendingRef.current.add(key)
    setPending((current) => ({ ...current, [key]: true }))
    setActionError(null)
    try {
      const result = await onCommand(key, command)
      if (!result.ok) setActionError(clip(result.message, MAX_GOAL_ERROR_CHARS))
    } catch (cause) {
      setActionError(clip(describeSuperbotError(cause), MAX_GOAL_ERROR_CHARS))
    } finally {
      pendingRef.current.delete(key)
      setPending((current) => {
        const next = { ...current }
        delete next[key]
        return next
      })
    }
  }

  const pendingForGoal = (id: string) =>
    Object.keys(pending).some((key) => key.startsWith(`goal:${id}:`))

  const toggleStatus = (goal: SuperbotGoal) =>
    run(`goal:${goal.id}:status`, {
      type: 'goal_update',
      id: goal.id,
      status: goal.status === 'paused' ? 'active' : 'paused',
    })

  const complete = (goal: SuperbotGoal) =>
    run(`goal:${goal.id}:status`, {
      type: 'goal_update',
      id: goal.id,
      status: 'completed',
    })

  const remove = (goal: SuperbotGoal) =>
    run(`goal:${goal.id}:delete`, { type: 'goal_delete', id: goal.id })

  const toggleStep = (goal: SuperbotGoal, index: number) => {
    const steps: SuperbotGoalStep[] = goal.steps.map((step, at) => ({
      text: step.text,
      status: at === index ? (step.status === 'completed' ? 'pending' : 'completed') : step.status,
    }))
    return run(`goal:${goal.id}:steps`, { type: 'goal_update', id: goal.id, steps })
  }

  const busyAny = Object.keys(pending).length > 0
  return (
    <div
      className="sb-side-panel"
      data-testid="superbot-side-goals"
      aria-busy={busyAny ? 'true' : 'false'}
    >
      {actionError !== null ? (
        <div
          className="sb-side-state sb-side-error"
          role="alert"
          data-testid="superbot-side-goals-error"
        >
          <span>
            {t('superbot.side.goals.actionError', {
              message: actionError || t('superbot.side.goals.unknownError'),
            })}
          </span>
        </div>
      ) : null}
      {goals.length === 0 ? (
        <p className="sb-side-empty" data-testid="superbot-side-goals-empty">
          {t('superbot.side.goals.empty')}
        </p>
      ) : (
        <ul className="sb-side-list">
          {goals.map((goal) => {
            const terminal = goal.status === 'completed' || goal.status === 'cancelled'
            const busy = pendingForGoal(goal.id)
            return (
              <li
                key={goal.id}
                className="sb-side-item sb-goal"
                data-testid={`superbot-goal-${goal.id}`}
                data-status={goal.status}
              >
                <div className="sb-side-item-copy">
                  <div className="sb-goal-head">
                    <p className="sb-side-item-title">{goal.title}</p>
                    <span
                      className={`sb-goal-badge is-${goal.status}`}
                      data-testid={`superbot-goal-status-${goal.id}`}
                    >
                      {t(GOAL_STATUS_KEYS[goal.status])}
                    </span>
                  </div>
                  {goal.description ? (
                    <p className="sb-side-item-text sb-goal-description">{goal.description}</p>
                  ) : null}
                  <div className="sb-goal-progress">
                    <p
                      className="sb-side-item-meta"
                      data-testid={`superbot-goal-progress-${goal.id}`}
                    >
                      {t('superbot.side.goals.progress', {
                        completed: goal.progress.completed,
                        total: goal.progress.total,
                        percent: goal.progress.percent,
                      })}
                    </p>
                    <div
                      className="sb-goal-progress-track"
                      role="progressbar"
                      aria-label={t('superbot.side.goals.progressLabel')}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={goal.progress.percent}
                      data-testid={`superbot-goal-progress-bar-${goal.id}`}
                    >
                      <span
                        className="sb-goal-progress-fill"
                        style={{ width: `${goal.progress.percent}%` }}
                      />
                    </div>
                  </div>
                  {goal.steps.length > 0 ? (
                    <ul className="sb-goal-steps" data-testid={`superbot-goal-steps-${goal.id}`}>
                      {goal.steps.map((step, index) => (
                        <li key={`${goal.id}-step-${index}`} className="sb-goal-step-row">
                          <button
                            type="button"
                            className={`sb-goal-step is-${step.status}`}
                            data-testid={`superbot-goal-step-${goal.id}-${index}`}
                            data-status={step.status}
                            aria-pressed={step.status === 'completed'}
                            disabled={busy || terminal}
                            onClick={() => void toggleStep(goal, index)}
                          >
                            <Icon name={GOAL_STEP_ICONS[step.status]} size={11} />
                            <span className="sb-goal-step-text">{step.text}</span>
                            <span className="sb-goal-step-status">
                              {t(GOAL_STEP_STATUS_KEYS[step.status])}
                            </span>
                          </button>
                        </li>
                      ))}
                    </ul>
                  ) : null}
                  <div className="sb-goal-actions">
                    {terminal ? null : (
                      <>
                        <button
                          type="button"
                          className="sb-goal-action"
                          disabled={busy}
                          data-testid={`superbot-goal-toggle-${goal.id}`}
                          data-action={goal.status === 'paused' ? 'resume' : 'pause'}
                          onClick={() => void toggleStatus(goal)}
                        >
                          <Icon name={goal.status === 'paused' ? 'play' : 'pause'} size={11} />
                          <span>
                            {t(
                              goal.status === 'paused'
                                ? 'superbot.side.goals.resume'
                                : 'superbot.side.goals.pause',
                            )}
                          </span>
                        </button>
                        <button
                          type="button"
                          className="sb-goal-action is-complete"
                          disabled={busy}
                          data-testid={`superbot-goal-complete-${goal.id}`}
                          onClick={() => void complete(goal)}
                        >
                          <Icon name="check" size={11} />
                          <span>{t('superbot.side.goals.complete')}</span>
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      className="sb-goal-action is-danger"
                      disabled={busy}
                      data-testid={`superbot-goal-delete-${goal.id}`}
                      onClick={() => void remove(goal)}
                    >
                      <Icon name="trash" size={11} />
                      <span>{t('superbot.side.goals.delete')}</span>
                    </button>
                  </div>
                </div>
              </li>
            )
          })}
        </ul>
      )}
    </div>
  )
}

function SchedulesPanel({
  view,
  language,
  onRetry,
  onViewAll,
  t,
}: {
  view: LoadState<ScheduleView>
  language: Language
  onRetry: () => void
  onViewAll: () => void
  t: Translate
}) {
  if (view.status === 'loading') {
    return (
      <p className="sb-side-state" role="status" data-testid="superbot-side-schedules-loading">
        {t('superbot.side.schedules.loading')}
      </p>
    )
  }
  if (view.status === 'error') {
    return (
      <DataError
        message={t('superbot.side.schedules.error', { message: view.message })}
        onRetry={onRetry}
        t={t}
      />
    )
  }
  const enabled = view.value.schedules.filter((schedule) => schedule?.enabled === true)
  const sorted = [...enabled].sort((a, b) => scheduleTime(a.nextRunAt) - scheduleTime(b.nextRunAt))
  const shown = sorted.slice(0, MAX_SCHEDULE_ROWS)
  return (
    <div className="sb-side-panel" data-testid="superbot-side-schedules">
      <p className="sb-side-summary" data-testid="superbot-side-schedules-count">
        {t('superbot.side.schedules.count', { count: enabled.length })}
      </p>
      {shown.length === 0 ? (
        <p className="sb-side-empty" data-testid="superbot-side-schedules-empty">
          {t('superbot.side.schedules.empty')}
        </p>
      ) : (
        <ul className="sb-side-list">
          {shown.map((schedule: ScheduleRecord) => (
            <li
              key={schedule.id}
              className="sb-side-item"
              data-testid={`superbot-schedule-${schedule.id}`}
            >
              <span className="sb-side-item-icon" aria-hidden="true">
                <Icon name="clock" size={14} />
              </span>
              <div className="sb-side-item-copy">
                <p className="sb-side-item-title">{schedule.name}</p>
                <p className="sb-side-item-meta">
                  <code>{schedule.cron}</code>
                  {schedule.nextRunAt ? (
                    <>
                      <span aria-hidden="true"> · </span>
                      <time dateTime={schedule.nextRunAt}>
                        {t('superbot.side.schedules.next', {
                          time: formatMoment(schedule.nextRunAt, language),
                        })}
                      </time>
                    </>
                  ) : null}
                </p>
              </div>
            </li>
          ))}
        </ul>
      )}
      {sorted.length > shown.length ? (
        <p className="sb-side-more" data-testid="superbot-side-schedules-more">
          {t('superbot.side.schedules.more', { count: sorted.length - shown.length })}
        </p>
      ) : null}
      <button
        type="button"
        className="sb-btn sb-btn-sm sb-side-link"
        data-testid="superbot-side-schedules-all"
        onClick={onViewAll}
      >
        <span>{t('superbot.side.schedules.viewAll')}</span>
        <Icon name="chevron" size={12} />
      </button>
    </div>
  )
}

function ApprovalsPanel({
  history,
  language,
  t,
}: {
  history: SuperbotApprovalHistoryEntry[]
  language: Language
  t: Translate
}) {
  const shown = history.slice(0, MAX_HISTORY_ROWS)
  return (
    <div className="sb-side-panel" data-testid="superbot-side-approvals">
      {history.length === 0 ? (
        <p className="sb-side-empty" data-testid="superbot-side-approvals-empty">
          {t('superbot.side.approvals.empty')}
        </p>
      ) : (
        <ul className="sb-side-list">
          {shown.map((entry) => (
            <li
              key={entry.id}
              className="sb-side-item sb-side-history"
              data-testid={`superbot-history-${entry.id}`}
              data-decision={entry.decision}
              data-task-id={entry.taskId}
              data-anchor-id={entry.anchorMessageId ?? ''}
            >
              <span
                className={`sb-side-item-icon sb-decision-${entry.decision}`}
                aria-hidden="true"
              >
                <Icon name={DECISION_ICONS[entry.decision]} size={14} />
              </span>
              <div className="sb-side-item-copy">
                <p className="sb-side-item-title">{entry.title}</p>
                <p className="sb-side-item-meta">
                  <span className={`sb-side-decision sb-decision-${entry.decision}`}>
                    {t(DECISION_KEYS[entry.decision])}
                  </span>
                  <span aria-hidden="true"> · </span>
                  <time dateTime={new Date(entry.decidedAt).toISOString()}>
                    {formatMoment(entry.decidedAt, language)}
                  </time>
                </p>
                <p className="sb-side-item-text">{entry.preview}</p>
              </div>
            </li>
          ))}
        </ul>
      )}
      {history.length > shown.length ? (
        <p className="sb-side-more" data-testid="superbot-side-approvals-more">
          {t('superbot.side.approvals.more', { count: history.length - shown.length })}
        </p>
      ) : null}
    </div>
  )
}

function PersonaPanel({
  snapshot,
  pi,
  catalogModel,
  catalogState,
  onRetry,
  onSettings,
  t,
}: {
  snapshot: SuperbotSnapshot
  pi: LoadState<PiStatus>
  catalogModel: ModelSummary | null
  catalogState: LoadState<ModelSummary | null>
  onRetry: () => void
  onSettings: (hash: string) => void
  t: Translate
}) {
  const capabilityCount = useMemo(() => {
    const raw = snapshot.capabilities
    if (!raw || typeof raw !== 'object') return null
    const payload = raw as { actions?: unknown; capabilities?: unknown }
    const actions = Array.isArray(payload.actions) ? payload.actions.length : null
    const domains = Array.isArray(payload.capabilities) ? payload.capabilities.length : null
    if (actions === null && domains === null) return null
    return { actions: actions ?? 0, domains: domains ?? 0 }
  }, [snapshot.capabilities])
  const paneMode = browserPaneMode()
  const presenceKey: MessageKey = snapshot.busy
    ? 'superbot.status.busy'
    : snapshot.enabled
      ? 'superbot.status.ready'
      : 'superbot.status.disabled'
  return (
    <div className="sb-side-panel sb-side-persona" data-testid="superbot-side-persona">
      <div className="sb-persona-id">
        <span className="sb-persona-mark" aria-hidden="true">
          <Icon name="sparkle" size={16} />
        </span>
        <div>
          <p className="sb-persona-name">{t('page.superbot.title')}</p>
          <p className="sb-persona-note">{t('superbot.side.persona.identityNote')}</p>
        </div>
      </div>
      <dl className="sb-persona-facts">
        <div className="sb-persona-fact">
          <dt>{t('superbot.side.persona.status')}</dt>
          <dd data-testid="superbot-side-persona-status">{t(presenceKey)}</dd>
        </div>
        <div className="sb-persona-fact">
          <dt>{t('superbot.side.persona.proactive')}</dt>
          <dd data-testid="superbot-side-persona-proactive">
            {snapshot.proactive ? t('superbot.side.persona.on') : t('superbot.side.persona.off')}
          </dd>
        </div>
        <div className="sb-persona-fact">
          <dt>{t('superbot.side.persona.idle')}</dt>
          <dd>
            {t('superbot.side.persona.minutes', { count: snapshot.idleMinutes })}
          </dd>
        </div>
        <div className="sb-persona-fact">
          <dt>{t('superbot.side.persona.connection')}</dt>
          <dd data-testid="superbot-side-persona-connection">
            {t('superbot.side.persona.connected')}
          </dd>
        </div>
        <div className="sb-persona-fact">
          <dt>{t('superbot.side.persona.runtimeMode')}</dt>
          <dd data-testid="superbot-side-persona-pane">
            {t(
              paneMode === 'native'
                ? 'superbot.side.persona.mode.native'
                : 'superbot.side.persona.mode.iframe',
            )}
          </dd>
        </div>
        <div className="sb-persona-fact">
          <dt>{t('superbot.side.persona.runtime')}</dt>
          <dd data-testid="superbot-side-persona-pi">
            {pi.status === 'loading'
              ? t('superbot.side.persona.piLoading')
              : pi.status === 'error'
                ? t('superbot.side.persona.piUnavailable')
                : pi.value.state === 'damaged'
                  ? t('superbot.side.persona.piDamaged', {
                      error: pi.value.error ?? t('superbot.side.persona.piUnavailable'),
                    })
                  : pi.value.version
                    ? t('superbot.side.persona.piBundled', { version: pi.value.version })
                    : t('superbot.side.persona.piVersion')}
          </dd>
        </div>
        <div className="sb-persona-fact">
          <dt>{t('superbot.side.persona.defaultModel')}</dt>
          <dd data-testid="superbot-side-persona-model">
            {catalogState.status === 'loading'
              ? t('superbot.side.persona.modelLoading')
              : catalogState.status === 'error'
                ? t('superbot.side.persona.modelError')
                : catalogModel
                  ? `${catalogModel.displayName || catalogModel.modelId} · ${catalogModel.runtimeId}/${catalogModel.modelId}`
                  : t('superbot.side.persona.modelNone')}
          </dd>
        </div>
        {capabilityCount ? (
          <div className="sb-persona-fact">
            <dt>{t('superbot.side.persona.capabilities')}</dt>
            <dd data-testid="superbot-side-persona-capabilities">
              {t('superbot.side.persona.capabilitiesValue', capabilityCount)}
            </dd>
          </div>
        ) : null}
      </dl>
      {pi.status === 'error' || catalogState.status === 'error' ? (
        <button type="button" className="sb-btn sb-btn-sm sb-side-link" onClick={onRetry}>
          <Icon name="refresh" size={12} />
          <span>{t('superbot.retry')}</span>
        </button>
      ) : null}
      <div className="sb-persona-links">
        <button
          type="button"
          className="sb-btn sb-btn-sm sb-side-link"
          data-testid="superbot-side-persona-models"
          onClick={() => onSettings('#models')}
        >
          <span>{t('superbot.side.persona.settingsModels')}</span>
          <Icon name="chevron" size={12} />
        </button>
        <button
          type="button"
          className="sb-btn sb-btn-sm sb-side-link"
          data-testid="superbot-side-persona-runtime-settings"
          onClick={() => onSettings('#runtime')}
        >
          <span>{t('superbot.side.persona.settingsRuntime')}</span>
          <Icon name="chevron" size={12} />
        </button>
      </div>
      <p className="sb-side-note">{t('superbot.side.persona.settingsNote')}</p>
    </div>
  )
}

type MemoryEditDraft = {
  id: string
  text: string
  kind: MemoryKind
}

function MemoryReadyPanel({
  overview,
  onApply,
  onManage,
  t,
}: {
  overview: MemoryOverview
  onApply: (overview: MemoryOverview) => void
  onManage: () => void
  t: Translate
}) {
  const [editing, setEditing] = useState<MemoryEditDraft | null>(null)
  const [busy, setBusy] = useState(false)
  const [actionError, setActionError] = useState('')
  const busyRef = useRef(false)

  const begin = (): boolean => {
    if (busyRef.current) return false
    busyRef.current = true
    setBusy(true)
    setActionError('')
    return true
  }

  const end = () => {
    busyRef.current = false
    setBusy(false)
  }

  const startEdit = (row: MemoryRow) => {
    if (busyRef.current) return
    setActionError('')
    setEditing({ id: row.id, text: row.text, kind: editableMemoryKind(row.kind) })
  }

  const saveEdit = async (row: MemoryRow) => {
    if (!editing || editing.id !== row.id) return
    const text = editing.text.trim()
    if (!text || !begin()) return
    try {
      const next = readMemoryOverview(await updateMemory(row.id, { text, kind: editing.kind }))
      onApply(next)
      setEditing(null)
    } catch (cause) {
      setActionError(memoryError(cause))
    } finally {
      end()
    }
  }

  const remove = async (row: MemoryRow) => {
    if (!begin()) return
    try {
      const next = readMemoryOverview(await deleteMemory(row.id))
      onApply(next)
      if (editing?.id === row.id) setEditing(null)
    } catch (cause) {
      setActionError(memoryError(cause))
    } finally {
      end()
    }
  }

  // Promote copies the session conclusion into long-term memory first, then
  // drops the session row. Each returned overview is applied as it arrives, so
  // a delete failure after a successful save keeps the real saved state.
  const promote = async (row: MemoryRow) => {
    if (!begin()) return
    try {
      const saved = readMemoryOverview(
        await saveMemory({ scope: 'user', kind: 'fact', text: row.text }),
      )
      onApply(saved)
      const next = readMemoryOverview(await deleteMemory(row.id))
      onApply(next)
      if (editing?.id === row.id) setEditing(null)
    } catch (cause) {
      setActionError(memoryError(cause))
    } finally {
      end()
    }
  }

  const userRows = overview.user.slice(0, MAX_MEMORY_ROWS)
  const remainingForSession = Math.max(0, MAX_MEMORY_ROWS - userRows.length)
  const sessionRows = overview.session.slice(0, remainingForSession)
  const shown: MemoryRow[] = [...userRows, ...sessionRows]
  const total = overview.counts.user + overview.counts.session
  return (
    <div
      className="sb-side-panel"
      data-testid="superbot-side-memory"
      aria-busy={busy ? 'true' : 'false'}
    >
      <div className="sb-memory-switches" data-testid="superbot-side-memory-switches">
        <span className={`sb-memory-switch${overview.settings.inject ? ' is-on' : ''}`}>
          {t('superbot.side.memory.inject')}：
          {overview.settings.inject ? t('superbot.side.memory.on') : t('superbot.side.memory.off')}
        </span>
        <span className={`sb-memory-switch${overview.settings.recordSessions ? ' is-on' : ''}`}>
          {t('superbot.side.memory.record')}：
          {overview.settings.recordSessions ? t('superbot.side.memory.on') : t('superbot.side.memory.off')}
        </span>
      </div>
      <p className="sb-side-summary" data-testid="superbot-side-memory-counts">
        {t('superbot.side.memory.counts', {
          user: overview.counts.user,
          session: overview.counts.session,
          enabled: overview.counts.enabled,
        })}
      </p>
      {actionError ? (
        <div className="sb-side-state sb-side-error" role="alert" data-testid="superbot-side-error">
          <span>{t('superbot.side.memory.actionError', { message: actionError })}</span>
        </div>
      ) : null}
      {shown.length === 0 ? (
        <p className="sb-side-empty" data-testid="superbot-side-memory-empty">
          {t('superbot.side.memory.empty')}
        </p>
      ) : (
        <ul className="sb-side-list">
          {shown.map((row) => {
            const isEditing = editing?.id === row.id
            return (
              <li
                key={`${row.scope}-${row.id}`}
                className={`sb-side-item sb-side-memory-row${isEditing ? ' is-editing' : ''}`}
                data-testid={`superbot-memory-${row.id}`}
                data-scope={row.scope}
                data-kind={row.kind}
              >
                <span className="sb-side-item-icon" aria-hidden="true">
                  <Icon name="brain" size={14} />
                </span>
                <div className="sb-side-item-copy">
                  {isEditing && editing ? (
                    <div
                      className="sb-memory-edit"
                      onKeyDown={(event) => {
                        if (event.key !== 'Escape') return
                        event.preventDefault()
                        event.stopPropagation()
                        if (!busy) setEditing(null)
                      }}
                    >
                      <textarea
                        className="sb-memory-edit-text"
                        rows={3}
                        value={editing.text}
                        maxLength={MAX_MEMORY_EDIT_CHARS}
                        disabled={busy}
                        aria-label={t('superbot.side.memory.editText')}
                        data-testid="superbot-memory-edit-text"
                        onChange={(event) =>
                          setEditing({ ...editing, text: event.target.value })
                        }
                        onKeyDown={(event) => {
                          if (
                            event.key === 'Enter' &&
                            (event.metaKey || event.ctrlKey) &&
                            !event.nativeEvent.isComposing
                          ) {
                            event.preventDefault()
                            void saveEdit(row)
                          }
                        }}
                      />
                      <div className="sb-memory-edit-row">
                        <label className="sb-memory-edit-field">
                          <span>{t('superbot.side.memory.kindLabel')}</span>
                          <select
                            className="sb-memory-edit-select"
                            value={editing.kind}
                            disabled={busy}
                            aria-label={t('superbot.side.memory.kindLabel')}
                            data-testid="superbot-memory-edit-kind"
                            onChange={(event) =>
                              setEditing({
                                ...editing,
                                kind: editableMemoryKind(event.target.value),
                              })
                            }
                          >
                            {MEMORY_EDITABLE_KINDS.map((entry) => (
                              <option key={entry.id} value={entry.id}>
                                {t(entry.key)}
                              </option>
                            ))}
                          </select>
                        </label>
                        <span className="sb-memory-edit-count">
                          {t('superbot.side.memory.charCount', {
                            count: editing.text.length,
                            max: MAX_MEMORY_EDIT_CHARS,
                          })}
                        </span>
                      </div>
                      <div className="sb-memory-edit-actions">
                        <button
                          type="button"
                          className="sb-btn sb-btn-sm"
                          disabled={busy}
                          data-testid="superbot-memory-edit-cancel"
                          onClick={() => setEditing(null)}
                        >
                          {t('superbot.side.memory.cancel')}
                        </button>
                        <button
                          type="button"
                          className="sb-btn sb-btn-sm sb-btn-primary"
                          disabled={busy || !editing.text.trim()}
                          data-testid="superbot-memory-edit-save"
                          onClick={() => void saveEdit(row)}
                        >
                          <Icon name="check" size={12} />
                          <span>{t('superbot.side.memory.save')}</span>
                        </button>
                      </div>
                    </div>
                  ) : (
                    <>
                      <p className="sb-side-item-meta">
                        <span className="sb-side-kind">
                          {MEMORY_KIND_KEYS[row.kind] ? t(MEMORY_KIND_KEYS[row.kind]) : row.kind}
                        </span>
                        <span aria-hidden="true"> · </span>
                        <span>
                          {row.scope === 'user'
                            ? t('superbot.side.memory.scopeUser')
                            : t('superbot.side.memory.scopeSession')}
                        </span>
                      </p>
                      <p className="sb-side-item-text">
                        {clip(row.text, MAX_MEMORY_TEXT_CHARS)}
                      </p>
                      <div className="sb-memory-row-actions">
                        {row.scope === 'session' ? (
                          <button
                            type="button"
                            className="sb-memory-action is-promote"
                            disabled={busy}
                            data-testid={`superbot-memory-promote-${row.id}`}
                            onClick={() => void promote(row)}
                          >
                            <Icon name="upload" size={11} />
                            <span>{t('superbot.side.memory.promote')}</span>
                          </button>
                        ) : null}
                        <button
                          type="button"
                          className="sb-memory-action"
                          disabled={busy}
                          data-testid={`superbot-memory-edit-${row.id}`}
                          onClick={() => startEdit(row)}
                        >
                          <Icon name="pen" size={11} />
                          <span>{t('superbot.side.memory.edit')}</span>
                        </button>
                        <button
                          type="button"
                          className="sb-memory-action is-danger"
                          disabled={busy}
                          data-testid={`superbot-memory-delete-${row.id}`}
                          onClick={() => void remove(row)}
                        >
                          <Icon name="trash" size={11} />
                          <span>{t('superbot.side.memory.delete')}</span>
                        </button>
                      </div>
                    </>
                  )}
                </div>
              </li>
            )
          })}
        </ul>
      )}
      {total > shown.length ? (
        <p className="sb-side-more" data-testid="superbot-side-memory-more">
          {t('superbot.side.memory.more', { count: total - shown.length })}
        </p>
      ) : null}
      <button
        type="button"
        className="sb-btn sb-btn-sm sb-side-link"
        data-testid="superbot-side-memory-manage"
        onClick={onManage}
      >
        <span>{t('superbot.side.memory.manage')}</span>
        <Icon name="chevron" size={12} />
      </button>
    </div>
  )
}

function MemoryPanel({
  memory,
  onRetry,
  onApply,
  onManage,
  t,
}: {
  memory: LoadState<MemoryOverview>
  onRetry: () => void
  onApply: (overview: MemoryOverview) => void
  onManage: () => void
  t: Translate
}) {
  if (memory.status === 'loading') {
    return (
      <p className="sb-side-state" role="status" data-testid="superbot-side-memory-loading">
        {t('superbot.side.memory.loading')}
      </p>
    )
  }
  if (memory.status === 'error') {
    return (
      <DataError
        message={t('superbot.side.memory.error', { message: memory.message })}
        onRetry={onRetry}
        t={t}
      />
    )
  }
  return (
    <MemoryReadyPanel
      overview={memory.value}
      onApply={onApply}
      onManage={onManage}
      t={t}
    />
  )
}

export default function SuperbotSidebar({
  snapshot,
  tab,
  revision,
  onCommand,
  onTabChange,
  onCollapse,
  anvi,
  onAnviRefresh,
  onOpenBrowser,
  resizer,
}: {
  snapshot: SuperbotSnapshot
  tab: SidebarTab
  revision: number
  onCommand: SidebarCommand
  onTabChange: (tab: SidebarTab) => void
  onCollapse: () => void
  anvi: AnviUiReadState
  onAnviRefresh: () => void
  onOpenBrowser?: () => void
  resizer?: ReactNode
}) {
  const { t, language } = useI18n()
  const navigate = useNavigate()
  const [schedules, setSchedules] = useState<LoadState<ScheduleView>>({ status: 'loading' })
  const [memory, setMemory] = useState<LoadState<MemoryOverview>>({ status: 'loading' })
  const [pi, setPi] = useState<LoadState<PiStatus>>({ status: 'loading' })
  const [catalogModel, setCatalogModel] = useState<LoadState<ModelSummary | null>>({ status: 'loading' })
  const [personaRevision, setPersonaRevision] = useState(0)
  const scheduleSeq = useRef(0)
  const memorySeq = useRef(0)
  const personaSeq = useRef(0)

  const taskSignature = snapshot.tasks.map((task) => `${task.id}:${task.status}`).join('|')

  const loadSchedulesTab = useCallback(() => {
    if (!isTauriHost()) {
      setSchedules({ status: 'error', message: t('superbot.hostUnavailable') })
      return
    }
    const seq = ++scheduleSeq.current
    setSchedules((current) => (current.status === 'ready' ? current : { status: 'loading' }))
    loadSchedules()
      .then((raw) => {
        if (seq !== scheduleSeq.current) return
        setSchedules({ status: 'ready', value: readScheduleView(raw) })
      })
      .catch((cause: unknown) => {
        if (seq !== scheduleSeq.current) return
        setSchedules({ status: 'error', message: memoryError(cause) })
      })
  }, [t])

  useEffect(() => {
    if (tab !== 'schedules') return
    loadSchedulesTab()
  }, [tab, revision, taskSignature, loadSchedulesTab])

  useEffect(() => {
    if (tab !== 'schedules' || !isTauriHost()) return
    let disposed = false
    let stop: (() => void) | null = null
    void listenHost(SCHEDULE_EVENT, () => {
      if (!disposed) loadSchedulesTab()
    })
      .then((unlisten) => {
        if (disposed) unlisten()
        else stop = unlisten
      })
      .catch(() => undefined)
    return () => {
      disposed = true
      stop?.()
    }
  }, [tab, loadSchedulesTab])

  const loadMemoryTab = useCallback(() => {
    if (!isTauriHost()) {
      setMemory({ status: 'error', message: t('superbot.hostUnavailable') })
      return
    }
    const seq = ++memorySeq.current
    setMemory((current) => (current.status === 'ready' ? current : { status: 'loading' }))
    loadMemories()
      .then((raw) => {
        if (seq !== memorySeq.current) return
        setMemory({ status: 'ready', value: readMemoryOverview(raw) })
      })
      .catch((cause: unknown) => {
        if (seq !== memorySeq.current) return
        setMemory({ status: 'error', message: memoryError(cause) })
      })
  }, [t])

  useEffect(() => {
    if (tab !== 'memory') return
    loadMemoryTab()
  }, [tab, revision, loadMemoryTab])

  const applyMemoryOverview = useCallback((overview: MemoryOverview) => {
    setMemory({ status: 'ready', value: overview })
  }, [])

  const loadPersonaTab = useCallback(() => {
    if (!isTauriHost()) {
      setPi({ status: 'error', message: t('superbot.hostUnavailable') })
      setCatalogModel({ status: 'error', message: t('superbot.hostUnavailable') })
      return
    }
    const seq = ++personaSeq.current
    setPi((current) => (current.status === 'ready' ? current : { status: 'loading' }))
    setCatalogModel((current) => (current.status === 'ready' ? current : { status: 'loading' }))
    void piRuntimeStatus()
      .then((raw) => {
        if (seq !== personaSeq.current) return
        setPi({ status: 'ready', value: readPiStatus(raw) })
      })
      .catch((cause: unknown) => {
        if (seq !== personaSeq.current) return
        setPi({ status: 'error', message: memoryError(cause) })
      })
    void loadCatalog()
      .then((raw) => {
        if (seq !== personaSeq.current) return
        setCatalogModel({ status: 'ready', value: readCatalogModel(raw) })
      })
      .catch((cause: unknown) => {
        if (seq !== personaSeq.current) return
        setCatalogModel({ status: 'error', message: memoryError(cause) })
      })
  }, [t])

  useEffect(() => {
    if (tab !== 'persona') return
    loadPersonaTab()
  }, [tab, revision, personaRevision, loadPersonaTab])

  const onTabKeyDown = (event: ReactKeyboardEvent<HTMLButtonElement>, current: SidebarTab) => {
    const index = TAB_ORDER.indexOf(current)
    let nextIndex = -1
    if (event.key === 'ArrowRight') nextIndex = (index + 1) % TAB_ORDER.length
    else if (event.key === 'ArrowLeft') nextIndex = (index - 1 + TAB_ORDER.length) % TAB_ORDER.length
    else if (event.key === 'Home') nextIndex = 0
    else if (event.key === 'End') nextIndex = TAB_ORDER.length - 1
    if (nextIndex < 0) return
    event.preventDefault()
    const next = TAB_ORDER[nextIndex]
    onTabChange(next)
    const node = document.querySelector<HTMLButtonElement>(`[data-sidebar-tab="${next}"]`)
    node?.focus()
  }

  const active = TAB_META.find((entry) => entry.id === tab) ?? TAB_META[0]
  // Pi-native subagent work lives in the superbot snapshot's `tasks`; merge it
  // with the legacy anvi_ui subagent rows without double-counting shared ids.
  const piSubagentTasks = useMemo(
    () => snapshot.tasks.filter((task) => task.kind === 'subagent'),
    [snapshot.tasks],
  )
  const visiblePiTasks = uniquePiSubagentTasks(anvi.snapshot.subagents, piSubagentTasks)
  const activeAgentCount =
    anviSubagentActiveCount(anvi.snapshot.subagents) +
    visiblePiTasks.filter(piSubagentTaskActive).length
  const totalAgentCount = anvi.snapshot.subagents.length + visiblePiTasks.length

  return (
    <aside
      id="sb-sidebar"
      className="sb-sidebar"
      data-testid="superbot-sidebar"
      aria-label={t('superbot.side.panelLabel')}
      onKeyDown={(event) => {
        if (event.key !== 'Escape') return
        const target = event.target as HTMLElement | null
        if (target && ['INPUT', 'TEXTAREA'].includes(target.tagName)) return
        event.preventDefault()
        event.stopPropagation()
        onCollapse()
      }}
    >
      {resizer}
      <header className="sb-side-head">
        <div
          className="sb-side-tabs"
          role="tablist"
          aria-label={t('superbot.side.tabsLabel')}
        >
          {TAB_META.map((entry) => (
            <button
              key={entry.id}
              type="button"
              role="tab"
              id={`sb-side-tab-${entry.id}`}
              className={`sb-side-tab${entry.id === tab ? ' is-active' : ''}`}
              data-testid={`superbot-side-tab-${entry.id}`}
              data-sidebar-tab={entry.id}
              aria-selected={entry.id === tab}
              aria-controls={`sb-side-panel-${entry.id}`}
              tabIndex={entry.id === tab ? 0 : -1}
              onClick={() => onTabChange(entry.id)}
              onKeyDown={(event) => onTabKeyDown(event, entry.id)}
            >
              <Icon name={entry.icon} size={13} />
              <span>{t(entry.labelKey)}</span>
              {entry.id === 'agents' && activeAgentCount > 0 ? (
                <span
                  className="sb-side-tab-count"
                  data-testid="superbot-side-tab-agents-count"
                  aria-label={t('superbot.agents.count', {
                    active: activeAgentCount,
                    total: totalAgentCount,
                  })}
                >
                  {activeAgentCount}
                </span>
              ) : null}
            </button>
          ))}
        </div>
      </header>
      <div
        className="sb-side-body"
        role="tabpanel"
        id={`sb-side-panel-${active.id}`}
        aria-labelledby={`sb-side-tab-${active.id}`}
        tabIndex={-1}
      >
        {tab === 'goals' ? (
          <GoalsPanel goals={snapshot.goals} onCommand={onCommand} t={t} />
        ) : null}
        {tab === 'schedules' ? (
          <SchedulesPanel
            view={schedules}
            language={language}
            onRetry={loadSchedulesTab}
            onViewAll={() => navigate('/schedules')}
            t={t}
          />
        ) : null}
        {tab === 'approvals' ? (
          <ApprovalsPanel
            history={snapshot.approvalHistory}
            language={language}
            t={t}
          />
        ) : null}
        {tab === 'persona' ? (
          <PersonaPanel
            snapshot={snapshot}
            pi={pi}
            catalogState={catalogModel}
            catalogModel={catalogModel.status === 'ready' ? catalogModel.value : null}
            onRetry={() => setPersonaRevision((value) => value + 1)}
            onSettings={(hash) => navigate(`/settings${hash}`)}
            t={t}
          />
        ) : null}
        {tab === 'memory' ? (
          <MemoryPanel
            memory={memory}
            onRetry={loadMemoryTab}
            onApply={applyMemoryOverview}
            onManage={() => navigate('/settings#memory')}
            t={t}
          />
        ) : null}
        {tab === 'workspace' ? (
          <AnviWorkspacePanel
            snapshot={anvi.snapshot}
            loading={anvi.loading}
            error={anvi.error}
            language={language}
            t={t}
            onRefresh={onAnviRefresh}
            canOpenBrowser={snapshot.enabled}
            onOpenBrowser={onOpenBrowser}
          />
        ) : null}
        {tab === 'agents' ? (
          <AnviAgentsPanel
            snapshot={anvi.snapshot}
            loading={anvi.loading}
            error={anvi.error}
            language={language}
            t={t}
            onRefresh={onAnviRefresh}
            piTasks={piSubagentTasks}
          />
        ) : null}
        {tab === 'audit' ? (
          <AnviAuditPanel
            snapshot={anvi.snapshot}
            loading={anvi.loading}
            error={anvi.error}
            language={language}
            t={t}
            onRefresh={onAnviRefresh}
            enabled={snapshot.enabled}
            pendingApprovals={snapshot.approvals.length}
            onOpenApprovals={() => onTabChange('approvals')}
            onCommand={onCommand}
          />
        ) : null}
      </div>
    </aside>
  )
}
