// The right-side utility sidebar for /superbot.
//
// Four pill tabs over real host data: scheduled tasks (`schedule_overview`),
// persisted approval decision history (snapshot `approvalHistory`), read-only
// persona/runtime facts (snapshot + bundled Pi status + model catalog) and
// memory (`memory_overview`). Schedules and persona only read; memory rows can
// be edited, deleted or promoted through the host memory commands the settings
// page already uses, and every state update comes from the returned overview.

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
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
import type {
  SuperbotApprovalHistoryEntry,
  SuperbotSnapshot,
} from './client'

export type SidebarTab = 'schedules' | 'approvals' | 'persona' | 'memory'

const TAB_ORDER: SidebarTab[] = ['schedules', 'approvals', 'persona', 'memory']

const TAB_META: Array<{ id: SidebarTab; icon: string; labelKey: MessageKey }> = [
  { id: 'schedules', icon: 'clock', labelKey: 'superbot.side.tab.schedules' },
  { id: 'approvals', icon: 'shield', labelKey: 'superbot.side.tab.approvals' },
  { id: 'persona', icon: 'bot', labelKey: 'superbot.side.tab.persona' },
  { id: 'memory', icon: 'database', labelKey: 'superbot.side.tab.memory' },
]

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
  onTabChange,
  onCollapse,
}: {
  snapshot: SuperbotSnapshot
  tab: SidebarTab
  revision: number
  onTabChange: (tab: SidebarTab) => void
  onCollapse: () => void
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
      </div>
    </aside>
  )
}
